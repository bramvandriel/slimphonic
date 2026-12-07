//! The audio-thread half of "Send MIDI clock": which clock messages a
//! block produces, on which frame, and when that frame is heard. Nothing
//! here calls midir, allocates or blocks; messages go into a fixed ring
//! (`OutQueue`) that `sender.rs`'s thread drains and sends on time.

/// Clock ticks per quarter note (the MIDI standard).
pub(crate) const PPQN: i64 = 24;
/// Ticks per Song Position Pointer unit (a sixteenth note).
const TICKS_PER_SIXTEENTH: i64 = 6;
/// The largest Song Position Pointer (14 bits).
const MAX_SPP: i64 = 16_383;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClockMessage {
    Tick,
    Start,
    Continue,
    Stop,
    /// In sixteenth notes from the song start.
    SongPosition(u16),
}

impl OutMessage for ClockMessage {
    type Held = RunningClock;

    fn bytes(self) -> ([u8; 3], usize) {
        match self {
            Self::Tick => ([0xF8, 0, 0], 1),
            Self::Start => ([0xFA, 0, 0], 1),
            Self::Continue => ([0xFB, 0, 0], 1),
            Self::Stop => ([0xFC, 0, 0], 1),
            Self::SongPosition(s) => ([0xF2, (s & 0x7F) as u8, ((s >> 7) & 0x7F) as u8], 3),
        }
    }
}

/// Whether the receiver was last told to run (Start/Continue, no Stop
/// since); a Stop on finish keeps a slave from playing on without a clock.
#[derive(Default)]
pub(crate) struct RunningClock(bool);

impl Held<ClockMessage> for RunningClock {
    fn observe(&mut self, message: ClockMessage) {
        match message {
            ClockMessage::Start | ClockMessage::Continue => self.0 = true,
            ClockMessage::Stop => self.0 = false,
            _ => {}
        }
    }

    fn release(&mut self, emit: &mut dyn FnMut(ClockMessage)) {
        if self.0 {
            emit(ClockMessage::Stop);
        }
    }
}

/// One block's transport, as `audio::begin_block` worked it out.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClockBlock<'a> {
    pub(crate) is_playing: bool,
    /// A GUI Stop/seek was applied at this block's start.
    pub(crate) seeked: bool,
    /// The playhead as the block found it (after any seek).
    pub(crate) base_sample: u64,
    pub(crate) frame_count: usize,
    /// See `audio::loop_wrap_offset`.
    pub(crate) wrap_at: Option<u32>,
    /// Where song time continues after a wrap (the loop range's start, 0
    /// without a range), in samples (`audio::WrapPlan::loop_start`).
    pub(crate) loop_start: u64,
    /// The block's song time: the installed tempo map at the engine's rate.
    pub(crate) song: crate::tempo_map::SongClock<'a>,
}

impl ClockBlock<'_> {
    fn beats(&self, sample: i64) -> f64 {
        self.song.beat_at_frame(sample as f64)
    }

    /// Tick `k`'s song-time sample, rounded like every position
    /// (`SongClock::frame_at_tick`).
    fn tick_sample(&self, k: i64) -> i64 {
        self.song.frame_at_tick(k, PPQN)
    }

    /// The first sixteenth whose tick is at or after `sample`. Positions are rounded to the
    /// nearest frame, so `sample` can sit a fraction of a frame past its exact beat: the
    /// beat grid alone would skip a sixteenth that lands on `sample`.
    fn sixteenth_at_or_after(&self, sample: i64) -> i64 {
        let mut s = sixteenths_at_or_after(self.beats(sample));
        while s > 0 && self.tick_sample((s - 1) * TICKS_PER_SIXTEENTH) >= sample {
            s -= 1;
        }
        s
    }

    /// The last sixteenth whose tick is at or before `sample` (see above).
    fn sixteenth_at_or_before(&self, sample: i64) -> i64 {
        let mut s = sixteenths_at_or_before(self.beats(sample));
        while s < MAX_SPP && self.tick_sample((s + 1) * TICKS_PER_SIXTEENTH) <= sample {
            s += 1;
        }
        s
    }
}

