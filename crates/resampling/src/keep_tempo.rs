//! Keys keep tempo: a voice at pitch ratio `p` reads its source at `p` times the tempo-kept
//! speed (repitching it), so a block of `B` output frames takes about `B / p` frames of that
//! repitched stream; a [`Stretcher`] then stretches them back to `B`, which keeps the pitch.
//! The playhead therefore moves the same distance per output frame whatever the key.
//!
//! The stretcher delays a voice by `output_latency + p * input_latency` output frames, which
//! depends on `p`. Every voice is held to the same total, [`keep_tempo_latency`], by feeding
//! it silence first (an unstretched voice waits the whole of it), and its envelope, release and
//! release anchor run that much behind the key, so all keys line up and the host can
//! compensate one number. A key above [`KEEP_TEMPO_MAX_PITCH`] has no silence left to feed and
//! sounds early by the difference.

use super::*;
use stretch::Stretcher;

/// The stretcher block: shorter than the offline default (0.12 s) for latency, at a little
/// less low-end precision.
pub const KEEP_TEMPO_BLOCK_SECS: f64 = 0.046;
/// The pitch ratio (an octave up) whose natural latency the common latency is set to.
pub const KEEP_TEMPO_MAX_PITCH: f64 = 2.0;
/// Outside this the stretch is not clean (or the scratch too short): the voice plays unstretched.
const KEEP_TEMPO_PITCH_RANGE: std::ops::RangeInclusive<f64> = 0.25..=4.0;
/// A pitch within a cent of 1 skips the stretcher.
const ONE_CENT: f64 = 0.000_578;
/// At most this many keys use a stretcher at once; one more takes the oldest stretched
/// voice's. Bram's CPU and memory call: a two-handed chord fits.
pub const KEEP_TEMPO_VOICES: usize = 12;
/// Output frames rendered per stretcher call.
const CHUNK: usize = 256;
const MID_CAP: usize = 4 * CHUNK + 8;
// A chunk reads at most `CHUNK / lowest pitch` repitched frames (plus one of rounding).
const _: () = assert!(CHUNK as f64 / *KEEP_TEMPO_PITCH_RANGE.start() + 1.0 <= MID_CAP as f64);

/// A stereo stretcher for one voice.
pub struct KeepTempoStretcher(Stretcher);

impl KeepTempoStretcher {
    /// Allocates and faults in all its memory: build it off the audio thread.
    pub fn new(sample_rate: u32) -> Self {
        let mut s = Stretcher::with_block_secs(2, sample_rate, KEEP_TEMPO_BLOCK_SECS);
        s.prefault();
        Self(s)
    }

    /// Another stretcher sharing this one's read-only tables.
    fn sibling(&self) -> Self {
        let mut s = self.0.sibling();
        s.prefault();
        Self(s)
    }
}

/// The latency, in output frames, every keep-tempo voice sounds behind its key.
pub fn keep_tempo_latency(sample_rate: u32) -> usize {
    let s = KeepTempoStretcher::new(sample_rate).0;
    s.output_latency() + (KEEP_TEMPO_MAX_PITCH * s.input_latency() as f64).round() as usize
}

/// What a keep-tempo pool owns: the stretchers voices take, the scratch they share and the
/// common latency. Built on the main thread by [`VoicePool::enable_keep_tempo`].
pub(crate) struct KeepTempoPool {
    lead: usize,
    /// Half a stretcher block: its input and output latency alike.
    half_block: usize,
    // Boxed so a voice holds a pointer, not the stretcher's few hundred bytes of headers.
    #[allow(clippy::vec_box)]
    pub(crate) spares: Vec<Box<KeepTempoStretcher>>,
    mid: [Vec<f32>; 2],
    wet: [Vec<f32>; 2],
}

pub(crate) enum Mode {
    /// Decided at the first block, when the note's tuning expression has arrived.
    Unresolved,
    /// Not stretched: the key is the root's pitch, or out of range, or no stretcher was left.
    Bypass,
    /// Stretched: the stretcher's anchored time map sets how many repitched frames each chunk reads.
    Stretch(Box<KeepTempoStretcher>),
}

/// How many changes of one kind can be in flight through a voice's latency (about 70 ms at
/// 48 kHz: a point every 2 ms).
const IN_FLIGHT: usize = 36;
const KINDS: usize = 4;