/// `Song Position Pointer` units (sixteenths) at or after `beats`.
pub(crate) fn sixteenths_at_or_after(beats: f64) -> i64 {
    ((beats * 4.0) - 1e-9).ceil().clamp(0.0, MAX_SPP as f64) as i64
}

/// `Song Position Pointer` units (sixteenths) at or before `beats`.
pub(crate) fn sixteenths_at_or_before(beats: f64) -> i64 {
    ((beats * 4.0) + 1e-9).floor().clamp(0.0, MAX_SPP as f64) as i64
}

/// Turns the transport into clock messages, block by block, each on its
/// exact frame:
/// - ticks at every 1/24 beat while playing, counted on from the previous
///   block (no tick is lost or doubled at a block boundary; the boundary
///   is an integer sample);
/// - Start before the first tick when playing starts at the song start;
///   when it starts anywhere else, or the position jumps (a seek, a loop
///   wrap to the loop range's start), a Song Position Pointer to the next
///   sixteenth at once and a Continue right before that sixteenth's tick,
///   the ticks in between skipped, so the receiver's next tick is exactly
///   the position it was told. A Song Position Pointer counts sixteenths,
///   so a range start off the sixteenth grid continues from the next
///   sixteenth: the receiver is silent from the wrap until then and in
///   step after it;
/// - Stop when playing stops, and a Song Position Pointer for a seek
///   while stopped.
#[derive(Default)]
pub(crate) struct ClockGenerator {
    running: bool,
    next_tick: i64,
    /// Where the previous playing block ended, in beats, to spot a jump.
    prev_end_beats: Option<f64>,
    /// Start or Continue, sent right before the next tick.
    pending: Option<ClockMessage>,
}

/// A safety cap on ticks per block (300 BPM at 8192 frames/22 kHz is
/// under 100).
const MAX_TICKS_PER_BLOCK: usize = 256;

impl ClockGenerator {
    /// As if nothing had been sent yet: the next playing block starts
    /// the receiver afresh.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Emits `(frame offset, message)` for one block, in time order.
    pub(crate) fn process(&mut self, b: &ClockBlock<'_>, emit: &mut impl FnMut(u32, ClockMessage)) {
        if !b.is_playing {
            if self.running {
                emit(0, ClockMessage::Stop);
                self.running = false;
                self.pending = None;
            }
            if b.seeked {
                let spp = b.sixteenth_at_or_before(b.base_sample as i64);
                emit(0, ClockMessage::SongPosition(spp as u16));
            }
            self.prev_end_beats = None;
            return;
        }
        let frames = b.frame_count;
        let loop_start = b.loop_start as i64;
        let start = if b.wrap_at == Some(0) {
            loop_start
        } else {
            b.base_sample as i64
        };
        let start_beats = b.beats(start);
        let two_samples = b.beats(2);
        if !self.running {
            self.running = true;
            self.relocate(b, start, true, 0, emit);
        } else if b.wrap_at == Some(0)
            || b.seeked
            || self
                .prev_end_beats
                .is_none_or(|end| (end - start_beats).abs() > two_samples)
        {
            self.relocate(b, start, false, 0, emit);
        }
        let end = match b.wrap_at {
            Some(w) if w > 0 => {
                let w = w as usize;
                self.ticks(b, start, w, 0, emit);
                self.relocate(b, loop_start, false, w as u32, emit);
                self.ticks(b, loop_start, frames - w, w as u32, emit);
                loop_start + (frames - w) as i64
            }
            _ => {
                self.ticks(b, start, frames, 0, emit);
                start + frames as i64
            }
        };
        self.prev_end_beats = Some(b.beats(end));
    }

    /// Moves the receiver to song-time `sample` (see the type's doc).
    fn relocate(
        &mut self,
        b: &ClockBlock<'_>,
        sample: i64,
        fresh_start: bool,
        frame: u32,
        emit: &mut impl FnMut(u32, ClockMessage),
    ) {
        let sixteenth = b.sixteenth_at_or_after(sample);
        self.next_tick = sixteenth * TICKS_PER_SIXTEENTH;
        if fresh_start && sixteenth == 0 {
            self.pending = Some(ClockMessage::Start);
        } else {
            emit(frame, ClockMessage::SongPosition(sixteenth as u16));
            self.pending = Some(ClockMessage::Continue);
        }
    }