/// A keep-tempo voice's expression changes in flight, one ring per kind. A pan, pressure or
/// brightness acts on audio `lead` frames old, so it lands `lead` frames after the host's
/// frame, as the note-off does; a tuning moves the read, so it lands when the read reaches
/// the output at the same moment (see [`KeepTempoVoice::delay`]). Counted on the voice's own
/// frame clock, so no block cut matters. A ring that is full replaces its newest entry: a lane
/// that dense loses points between its ends, and no kind ever loses its last value (the last
/// push of a kind is in its ring, or overwrote a newer-than-all entry of it there).
pub(crate) struct DelayedExpressions {
    /// Output frames this voice has run, counted in its render loop; wraps (entries are due
    /// within a lead, far under 2^31 frames).
    clock: u32,
    /// `(due frame, value)`, in due order within a kind.
    rings: [[(u32, f32); IN_FLIGHT]; KINDS],
    head: [u8; KINDS],
    len: [u8; KINDS],
}

impl DelayedExpressions {
    pub(crate) fn new() -> Self {
        Self {
            clock: 0,
            rings: [[(0, 0.0); IN_FLIGHT]; KINDS],
            head: [0; KINDS],
            len: [0; KINDS],
        }
    }

    /// `kind` takes `value` `delay` frames from now.
    pub(crate) fn push(&mut self, delay: u32, kind: ExpressionKind, value: f64) {
        let k = kind as usize;
        let entry = (self.clock.wrapping_add(delay), value as f32);
        let (head, len) = (usize::from(self.head[k]), usize::from(self.len[k]));
        if len < IN_FLIGHT {
            self.rings[k][(head + len) % IN_FLIGHT] = entry;
            self.len[k] += 1;
        } else {
            self.rings[k][(head + len - 1) % IN_FLIGHT] = entry;
        }
    }

    /// Frames until the oldest change of `kind` is due (0 when it is), if one waits.
    pub(crate) fn due_in(&self, kind: ExpressionKind) -> Option<u32> {
        let k = kind as usize;
        let (due, _) = self.rings[k][usize::from(self.head[k])];
        (self.len[k] > 0).then(|| (due.wrapping_sub(self.clock) as i32).max(0) as u32)
    }

    /// The oldest change of `kind` due at the current frame, if any.
    pub(crate) fn pop_due(&mut self, kind: ExpressionKind) -> Option<f64> {
        let k = kind as usize;
        if self.due_in(kind)? > 0 {
            return None;
        }
        let value = self.rings[k][usize::from(self.head[k])].1;
        self.head[k] = ((usize::from(self.head[k]) + 1) % IN_FLIGHT) as u8;
        self.len[k] -= 1;
        Some(f64::from(value))
    }

    /// The voice has rendered one more frame.
    pub(crate) fn next_frame(&mut self) {
        self.clock = self.clock.wrapping_add(1);
    }
}

pub(crate) struct KeepTempoVoice {
    /// Source frames per output frame at the root's pitch (the sample-rate ratio).
    pub(crate) speed: f32,
    pub(crate) mode: Mode,
    /// The common latency.
    pub(crate) lead: usize,
    /// Source frames the playhead is behind where a voice started on the key press would be
    /// ([`Self::lag`]): `speed` per rendered frame less what each read frame advanced the
    /// playhead. Two sums, each added to in frame order, so how a render is cut into chunks
    /// never changes the bits. They grow with the playhead; the rounding stays far below a
    /// source frame over hours. Both scaled by [`VoicePool::retime`] with the playhead.
    pub(crate) lag_out: f64,
    pub(crate) lag_in: f64,
    /// Silent frames of the repitched stream (output frames when unstretched) still to feed.
    pub(crate) pre: usize,
    /// Output frames before the envelope starts.
    pub(crate) env_lead: usize,
    pub(crate) release_in: Option<usize>,
    /// Output frames a mid-note tuning waits to land when the read reaches the output: the
    /// whole lead unstretched, the lead less the stretcher's delay at this pitch (the
    /// silence fed first) stretched. Set when the mode is decided.
    tune_delay: u32,
    /// Expression changes still to land.
    pub(crate) delayed: DelayedExpressions,
    pub(crate) source_ended: bool,
    /// Output frames until the stretcher's tail is out, once the source has ended.
    pub(crate) drain: Option<usize>,
}

impl KeepTempoVoice {
    /// The unplayed lead, which the release anchor is placed ahead of the playhead by.
    pub(crate) fn lag(&self) -> f64 {
        self.lag_out - self.lag_in
    }

    /// Frames `kind` waits before it lands, or `None` to apply it at once: a tuning before the
    /// mode is decided is the key's pitch, which decides it.
    pub(crate) fn delay(&self, kind: ExpressionKind) -> Option<u32> {
        match (kind, &self.mode) {
            (ExpressionKind::Tuning, Mode::Unresolved) => None,
            (ExpressionKind::Tuning, _) => Some(self.tune_delay),
            _ => Some(self.lead as u32),
        }
    }
}

impl VoicePool {
    /// Prepares the pool for keep-tempo voices: `stretchers` of them, one per voice that can
    /// be stretched at once (the others play unstretched but on time), and the shared scratch.
    /// Allocates: not for the audio thread.
    pub fn enable_keep_tempo(&mut self, sample_rate: u32, stretchers: usize) {
        let mut spares = Vec::with_capacity(self.voices.capacity());
        let first = KeepTempoStretcher::new(sample_rate);
        let half_block = first.0.input_latency();
        let lead = first.0.output_latency()
            + (KEEP_TEMPO_MAX_PITCH * first.0.input_latency() as f64).round() as usize;
        let count = stretchers
            .min(KEEP_TEMPO_VOICES)
            .min(self.voices.capacity());
        for _ in 1..count {
            spares.push(Box::new(first.sibling()));
        }
        if count > 0 {
            spares.push(Box::new(first));
        }
        self.kt = Some(KeepTempoPool {
            lead,
            half_block,
            spares,
            mid: [vec![0.0; MID_CAP], vec![0.0; MID_CAP]],
            wet: [vec![0.0; CHUNK], vec![0.0; CHUNK]],
        });
    }

    /// The latency a keep-tempo voice sounds behind its key, in output frames; 0 until
    /// [`Self::enable_keep_tempo`].
    pub fn keep_tempo_lead(&self) -> usize {
        self.kt.as_ref().map_or(0, |k| k.lead)
    }

    /// [`Self::note_on_at`] for a voice that keeps the song's tempo at any pitch.
    /// `playback_ratio` is the whole reading speed (pitch times `tempo_speed`);
    /// `tempo_speed` is what the playhead advances per output frame at the root's pitch.
    /// Without [`Self::enable_keep_tempo`] this is a plain note-on.
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_keep_tempo(
        &mut self,
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope_params: AdsrParams,
        start_frame: f64,
        gain: f32,
        tempo_speed: f32,
    ) {
        self.note_on_at(
            note,
            note_id,
            playback_ratio,
            envelope_params,
            start_frame,
            gain,
        );
        let Some(lead) = self.kt.as_ref().map(|k| k.lead) else {
            return;
        };
        if let Some(voice) = self.voices.last_mut() {
            voice.kt = Some(KeepTempoVoice {
                speed: tempo_speed.max(f32::MIN_POSITIVE),
                mode: Mode::Unresolved,
                lead,
                lag_out: 0.0,
                lag_in: 0.0,
                pre: 0,
                env_lead: lead,
                release_in: None,
                tune_delay: 0,
                delayed: DelayedExpressions::new(),
                source_ended: false,
                drain: None,
            });
        }
    }

    /// Takes a removed voice's stretcher back.
    pub(crate) fn recycle(kt: &mut Option<KeepTempoPool>, mut voice: Voice) {
        let Some(state) = voice.kt.take() else {
            return;
        };
        if let (Mode::Stretch(stretcher), Some(pool)) = (state.mode, kt.as_mut()) {
            if pool.spares.len() < pool.spares.capacity() {
                pool.spares.push(stretcher);
            }
        }
    }

    /// The oldest voice, removed (a hard cut).
    pub(crate) fn steal_oldest(&mut self) {
        self.steal_oldest_where(|_| true);
    }