    /// The ticks due in song-time samples `[seg_start, seg_start + len)`,
    /// delivered at frames `offset_base..`. A tick already behind the
    /// segment start (possible only after a rounding step) goes out on its
    /// first frame rather than being lost.
    fn ticks(
        &mut self,
        b: &ClockBlock<'_>,
        seg_start: i64,
        len: usize,
        offset_base: u32,
        emit: &mut impl FnMut(u32, ClockMessage),
    ) {
        if len == 0 {
            return;
        }
        let seg_end = seg_start + len as i64;
        for _ in 0..MAX_TICKS_PER_BLOCK {
            let at = b.tick_sample(self.next_tick);
            if at >= seg_end {
                break;
            }
            let frame = offset_base + (at - seg_start).clamp(0, len as i64 - 1) as u32;
            if let Some(resume) = self.pending.take() {
                emit(frame, resume);
            }
            emit(frame, ClockMessage::Tick);
            self.next_tick += 1;
        }
    }
}

/// Smooths each callback's "heard at" time. The raw estimate (the wall
/// clock at the callback's start plus the output latency the backend reports)
/// wobbles with the callback's own wake-up jitter; the audio itself is
/// perfectly regular, so the prediction from the previous callback plus
/// its length is better, pulled gently toward the raw value to follow
/// the audio clock's drift against the wall clock. A jump over
/// `RESYNC_NS` (an xrun, a stream rebuild) is taken as-is.
#[derive(Default)]
pub(crate) struct DueTimeSmoother {
    predicted_ns: Option<f64>,
}

const RESYNC_NS: f64 = 20_000_000.0;
const PULL: f64 = 0.02;

impl DueTimeSmoother {
    pub(crate) fn next(&mut self, raw_due_ns: u64, frames: usize, sample_rate: u32) -> u64 {
        let raw = raw_due_ns as f64;
        let due = match self.predicted_ns {
            Some(predicted) if (raw - predicted).abs() <= RESYNC_NS => {
                predicted + (raw - predicted) * PULL
            }
            _ => raw,
        };
        self.predicted_ns = Some(due + frames as f64 * 1e9 / sample_rate.max(1) as f64);
        due.max(0.0) as u64
    }
}

/// What a sender thread can send: up to three wire bytes, and the state to undo when the
/// sender stops.
pub(crate) trait OutMessage: Copy + Send {
    /// What the thread remembers of the messages it sent (`Held`).
    type Held: Held<Self>;
    /// The wire bytes, and how many of the three are used.
    fn bytes(self) -> ([u8; 3], usize);
}

/// The receiver state a stream of `M` leaves behind (a running clock, notes
/// still sounding), tracked as messages go out and undone at the end.
pub(crate) trait Held<M>: Default {
    fn observe(&mut self, message: M);
    /// Hands `emit` the messages that put the receiver back to rest.
    fn release(&mut self, emit: &mut dyn FnMut(M));
}

/// Capacity of an `OutQueue`: over a second of clock ticks at 300 BPM, far
/// more than the one or two buffers the sender is ever behind.
pub(crate) const QUEUE_CAPACITY: usize = 1024;

/// A fixed single-producer (the audio callback) / single-consumer (the
/// sender thread) ring of `(due time in ns, message)`: wait-free on both
/// sides, allocated once. One ring for the clock and for notes.
pub(crate) struct OutQueue<M: OutMessage> {
    ring: rt_handoff::SpscQueue<(u64, M)>,
    drops_seen: crate::audio::DropsSeen,
}

pub(crate) type ClockOutQueue = OutQueue<ClockMessage>;

impl<M: OutMessage> Default for OutQueue<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: OutMessage> OutQueue<M> {
    pub(crate) fn new() -> Self {
        Self {
            ring: rt_handoff::SpscQueue::new(QUEUE_CAPACITY),
            drops_seen: Default::default(),
        }
    }

    /// Producer (the audio callback). A full ring drops the message and
    /// counts it: only possible if the sender thread stalled for seconds.
    pub(crate) fn push(&self, due_ns: u64, message: M) {
        self.ring.try_push((due_ns, message));
    }

    /// Consumer (the sender thread).
    pub(crate) fn pop(&self) -> Option<(u64, M)> {
        self.ring.pop()
    }