    /// The oldest voice `eligible` accepts, removed; whether there was one.
    pub(crate) fn steal_oldest_where(&mut self, eligible: impl Fn(&Voice) -> bool) -> bool {
        let oldest = (self.voices.iter().enumerate())
            .filter(|(_, v)| eligible(v))
            .min_by_key(|(_, v)| v.age)
            .map(|(i, _)| i);
        let Some(oldest) = oldest else {
            return false;
        };
        let voice = self.voices.remove(oldest);
        Self::recycle(&mut self.kt, voice);
        true
    }

    /// Hands out the stretchers before the block renders, oldest key first. A stretchable key
    /// finding none left fades the oldest stretched voice out (the pool's steal, over
    /// [`STEAL_FADE_SECS`]) and waits, silent and undecided, for that voice's stretcher, which
    /// [`Self::free_faded_stretchers`] takes the moment the fade is done.
    fn assign_stretchers(&mut self) {
        let frames = self.steal_fade_frames();
        let (mut after, mut waiting) = (None, 0);
        loop {
            let Some(kt) = self.kt.as_ref() else {
                return;
            };
            let next = (self.voices.iter())
                .filter(|v| v.wants_stretch_decision() && after.is_none_or(|a| v.age > a))
                .min_by_key(|v| v.age)
                .map(|v| (v.age, v.wants_stretch()));
            let Some((age, stretchable)) = next else {
                return;
            };
            after = Some(age);
            if stretchable && kt.spares.is_empty() {
                // One stretcher must come free for every key waiting.
                waiting += 1;
                let freeing = (self.voices.iter())
                    .filter(|v| v.is_stretching() && v.is_ending())
                    .count();
                if freeing < waiting {
                    self.fade_oldest_sounding_where(frames, Voice::is_stretching);
                }
                if self.kt.as_ref().is_some_and(|k| k.spares.is_empty()) {
                    continue;
                }
                waiting -= 1;
            }
            let (Some(kt), Some(voice)) = (
                self.kt.as_mut(),
                self.voices.iter_mut().find(|v| v.age == age),
            ) else {
                return;
            };
            voice.resolve_keep_tempo(kt);
        }
    }

    /// Takes the stretcher of every voice whose fade-out is done: it plays nothing more, and
    /// a key is waiting for it.
    fn free_faded_stretchers(&mut self) {
        let Some(pool) = self.kt.as_mut() else {
            return;
        };
        for voice in self.voices.iter_mut().filter(|v| v.faded_out()) {
            let Some(state) = voice.kt.as_mut() else {
                continue;
            };
            if let Mode::Stretch(stretcher) = std::mem::replace(&mut state.mode, Mode::Bypass) {
                pool.spares.push(stretcher);
            }
        }
    }

    /// Output frames until a stretcher a waiting key needs comes free, if one waits and one is
    /// fading out.
    fn frames_until_a_stretcher_frees(&self) -> Option<usize> {
        if !self.voices.iter().any(Voice::wants_stretch_decision) {
            return None;
        }
        (self.voices.iter())
            .filter(|v| v.is_stretching() && v.is_ending())
            .map(Voice::fade_out_left)
            .min()
    }

    /// Renders every voice, a keep-tempo voice through its stretcher. A key waiting for a
    /// stolen voice's stretcher starts the frame that voice has faded out, inside this block
    /// if it does (so within [`STEAL_FADE_SECS`] of the key).
    pub(crate) fn render_voices_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        self.free_faded_stretchers();
        self.assign_stretchers();
        let n = out_l.len().min(out_r.len());
        let split = self
            .frames_until_a_stretcher_frees()
            .filter(|&f| f > 0 && f < n);
        let Some(split) = split else {
            self.render_voices(left, right, quality, out_l, out_r);
            return;
        };
        let (head_l, tail_l) = out_l.split_at_mut(split);
        let (head_r, tail_r) = out_r.split_at_mut(split);
        self.render_voices(left, right, quality, head_l, head_r);
        self.free_faded_stretchers();
        self.assign_stretchers();
        self.render_voices(left, right, quality, tail_l, tail_r);
    }

    /// One pass over the voices; a key still waiting for its stretcher plays nothing.
    fn render_voices<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let bank = self.sinc_bank.as_deref();
        for voice in &mut self.voices {
            match (&mut self.kt, voice.kt.is_some()) {
                (Some(_), true) if voice.wants_stretch_decision() => {}
                (Some(kt), true) => {
                    voice.render_keep_tempo(left, right, quality, bank, out_l, out_r, kt)
                }
                _ => voice.render_stereo(left, right, quality, bank, out_l, out_r),
            }
        }
    }
}

impl Voice {
    /// The voice's pitch against the tempo-kept speed.
    fn kept_pitch(&self) -> f64 {
        (self.ratio() / self.kt.as_ref().map_or(1.0, |k| k.speed)) as f64
    }

    /// A keep-tempo voice whose stretcher (or lack of one) is not decided yet.
    fn wants_stretch_decision(&self) -> bool {
        self.kt
            .as_ref()
            .is_some_and(|k| matches!(k.mode, Mode::Unresolved))
    }

    /// Whether the key's pitch is one a stretcher can hold.
    fn wants_stretch(&self) -> bool {
        let pitch = self.kept_pitch();
        (pitch - 1.0).abs() > ONE_CENT && KEEP_TEMPO_PITCH_RANGE.contains(&pitch)
    }

    /// Whether the voice holds a stretcher.
    pub(crate) fn is_stretching(&self) -> bool {
        self.kt
            .as_ref()
            .is_some_and(|k| matches!(k.mode, Mode::Stretch(..)))
    }

    fn resolve_keep_tempo(&mut self, pool: &mut KeepTempoPool) {
        let pitch = self.kept_pitch();
        let stretchable = self.wants_stretch();
        let Some(kt) = self.kt.as_mut() else {
            return;
        };
        if !matches!(kt.mode, Mode::Unresolved) {
            return;
        }
        match stretchable.then(|| pool.spares.pop()).flatten() {
            Some(mut stretcher) => {
                stretcher.0.reset();
                let wait = (KEEP_TEMPO_MAX_PITCH - pitch).max(0.0) * pool.half_block as f64;
                kt.pre = (wait / pitch).round() as usize;
                kt.tune_delay = wait.round() as u32;
                kt.mode = Mode::Stretch(stretcher);
            }
            None => {
                kt.pre = kt.lead;
                kt.tune_delay = kt.lead as u32;
                kt.mode = Mode::Bypass;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_keep_tempo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        bank: Option<&SincBank>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        pool: &mut KeepTempoPool,
    ) {
        // A voice waiting out its Delay holds its stretcher too: nothing is fed until it is out.
        let wait = self.take_wait(out_l.len().min(out_r.len()));
        let (out_l, out_r) = (&mut out_l[wait..], &mut out_r[wait..]);
        let n = out_l.len().min(out_r.len());
        let KeepTempoPool {
            half_block,
            mid,
            wet,
            ..
        } = pool;
        let Some(mut kt) = self.kt.take() else {
            return;
        };
        // Pan, pressure and brightness land between frames below, and the flags follow; a tuning
        // lands between chunks, which end where one is due.
        let (mut gains_on, mut tilt_on) = (
            !self.expressions.gains_are_unity(),
            !self.expressions.brightness_is_neutral(),
        );
        let mut done = 0;
        while done < n {
            if self.envelope.is_finished() || kt.drain == Some(0) {
                break;
            }
            while let Some(value) = kt.delayed.pop_due(ExpressionKind::Tuning) {
                self.expressions.set(ExpressionKind::Tuning, value);
            }
            let mut b = (n - done).min(CHUNK);
            if let Some(due) = kt.delayed.due_in(ExpressionKind::Tuning) {
                b = b.min(due as usize);
            }
            let ratio = self.ratio();
            let cutoff_scale = self.cutoff_scale();
            let table = bank.map(|bank| bank.pick(cutoff_scale));
            let pitch = (ratio / kt.speed) as f64;
            // The pitch the stretcher actually runs at.
            let pitch = pitch.clamp(
                *KEEP_TEMPO_PITCH_RANGE.start(),
                *KEEP_TEMPO_PITCH_RANGE.end(),
            );
            let m = match &mut kt.mode {
                Mode::Stretch(stretcher) => {
                    stretcher.0.set_rate(1.0 / pitch);
                    stretcher.0.input_needed(b)
                }
                _ => b,
            };
            let [mid_l, mid_r] = mid;
            let mut ended_at = None;
            for j in 0..m {
                if kt.pre > 0 {
                    kt.pre -= 1;
                    mid_l[j] = 0.0;
                    mid_r[j] = 0.0;
                } else if self.playhead >= self.source_len(left) as f64 {
                    if !kt.source_ended {
                        kt.source_ended = true;
                        ended_at = Some(j);
                    }
                    mid_l[j] = 0.0;
                    mid_r[j] = 0.0;
                } else {
                    // The release lands where the playhead has caught up with the anchor.
                    if self.release_ahead.is_some_and(|d| d <= 0.0) {
                        self.release_started_at = Some(self.playhead.round() as i64);
                        self.release_ahead = None;
                    }
                    (mid_l[j], mid_r[j]) =
                        self.read_pair(left, right, quality, table, cutoff_scale);
                    self.playhead += ratio as f64;
                    kt.lag_in += ratio as f64;
                    if let Some(d) = self.release_ahead.as_mut() {
                        *d -= ratio as f64;
                    }
                }
            }
            let [wet_l, wet_r] = wet;
            let (dry_l, dry_r): (&[f32], &[f32]) = match &mut kt.mode {
                Mode::Stretch(stretcher) => {
                    // The output frame that takes the first silent frame in; the stretcher's tail
                    // then follows it, counted from there rather than from the chunk's end.
                    if let (Some(j), None) = (ended_at, kt.drain) {
                        let taken = (1..=b).find(|&i| stretcher.0.input_needed(i) > j);
                        let tail = 2.0 * *half_block as f64 * (1.0 + pitch);
                        kt.drain = Some(taken.unwrap_or(b) - 1 + tail.ceil() as usize);
                    }
                    stretcher.0.process_anchored(
                        &[&mid_l[..m], &mid_r[..m]],
                        &mut [&mut wet_l[..b], &mut wet_r[..b]],
                    );
                    (&wet_l[..b], &wet_r[..b])
                }
                _ => (&mid_l[..b], &mid_r[..b]),
            };
            for i in 0..b {
                // The drain counts rendered frames, so the render stops on the same one however
                // it is cut.
                if let Some(left) = kt.drain.as_mut() {
                    if *left == 0 {
                        break;
                    }
                    *left -= 1;
                }
                kt.lag_out += kt.speed as f64;
                if let Some(c) = kt.release_in {
                    if c == 0 {
                        self.envelope.note_off();
                        kt.release_in = None;
                    } else {
                        kt.release_in = Some(c - 1);
                    }
                }
                let mut landed = false;
                for kind in [
                    ExpressionKind::Pan,
                    ExpressionKind::Pressure,
                    ExpressionKind::Brightness,
                ] {
                    while let Some(value) = kt.delayed.pop_due(kind) {
                        self.expressions.set(kind, value);
                        landed = true;
                    }
                }
                if landed {
                    // Expressions land between frames here, not between blocks.
                    gains_on |= !self.expressions.gains_are_unity();
                    tilt_on |= !self.expressions.brightness_is_neutral();
                }
                kt.delayed.next_frame();
                if kt.env_lead > 0 {
                    kt.env_lead -= 1;
                    continue;
                }
                if self.envelope.is_finished() {
                    break;
                }
                // Values that landed before this first sounding frame were its starting values.
                self.expressions.begin_playing();
                let env = self.envelope.advance() * self.fade_gain();
                let (mut l, mut r) = (dry_l[i], dry_r[i]);
                if tilt_on {
                    self.expressions.next_brightness();
                    (l, r) = self.tilt_frame(l, r);
                }
                if gains_on {
                    let (gain_l, gain_r) = self.expressions.next_gains();
                    out_l[done + i] += l * env * self.gain * gain_l;
                    out_r[done + i] += r * env * self.gain * gain_r;
                } else {
                    out_l[done + i] += l * env * self.gain;
                    out_r[done + i] += r * env * self.gain;
                }
            }
            if kt.source_ended && kt.drain.is_none() {
                // Unstretched, nothing is in flight.
                kt.drain = Some(0);
            }
            done += b;
        }
        self.kt = Some(kt);
    }
}