    /// Messages dropped because the ring was full, since construction.
    pub(crate) fn dropped(&self) -> u64 {
        self.ring.dropped()
    }

    /// GUI thread: the drops since the last call, for the dropout counters.
    pub(crate) fn take_new_drops(&self) -> u64 {
        self.drops_seen.new_drops(self.dropped())
    }
}

/// The callback's persistent clock-out state (part of
/// `audio::CallbackScratch`, so fresh per stream).
#[derive(Default)]
pub(crate) struct ClockOutScratch {
    generator: ClockGenerator,
    smoother: DueTimeSmoother,
    /// When the current callback's first frame is heard.
    callback_due_ns: u64,
    /// Frames of the current callback rendered before this block.
    frames_into_callback: u64,
    was_enabled: bool,
}

impl ClockOutScratch {
    /// Once per backend callback, before its blocks: `now_ns` is the wall
    /// clock (`live_events::now_ns`), `latency_ns` how long until the
    /// callback's first frame leaves the device, `lateness_ns` how long the master path delays it
    /// after that (`block_clock::heard_lateness_ns`), `offset_ns` the Send offset; both are added
    /// to every due time after smoothing (so the smoother still sees the real callback times).
    pub(crate) fn begin_callback(
        &mut self,
        now_ns: u64,
        latency_ns: u64,
        offset_ns: i64,
        lateness_ns: u64,
        frames: usize,
        sample_rate: u32,
    ) {
        let smoothed = self.smoother.next(now_ns + latency_ns, frames, sample_rate);
        self.callback_due_ns = smoothed
            .saturating_add(lateness_ns)
            .saturating_add_signed(offset_ns);
        self.frames_into_callback = 0;
    }

    /// One block: its messages, stamped with when their frame is heard,
    /// into `queue`. Disabled, it only keeps the frame count.
    pub(crate) fn process_block(
        &mut self,
        enabled: bool,
        block: &ClockBlock<'_>,
        queue: &ClockOutQueue,
    ) {
        let block_due_ns = self.callback_due_ns as f64
            + self.frames_into_callback as f64 * 1e9 / block.song.sample_rate().max(1.0);
        self.frames_into_callback += block.frame_count as u64;
        if !enabled {
            if self.was_enabled {
                self.generator.reset();
            }
            self.was_enabled = false;
            return;
        }
        if !self.was_enabled {
            // A flag flipped while a stop is still in flight must not start the hardware for one
            // block: the enabling block is silent and the generator starts clean after it.
            self.was_enabled = true;
            self.generator.reset();
            return;
        }
        let ns_per_frame = 1e9 / block.song.sample_rate().max(1.0);
        self.generator.process(block, &mut |frame, message| {
            queue.push((block_due_ns + frame as f64 * ns_per_frame) as u64, message);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClockMessage::*;

    const SR: f64 = 48_000.0;

    /// Drives a generator like consecutive audio blocks do: `frames` per
    /// block from `playhead`, wrapping through `audio::wrap_plan` with the
    /// latch re-decided where `audio::begin_block` re-decides it (a seek, a
    /// fresh Play, a range change).
    struct Transport {
        generator: ClockGenerator,
        playhead: u64,
        playing: bool,
        was_playing: bool,
        tempo: f64,
        /// The song end in samples (`u64::MAX`: never wraps).
        song_end: u64,
        /// The loop range in samples; `None` is the whole song.
        range: Option<(u64, u64)>,
        last_range: Option<(u64, u64)>,
        latch: bool,
        /// Absolute frame count since the test started, for readable
        /// assertions.
        elapsed: u64,
        seek: Option<u64>,
    }

    impl Transport {
        fn new(tempo: f64) -> Self {
            Self {
                generator: ClockGenerator::default(),
                playhead: 0,
                playing: false,
                was_playing: false,
                tempo,
                song_end: u64::MAX,
                range: None,
                last_range: None,
                latch: false,
                elapsed: 0,
                seek: None,
            }
        }

        /// One block; returns `(absolute frame, message)`.
        fn block(&mut self, frames: usize) -> Vec<(u64, ClockMessage)> {
            let seeked = self.seek.is_some();
            if let Some(target) = self.seek.take() {
                self.playhead = target;
            }
            let base = self.playhead;
            let (rs, re) = self.range.unwrap_or((0, self.song_end));
            let started = self.playing && !self.was_playing;
            if seeked || started || self.last_range != self.range {
                self.latch = base < re;
            }
            self.was_playing = self.playing;
            self.last_range = self.range;
            let plan =
                crate::audio::wrap_plan(base, frames, rs, re, self.song_end, false, self.latch);
            let wrap_at = if self.playing { plan.wrap_at } else { None };
            let map = crate::tempo_map::TempoMap::flat(self.tempo);
            let b = ClockBlock {
                is_playing: self.playing,
                seeked,
                base_sample: base,
                frame_count: frames,
                wrap_at,
                loop_start: rs,
                song: crate::tempo_map::SongClock::new(&map, SR),
            };
            let mut out = Vec::new();
            let elapsed = self.elapsed;
            self.generator
                .process(&b, &mut |f, m| out.push((elapsed + f as u64, m)));
            if self.playing {
                self.playhead = plan.next_playhead;
                self.latch = plan.latch;
            }
            self.elapsed += frames as u64;
            out
        }

        fn run(&mut self, blocks: usize, frames: usize) -> Vec<(u64, ClockMessage)> {
            (0..blocks).flat_map(|_| self.block(frames)).collect()
        }
    }

    fn ticks(events: &[(u64, ClockMessage)]) -> Vec<u64> {
        events
            .iter()
            .filter(|(_, m)| *m == Tick)
            .map(|(f, _)| *f)
            .collect()
    }

    /// Tick `k`'s frame at `tempo`, truncated like the scheduler.
    fn tick_frame(k: u64, tempo: f64) -> u64 {
        (k as f64 * 60.0 * SR / (24.0 * tempo)) as u64
    }

    #[test]
    fn ticks_land_on_their_exact_frames_across_block_boundaries() {
        for frames in [64, 256, 441, 1000] {
            let mut t = Transport::new(120.0);
            t.playing = true;
            // 120 BPM at 48 kHz: one tick every 1000 frames exactly, so
            // many land right on a block boundary.
            let events = t.run(40_000 / frames + 1, frames);
            assert_eq!(events[0], (0, Start), "{frames}");
            assert_eq!(events[1], (0, Tick));
            let got = ticks(&events);
            let expected: Vec<u64> = (0..got.len() as u64).map(|k| k * 1000).collect();
            assert_eq!(got, expected, "{frames}-frame blocks");
            assert!(got.len() >= 40);
        }
        // An uneven tempo: every tick still on its truncated frame.
        let mut t = Transport::new(128.0);
        t.playing = true;
        let got = ticks(&t.run(300, 333));
        let expected: Vec<u64> = (0..got.len() as u64)
            .map(|k| tick_frame(k, 128.0))
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn stop_and_a_seek_while_stopped_send_stop_and_song_position() {
        let mut t = Transport::new(120.0);
        t.playing = true;
        t.run(4, 256);
        t.playing = false;
        // What `AudioEngine::stop_at` does: stop and rewind in one go.
        t.seek = Some(0);
        assert_eq!(t.block(256), vec![(1024, Stop), (1024, SongPosition(0))]);
        assert_eq!(t.block(256), vec![], "nothing while stopped");
        // A seek to beat 2.1 while stopped: the sixteenth at or before.
        t.seek = Some((2.1 * 24_000.0) as u64);
        assert_eq!(t.block(256), vec![(1536, SongPosition(8))]);
    }

    #[test]
    fn starting_mid_song_continues_from_the_next_sixteenth() {
        let mut t = Transport::new(120.0);
        // Beat 1.1 = sample 26_400; the next sixteenth is 5 (beat 1.25,
        // sample 30_000, tick 30).
        t.playhead = 26_400;
        t.playing = true;
        let events = t.run(20, 512);
        assert_eq!(events[0], (0, SongPosition(5)));
        let continue_at = 30_000 - 26_400;
        assert_eq!(events[1], (continue_at, Continue));
        assert_eq!(events[2], (continue_at, Tick));
        assert_eq!(ticks(&events)[1], continue_at + 1000);
        assert!(!events.iter().any(|(_, m)| *m == Start));
    }

    #[test]
    fn a_seek_while_playing_relocates() {
        let mut t = Transport::new(120.0);
        t.playing = true;
        t.run(10, 500);
        // Seek to beat 8 (sample 192_000).
        t.seek = Some(192_000);
        let events = t.block(500);
        assert_eq!(
            events,
            vec![(5000, SongPosition(32)), (5000, Continue), (5000, Tick)]
        );
        let next = t.run(3, 500);
        assert_eq!(ticks(&next), vec![6000]);
    }

    #[test]
    fn a_loop_wrap_sends_song_position_zero_and_continue_on_the_wrap_frame() {
        let mut t = Transport::new(120.0);
        // A 2-beat loop: 48_000 samples, ticks 0..47 then back to 0.
        t.song_end = 48_000;
        t.playing = true;
        let events = t.run(100, 700);
        // The first wrap is inside the block starting at 47_600.
        let wrap = events
            .iter()
            .position(|(_, m)| *m == SongPosition(0))
            .unwrap();
        assert_eq!(events[wrap].0, 48_000);
        assert_eq!(events[wrap + 1], (48_000, Continue));
        assert_eq!(events[wrap + 2], (48_000, Tick));
        // 48 ticks per pass, each on its own frame, both passes.
        let got = ticks(&events);
        assert_eq!(got[..48], (0..48).map(|k| k * 1000).collect::<Vec<_>>()[..]);
        assert_eq!(got[47], 47_000);
        assert_eq!(got[48], 48_000);
        assert_eq!(got[49], 49_000);
        // A block that starts exactly on the loop end wraps at frame 0.
        let mut t = Transport::new(120.0);
        t.song_end = 48_000;
        t.playing = true;
        let events = t.run(96, 500);
        assert_eq!(t.playhead, 48_000);
        let next = t.block(500);
        assert_eq!(
            next,
            vec![
                (48_000, SongPosition(0)),
                (48_000, Continue),
                (48_000, Tick)
            ]
        );
        assert_eq!(ticks(&events).len(), 48);
    }

    /// A wrap to a loop range's start sends a Song Position Pointer for
    /// the range start and a Continue on the wrap frame, mid-block and at a
    /// block's first frame alike.
    #[test]
    fn a_range_wrap_sends_song_position_for_the_range_start_and_continue_on_the_wrap_frame() {
        // Range beats 2..4 (samples 48_000..96_000) in an 8-beat song;
        // 120 BPM: one tick every 1000 samples, sixteenth 8 at beat 2.
        let mut t = Transport::new(120.0);
        t.song_end = 192_000;
        t.range = Some((48_000, 96_000));
        t.playing = true;
        let events = t.run(150, 700);
        let wraps: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, (_, m))| *m == SongPosition(8))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(wraps.len(), 1, "{events:?}");
        let w = wraps[0];
        // The first pass ends at the range end: absolute frame 96_000.
        assert_eq!(events[w].0, 96_000);
        assert_eq!(events[w + 1], (96_000, Continue));
        assert_eq!(events[w + 2], (96_000, Tick));
        // Ticks before it 0..95 at 1000 each, then from tick 48 on the
        // range's own frames, one every 1000 frames: no tick lost.
        let got = ticks(&events);
        assert_eq!(got[..96], (0..96).map(|k| k * 1000).collect::<Vec<_>>()[..]);
        assert_eq!(got[96..99], [96_000, 97_000, 98_000]);
        assert!(!events.iter().any(|(_, m)| *m == SongPosition(0)));

        // A block starting exactly on the range end wraps at frame 0.
        let mut t = Transport::new(120.0);
        t.song_end = 192_000;
        t.range = Some((48_000, 96_000));
        t.playing = true;
        t.run(192, 500);
        assert_eq!(t.playhead, 96_000);
        assert_eq!(
            t.block(500),
            vec![
                (96_000, SongPosition(8)),
                (96_000, Continue),
                (96_000, Tick)
            ]
        );
        assert_eq!(t.playhead, 48_500);
    }

    /// A Song Position Pointer counts sixteenths: a range start off the
    /// sixteenth grid continues from the next sixteenth, its Continue and
    /// first tick on that sixteenth's own frame.
    #[test]
    fn an_off_grid_range_start_continues_from_the_next_sixteenth() {
        // Range from beat 2.1 (sample 50_400); the next sixteenth is 9
        // (beat 2.25, sample 54_000, tick 54), 3600 samples after the wrap.
        let mut t = Transport::new(120.0);
        t.song_end = 192_000;
        t.range = Some((50_400, 96_000));
        t.playing = true;
        let events = t.run(150, 700);
        let w = events
            .iter()
            .position(|(_, m)| *m == SongPosition(9))
            .expect("a range wrap");
        assert_eq!(events[w].0, 96_000);
        assert_eq!(events[w + 1], (96_000 + 3600, Continue));
        assert_eq!(events[w + 2], (96_000 + 3600, Tick));
        assert_eq!(events[w + 3], (96_000 + 4600, Tick));
    }

    #[test]
    fn a_tempo_change_keeps_counting_without_a_relocation() {
        // The engine keeps the beat position on a tempo change by
        // rescaling the playhead (`audio::begin_block`); the generator then
        // just carries on from the next tick at the new spacing.
        let mut t = Transport::new(120.0);
        t.playing = true;
        let first = t.run(10, 480); // 4800 frames: ticks 0..4 (0, 1000, ..4000)
        assert_eq!(ticks(&first).len(), 5);
        let beats = t.playhead as f64 / SR / 60.0 * 120.0;
        t.tempo = 150.0;
        t.playhead = (beats / 150.0 * 60.0 * SR).round() as u64;
        let second = t.run(10, 480);
        assert!(
            !second.iter().any(|(_, m)| *m != Tick),
            "no relocation: {second:?}"
        );
        // Tick 5 at 150 BPM is song sample 4000; the rescaled playhead is
        // 3840, the block starting at absolute frame 4800.
        assert_eq!(ticks(&second)[0], 4800 + (4000 - 3840));
        assert_eq!(ticks(&second)[1] - ticks(&second)[0], 800);
    }

    #[test]
    fn song_position_bytes_and_conversions() {
        assert_eq!(SongPosition(0).bytes(), ([0xF2, 0, 0], 3));
        assert_eq!(SongPosition(200).bytes(), ([0xF2, 200 & 0x7F, 1], 3));
        assert_eq!(SongPosition(16_383).bytes(), ([0xF2, 0x7F, 0x7F], 3));
        assert_eq!(Tick.bytes(), ([0xF8, 0, 0], 1));
        assert_eq!(sixteenths_at_or_after(0.0), 0);
        assert_eq!(sixteenths_at_or_after(1.0), 4);
        assert_eq!(sixteenths_at_or_after(1.01), 5);
        assert_eq!(sixteenths_at_or_before(1.24), 4);
        assert_eq!(sixteenths_at_or_before(1.25), 5);
        assert_eq!(sixteenths_at_or_before(1e6), 16_383);
    }

    #[test]
    fn the_smoother_removes_wake_up_jitter_and_resyncs_on_a_jump() {
        let mut s = DueTimeSmoother::default();
        let period = 512.0 * 1e9 / 48_000.0;
        let mut worst: f64 = 0.0;
        for i in 0..2000u64 {
            let ideal = 1e9 + i as f64 * period;
            // ±0.5 ms of wake-up jitter.
            let jitter = if i % 2 == 0 { 500_000.0 } else { -500_000.0 };
            let got = s.next((ideal + jitter) as u64, 512, 48_000) as f64;
            if i > 400 {
                worst = worst.max((got - ideal).abs());
            }
        }
        assert!(worst < 20_000.0, "worst error {worst} ns");
        // An xrun-sized jump is taken at once.
        let got = s.next(10_000_000_000, 512, 48_000);
        assert_eq!(got, 10_000_000_000);
    }

    #[test]
    fn scratch_stamps_each_message_with_when_its_frame_is_heard() {
        let queue = ClockOutQueue::new();
        let mut scratch = ClockOutScratch::default();
        static MAP_120: crate::tempo_map::TempoMap = crate::tempo_map::TempoMap::flat(120.0);
        let block = |base: u64| ClockBlock {
            is_playing: true,
            seeked: false,
            base_sample: base,
            frame_count: 1000,
            wrap_at: None,
            loop_start: 0,
            song: crate::tempo_map::SongClock::new(&MAP_120, SR),
        };
        // The first enabled block is silent: a warm-up.
        scratch.begin_callback(0, 0, 0, 0, 1000, 48_000);
        scratch.process_block(true, &block(0), &queue);
        // One callback of two 1000-frame blocks, heard 5 ms from now.
        scratch.begin_callback(1_000_000_000, 5_000_000, 0, 0, 2000, 48_000);
        scratch.process_block(true, &block(0), &queue);
        scratch.process_block(true, &block(1000), &queue);
        let got: Vec<_> = std::iter::from_fn(|| queue.pop()).collect();
        let due = 1_005_000_000;
        let frame_ns = 1e9 / SR;
        assert_eq!(
            got,
            vec![
                (due, Start),
                (due, Tick),
                ((due as f64 + 1000.0 * frame_ns) as u64, Tick),
            ]
        );
        // Disabled: nothing queued, and re-enabling starts the receiver
        // afresh (a Song Position Pointer and Continue mid-song).
        scratch.process_block(false, &block(2000), &queue);
        assert_eq!(queue.pop(), None);
        scratch.process_block(true, &block(3000), &queue);
        assert_eq!(queue.pop(), None, "the enabling block is silent");
        scratch.process_block(true, &block(4000), &queue);
        assert_eq!(queue.pop().unwrap().1, SongPosition(1));
    }

    #[test]
    fn the_send_offset_moves_every_due_stamp_by_exactly_that_much_either_way() {
        static MAP_120: crate::tempo_map::TempoMap = crate::tempo_map::TempoMap::flat(120.0);
        let block = ClockBlock {
            is_playing: true,
            seeked: false,
            base_sample: 0,
            frame_count: 1000,
            wrap_at: None,
            loop_start: 0,
            song: crate::tempo_map::SongClock::new(&MAP_120, SR),
        };
        let stamps = |offset_ns: i64| {
            let queue = ClockOutQueue::new();
            let mut scratch = ClockOutScratch::default();
            scratch.process_block(true, &block, &queue);
            scratch.begin_callback(1_000_000_000, 5_000_000, offset_ns, 0, 1000, 48_000);
            scratch.process_block(true, &block, &queue);
            std::iter::from_fn(|| queue.pop()).collect::<Vec<_>>()
        };
        let plain = stamps(0);
        assert_eq!(plain[0], (1_005_000_000, Start));
        assert_eq!(plain[1], (1_005_000_000, Tick));
        for offset in [5_000_000i64, -5_000_000] {
            let moved = stamps(offset);
            assert_eq!(moved.len(), plain.len());
            for (m, p) in moved.iter().zip(&plain) {
                assert_eq!(m.1, p.1);
                assert_eq!(m.0 as i64, p.0 as i64 + offset);
            }
        }
    }

    #[test]
    fn the_master_lateness_delays_every_due_time_by_its_length() {
        static MAP_120: crate::tempo_map::TempoMap = crate::tempo_map::TempoMap::flat(120.0);
        let stamps = |lateness_ns: u64| {
            let queue = ClockOutQueue::new();
            let mut scratch = ClockOutScratch::default();
            let block = ClockBlock {
                is_playing: true,
                seeked: false,
                base_sample: 0,
                frame_count: 1000,
                wrap_at: None,
                loop_start: 0,
                song: crate::tempo_map::SongClock::new(&MAP_120, SR),
            };
            scratch.process_block(true, &block, &queue);
            scratch.begin_callback(1_000_000_000, 5_000_000, 0, lateness_ns, 1000, 48_000);
            scratch.process_block(true, &block, &queue);
            std::iter::from_fn(|| queue.pop()).collect::<Vec<_>>()
        };
        let lateness = crate::audio_backend::frames_to_ns(512, 48_000) as u64;
        let plain = stamps(0);
        let late = stamps(lateness);
        assert_eq!(late.len(), plain.len());
        for (l, p) in late.iter().zip(&plain) {
            assert_eq!((l.0 - p.0, l.1), (lateness, p.1));
        }
    }

    #[test]
    fn a_full_queue_drops_and_counts_instead_of_overwriting() {
        let queue = ClockOutQueue::new();
        for i in 0..QUEUE_CAPACITY as u64 + 5 {
            queue.push(i, Tick);
        }
        assert_eq!(queue.dropped(), 5);
        assert_eq!(queue.pop(), Some((0, Tick)));
    }
}
