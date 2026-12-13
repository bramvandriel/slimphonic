//! The block clock: one block's transport and song position, and the pending seek/stop/tempo handling.

use super::*;
use crate::audio_backend::frames_to_ns;
use crate::tempo_map::{SongClock, TempoMap};

/// One block's transport and song position, worked out once by
/// `begin_block` and read by every later phase of `mix_callback`.
#[derive(Clone, Copy)]
pub(super) struct BlockClock<'a> {
    /// Song time for everything this block converts: the installed map at the engine's
    /// rate, searching the segments the block touches.
    pub(super) song: SongClock<'a>,
    /// Which publish of the GUI's the installed map is.
    pub(super) map_generation: u64,
    /// The generation the map before this one had.
    pub(super) prev_map_generation: u64,
    /// The playhead moved because a map was installed (the 3 ms clip ramp then).
    pub(super) playhead_remapped: bool,
    pub(super) frame_count: usize,
    /// When this block's live events land (see `LiveTiming`).
    pub(super) live_timing: crate::live_events::LiveTiming,
    /// A GUI Stop/seek was applied at the start of this block.
    pub(super) seeked: bool,
    /// A flat map replaced a flat map: old tempo over new, by which the playhead was just
    /// rescaled (and every frozen note-off deadline still has to be, `render_track`). Any
    /// other install remaps from beats.
    pub(super) tempo_rescale: Option<f64>,
    pub(super) reset_generation: u64,
    /// `EngineShared::panic_generation` as this block found it.
    pub(super) panic_generation: u64,
    pub(super) is_playing: bool,
    /// The playhead as this block found it.
    pub(super) base_sample: u64,
    /// The master fader, linear.
    pub(super) master: f32,
    pub(super) sr64: f64,
    /// See `loop_wrap_offset`.
    pub(super) wrap_at: Option<u32>,
    /// Where song time continues after a wrap (the loop range start).
    pub(super) loop_start: u64,
    /// Where the next block starts (`WrapPlan::next_playhead`).
    pub(super) next_playhead: u64,
    /// The pass this block plays, `(start, end)` in song beats, when the transport wraps at
    /// its end (playing, no take running on past it, not parking there for clip play): at
    /// `end` song time goes on from `start`. `None` when it does not wrap. The live hold's
    /// grid (`GridHold::cycle`) plays a target at or past `end` where the song wraps.
    pub(super) cycle: Option<(f64, f64)>,
    /// `EngineShared::audio_take` as this block loaded it (the one load per block).
    pub(super) audio_take: bool,
    /// Where this block's song time starts (see `begin_block`).
    pub(super) effective_base: u64,
    /// A render runs (`render.rs`).
    pub(super) rendering: bool,
    /// While rendering, where the stop beat falls in this block (see
    /// `render::stop_offset`): clip scheduling stops there and every
    /// scheduled note ends; 0 from the stop beat on. `None` otherwise.
    pub(super) stop_offset: Option<u32>,
    pub(super) song_pos_beats: f64,
    pub(super) override_epoch: u64,
    pub(super) transport: crate::instrument::TransportInfo,
    /// Frames from the loop's last wrap to the start of this block, or
    /// `u64::MAX` (see `TransportInfo::delayed`).
    pub(super) frames_since_wrap: u64,
    /// Frames played from the latest Play to the start of this block, loop wraps and seeks
    /// included, or `u64::MAX` while stopped (the smoke run's measuring span).
    pub(super) frames_since_play: u64,
    /// Beats played since the latest start, up to this block's first frame.
    pub(super) beats_played: f64,
}

/// How many output frames after a block's first frame its audio is heard:
/// the path compensation (last block's plan), the Master chain and the
/// master clip's fixed delay. Take timing maps a song position to the frame
/// it is heard at with it.
pub(super) fn heard_lateness(shared: &EngineShared) -> u64 {
    lateness_with(shared, shared.master_effects.total_latency_samples())
}

/// `heard_lateness` for the GUI: Master's latency from the GUI's copy of the chain, so a poll
/// never takes the render lock the callback needs (a busy chain skips the whole Master chain).
pub(super) fn gui_heard_lateness(shared: &EngineShared) -> u64 {
    lateness_with(shared, shared.master_effects.gui_latency_samples())
}

fn lateness_with(shared: &EngineShared, master_chain_latency: u32) -> u64 {
    let factor = shared.oversampling_factor.load(Ordering::Relaxed);
    shared.master_path_latency.load(Ordering::Relaxed) as u64
        + master_chain_latency as u64
        + crate::oversampling::latency_frames(factor) as u64
}

/// `heard_lateness` in ns: what an external sync adds to the time a block's first frame leaves
/// the device to get the time it is heard (`AudioEngine::song_beat_heard_at` adds the same
/// frames), so the anchored start and MIDI clock out agree with it.
pub(super) fn heard_lateness_ns(shared: &EngineShared, sample_rate: u32) -> u64 {
    frames_to_ns(heard_lateness(shared), sample_rate).max(0) as u64
}

/// How long before `anchor_ns` (an anchored start's wall time) output frame `frame` is heard,
/// negative once it is past: the one heard-time arithmetic of the anchored start, whether
/// `begin_block` holds or advances by it or `anchor_split_frame` cuts a callback at it. `None`
/// without a heard time (a render, freewheeling).
fn anchor_lead_ns(
    shared: &EngineShared,
    heard: Option<(u64, i64)>,
    frame: u64,
    anchor_ns: u64,
    sample_rate: u32,
) -> Option<i64> {
    let (first, heard_ns) = heard?;
    let heard = heard_ns
        + frames_to_ns(frame.saturating_sub(first), sample_rate)
        + heard_lateness_ns(shared, sample_rate) as i64;
    Some(anchor_ns as i64 - heard)
}

fn anchor_pending(pending_anchor_ns: &AtomicU64) -> bool {
    pending_anchor_ns.load(Ordering::Relaxed) != NO_ANCHOR
}

/// Whether a block of `frame_count` frames from `out_frame` ends before an anchored start's
/// time is heard (no frame of it reaches the anchor), so the transport holds: an anchor more
/// than the anchor's own limit ahead (`pending_anchor_ahead_ns`) is not waited for.
fn anchor_holds(
    shared: &EngineShared,
    heard: Option<(u64, i64)>,
    anchor_ns: u64,
    out_frame: u64,
    frame_count: usize,
    sample_rate: u32,
) -> bool {
    let lead = |frame| anchor_lead_ns(shared, heard, frame, anchor_ns, sample_rate);
    anchor_ns != NO_ANCHOR
        && lead(out_frame + frame_count as u64 - 1).is_some_and(|last| last > 0)
        && lead(out_frame)
            .is_some_and(|first| first <= shared.pending_anchor_ahead_ns.load(Ordering::Relaxed))
}

/// The frame of a callback of `frames` frames from `first_frame` (see `RoutingScratch::heard`)
/// where an anchored start's time is reached, when that is neither its first frame nor beyond
/// it: `process` cuts the callback there, so the chunk before holds (`anchor_holds`) and the one
/// from it starts the song.
pub(super) fn anchor_split_frame(
    shared: &EngineShared,
    heard: Option<(u64, i64)>,
    anchor_ns: u64,
    frames: usize,
    sample_rate: u32,
) -> Option<usize> {
    let (first_frame, _) = heard?;
    let lead = |k: usize| {
        anchor_lead_ns(
            shared,
            heard,
            first_frame + k as u64,
            anchor_ns,
            sample_rate,
        )
        .unwrap_or(i64::MIN)
    };
    let ahead = lead(0);
    if !(1..=shared.pending_anchor_ahead_ns.load(Ordering::Relaxed)).contains(&ahead) {
        return None;
    }
    let estimate = (ahead as i128 * sample_rate as i128 + 999_999_999) / 1_000_000_000;
    // The estimate may be a frame off from the nanosecond truncations; settle it on the first
    // frame that is heard at or after the anchor.
    let mut k = (estimate as usize).clamp(1, frames);
    while k > 1 && lead(k - 1) <= 0 {
        k -= 1;
    }
    while k < frames && lead(k) > 0 {
        k += 1;
    }
    (k < frames).then_some(k)
}

/// `mix_callback`'s first phase: applies a pending Stop/seek, reads the
/// transport, finds the loop wrap, and ends every automation override
/// at the start of a new pass.
pub(super) fn begin_block<'a>(
    shared: &EngineShared,
    routing_scratch: &mut RoutingScratch,
    sample_rate: u32,
    frame_count: usize,
    out_frame: u64,
    map: &'a TempoMap,
    installed: bool,
) -> BlockClock<'a> {
    let EngineShared {
        playing,
        playhead_samples,
        time_sig_num,
        time_sig_den,
        song_end_beats,
        loop_range,
        stop_at_loop_end,
        master_volume,
        pending_seek,
        pending_anchor_ns,
        reset_generation,
        panic_generation,
        audio_take,
        midi_take,
        ..
    } = shared;
    // Live events land one block after they arrived (see `LiveTiming`).
    let block_start_ns = crate::live_events::now_ns();
    let live_timing = crate::live_events::LiveTiming {
        prev_block_start_ns: routing_scratch.prev_block_start_ns,
        sample_rate,
        frames: frame_count,
    };
    routing_scratch.prev_block_start_ns = block_start_ns;
    // Loaded before `playing`, with Acquire pairing with the Release
    // `fetch_add` at the end of `AudioEngine::stop_at`: stop stores `playing =
    // false` first, so a block that sees the new generation also sees the
    // transport stopped and never schedules notes in the block it resets.
    let reset_generation = reset_generation.load(Ordering::Acquire);
    let panic_generation = panic_generation.load(Ordering::Acquire);
    let mut is_playing = playing.load(Ordering::Relaxed);
    let sr64 = sample_rate as f64;
    // For positions anywhere in the song (a seek, the loop, the song end); the block's own
    // stretches get a hinted copy below.
    let anywhere = SongClock::new(map, sr64);
    // `playhead_samples` has exactly one writer, this callback: a GUI
    // Stop/seek posts its beat here instead, converted by the map this block
    // runs on, so a tempo change posted alongside it can't move it.
    let target = pending_seek.swap(NO_SEEK, Ordering::Relaxed);
    let mut seeked = target != NO_SEEK;
    // An anchored start heard after this block ends holds the transport: the block is stopped,
    // and the seek goes back for the next one unless the GUI posted a newer seek meanwhile
    // (then its own anchor, stored before its seek, is the one in place). The anchor is only
    // read, so it never overwrites a newer one.
    // A transport that does not play yet holds an anchored seek too: the caller posts the seek
    // first and plays after, and a block between them must not take the seek and lose its anchor.
    if seeked
        && (anchor_pending(pending_anchor_ns) && !is_playing
            || is_playing
                && anchor_holds(
                    shared,
                    routing_scratch.heard,
                    pending_anchor_ns.load(Ordering::Relaxed),
                    out_frame,
                    frame_count,
                    sample_rate,
                ))
    {
        let _ =
            pending_seek.compare_exchange(NO_SEEK, target, Ordering::Relaxed, Ordering::Relaxed);
        seeked = false;
        is_playing = false;
    }
    if seeked {
        let beats = f64::from_bits(target);
        let mut samples = anywhere.frame_at_beat(beats).max(0) as u64;
        // An external clock's Start, posted with when it arrived: this block is heard
        // `late` after that, so the song begins that far in. The advanced position is an
        // ordinary seek's from here on (loop latch, players, automation).
        let anchor = pending_anchor_ns.swap(NO_ANCHOR, Ordering::Relaxed);
        if anchor != NO_ANCHOR && is_playing {
            let lead = anchor_lead_ns(
                shared,
                routing_scratch.heard,
                out_frame,
                anchor,
                sample_rate,
            );
            if let Some(late) = lead.map(|lead| -lead) {
                if (1..=MAX_ANCHOR_AGE_NS).contains(&late) {
                    samples += (late as i128 * sample_rate as i128 / 1_000_000_000) as u64;
                }
            }
        }
        playhead_samples.store(samples, Ordering::Relaxed);
    }
    // The playhead is kept in samples, so a tempo change alone would move
    // its beat position (at bar 33 a 120 -> 128 BPM change jumped it
    // eight beats ahead). A flat map over a flat map rescales it by the
    // tempo ratio; any other install puts it on the beat it had. A seek
    // applied this block was already converted by the new map and wins.
    let both_flat = routing_scratch.last_map_flat && map.is_flat();
    let tempo_rescale = if both_flat {
        rescale_ratio(routing_scratch.last_start_bpm, map.start_bpm, seeked)
    } else {
        None
    };
    let prev_map_generation = routing_scratch.last_map_generation;
    let mut base_sample = playhead_samples.load(Ordering::Relaxed);
    let mut playhead_remapped = false;
    if let Some(ratio) = tempo_rescale {
        base_sample = (base_sample as f64 * ratio).round() as u64;
        playhead_samples.store(base_sample, Ordering::Relaxed);
        playhead_remapped = true;
    } else if installed && !both_flat && !seeked && routing_scratch.playhead_beat.is_finite() {
        let kept = anywhere.frame_at_beat(routing_scratch.playhead_beat).max(0) as u64;
        playhead_remapped = kept != base_sample;
        base_sample = kept;
        playhead_samples.store(base_sample, Ordering::Relaxed);
    }
    routing_scratch.last_start_bpm = map.start_bpm;
    routing_scratch.last_map_flat = map.is_flat();
    routing_scratch.last_map_generation = map.generation;
    let master = master_volume.get() / 100.0;
    // The loop wraps inside this callback, at its exact frame, to the loop
    // range's start (see `schedule::wrap_plan`, `schedule_block`). The
    // loop is always on: without a range it is the whole song, `(0,
    // song_end)`, and both are pushed every frame.
    let loop_samples = LoopSamples::resolve(
        loop_range.load_bits(),
        song_end_beats.get().max(1.0) as f64,
        &anywhere,
        frame_count,
    );
    let audio_take = audio_take.load(Ordering::Relaxed);
    let midi_take = midi_take.load(Ordering::Relaxed);
    let recording = audio_take || midi_take;
    // A render plays straight through, as a take past its range does.
    let rendering = shared.render.is_active();
    let started = is_playing && !routing_scratch.was_playing;
    let range_key = loop_samples.valid.then(|| loop_range.load_bits());
    // The pass a recording begins in decides whether it may loop: only a
    // range it started inside, with the pass heading for the range end.
    // A second take joining a running one does not re-judge.
    // The latch is judged as the re-decision below would leave it.
    if !recording {
        routing_scratch.started_in_range = false;
    } else if !routing_scratch.was_recording {
        let relatch = seeked || started || routing_scratch.last_loop_range != Some(range_key);
        let latched = if relatch {
            base_sample < loop_samples.end
        } else {
            routing_scratch.wrap_to_range
        };
        // The GUI pushes (0, song end) for "no range": that is no range.
        let real_range = loop_samples.valid
            && !(loop_samples.start == 0 && loop_samples.end == loop_samples.song_end);
        routing_scratch.started_in_range = real_range && latched;
    }
    routing_scratch.was_recording = recording;
    let no_wrap = schedule::no_wrap(recording, routing_scratch.started_in_range) || rendering;
    // Where this pass ends is latched (`wrap_to_range`), and re-decided
    // from the playhead only when the playhead or the range moved for
    // another reason than playing on.
    if seeked
        || started
        || routing_scratch.last_loop_range != Some(range_key)
        || (routing_scratch.was_no_wrap && !no_wrap)
    {
        routing_scratch.wrap_to_range = base_sample < loop_samples.end;
    }
    routing_scratch.last_loop_range = Some(range_key);
    routing_scratch.was_no_wrap = no_wrap;
    let mut plan = if is_playing {
        wrap_plan(
            base_sample,
            frame_count,
            loop_samples.start,
            loop_samples.end,
            loop_samples.song_end,
            no_wrap,
            routing_scratch.wrap_to_range,
        )
    } else {
        WrapPlan {
            wrap_at: None,
            loop_start: loop_samples.start,
            cycle_to_range: base_sample < loop_samples.end,
            next_playhead: base_sample,
            latch: routing_scratch.wrap_to_range,
        }
    };
    // Clip play past the audible content: where the loop would wrap, stop
    // with the playhead parked on the end this pass heads for. A block that
    // starts on the end plays nothing; a block that crosses it plays on
    // (up to one block) and parks at the end.
    let parks_at_loop_end = stop_at_loop_end.load(Ordering::Relaxed);
    if is_playing && plan.wrap_at.is_some() && parks_at_loop_end {
        let end = if routing_scratch.wrap_to_range {
            loop_samples.end
        } else {
            loop_samples.song_end
        };
        playing.store(false, Ordering::Relaxed);
        if plan.wrap_at == Some(0) {
            is_playing = false;
        }
        plan = WrapPlan {
            wrap_at: None,
            loop_start: plan.loop_start,
            cycle_to_range: routing_scratch.wrap_to_range,
            next_playhead: end,
            latch: routing_scratch.wrap_to_range,
        };
        playhead_samples.store(end, Ordering::Relaxed);
    }
    routing_scratch.wrap_to_range = plan.latch;
    let wrap_at = plan.wrap_at;
    // How long ago the loop wrapped, for the transport a latent path sees.
    let frames_since_wrap = if seeked || started || !is_playing {
        u64::MAX
    } else if wrap_at == Some(0) {
        0
    } else {
        routing_scratch.frames_since_wrap
    };
    let frames_since_play = if !is_playing {
        u64::MAX
    } else if started {
        0
    } else {
        routing_scratch.frames_since_play
    };
    routing_scratch.frames_since_play = if is_playing {
        frames_since_play.saturating_add(frame_count as u64)
    } else {
        0
    };
    routing_scratch.frames_since_wrap = match wrap_at {
        _ if !is_playing => u64::MAX,
        Some(w) if w > 0 => (frame_count as u64).saturating_sub(w as u64),
        _ => frames_since_wrap.saturating_add(frame_count as u64),
    };
    // A new pass through the song (a loop wrap, a Stop reset, a fresh Play)
    // hands every parameter the user took over back to automation: one
    // counter bump, no control visited.
    let stop_reset = reset_generation != routing_scratch.last_reset_generation;
    routing_scratch.was_playing = is_playing;
    routing_scratch.last_reset_generation = reset_generation;
    if wrap_at.is_some() || stop_reset || started {
        crate::automation_override::advance();
    }
    let override_epoch = crate::automation_override::current();
    // Where this block's song time starts for everything block-level
    // (automation, transport, metronome, effect playheads): a block that
    // starts at or past the loop end plays from the loop start, so nothing
    // ever runs at a position past the loop.
    let effective_base = if wrap_at == Some(0) {
        plan.loop_start
    } else {
        base_sample
    };
    // The block's at most two stretches of song time (before and after a wrap); the map
    // is searched only over the segments they touch.
    let (first_len, second) = match wrap_at {
        Some(w) if w > 0 => (
            w as u64,
            Some((plan.loop_start, frame_count as u64 - w as u64)),
        ),
        _ => (frame_count as u64, None),
    };
    let stretch = |from: u64, len: u64| {
        let beats = (
            anywhere.beat_at_frame(from.saturating_sub(1) as f64),
            anywhere.beat_at_frame((from + len + 1) as f64),
        );
        anywhere.hinted(beats.0, beats.1)
    };
    let mut song = stretch(effective_base, first_len);
    if let Some((from, len)) = second {
        song = song.hinted_over(stretch(from, len));
    }
    let song_pos_beats = song.beat_at_frame(effective_base as f64);
    // What this block advances the beats played by, along the map (a wrap adds the stretch
    // after it); the stamp carries the count at the block's first frame.
    let beats_played = if started {
        0.0
    } else {
        routing_scratch.beats_played
    };
    if is_playing {
        let mut advanced = song.beat_at_frame((effective_base + first_len) as f64) - song_pos_beats;
        if let Some((from, len)) = second {
            advanced += song.beat_at_frame((from + len) as f64) - song.beat_at_frame(from as f64);
        }
        routing_scratch.beats_played = beats_played + advanced;
    }
    // CLAP's per-frame tempo increment across the first stretch; a flat map has none.
    let tempo_inc = if map.is_flat() || first_len == 0 {
        0.0
    } else {
        let end = song.beat_at_frame((effective_base + first_len) as f64);
        (song.bpm_at(end) - song.bpm_at(song_pos_beats)) / first_len as f64
    };
    let stop_offset = rendering.then(|| {
        let stop = anywhere.frame_at_beat(shared.render.stop_beats()).max(0) as u64;
        render::stop_offset(effective_base, frame_count, stop)
    });
    // No cycle while rendering ("both 0 when the engine does not loop").
    let (loop_start_beats, loop_end_beats) = if rendering {
        (0.0, 0.0)
    } else if plan.cycle_to_range {
        (loop_samples.start_beats, loop_samples.end_beats)
    } else {
        (loop_samples.start_beats, loop_samples.song_end_beats)
    };
    // The same pass as the plugins' loop above (`wrap_plan`'s end: the range end once latched,
    // or after a wrap at the block's first frame; else the song end), only where it wraps.
    let cycle = (is_playing && !no_wrap && !parks_at_loop_end)
        .then_some((loop_start_beats, loop_end_beats));
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: song.bpm_at(song_pos_beats) as f32,
        tempo_inc,
        time_sig_num: time_sig_num.load(Ordering::Relaxed),
        time_sig_den: time_sig_den.load(Ordering::Relaxed),
        playing: is_playing,
        song_pos_beats,
        // The cycle this block's position plays: from the range start to
        // the range end, or to the song end past it.
        loop_start_beats,
        loop_end_beats,
        recording,
        no_wrap,
        playhead_samples: effective_base,
        frame_clock: out_frame,
        system_time_ns: block_start_ns.min(i64::MAX as u64) as i64,
        block_serial: routing_scratch.block_serial,
        offline: rendering || shared.freewheeling.load(Ordering::Relaxed),
    };
    // The GUI's view of which block is current; stored before the automation pass stamps it.
    shared
        .block_serial
        .store(routing_scratch.block_serial, Ordering::Relaxed);
    BlockClock {
        song,
        map_generation: map.generation,
        prev_map_generation,
        playhead_remapped,
        frames_since_wrap,
        frames_since_play,
        beats_played,
        frame_count,
        live_timing,
        seeked,
        tempo_rescale,
        reset_generation,
        panic_generation,
        is_playing,
        base_sample,
        master,
        sr64,
        wrap_at,
        loop_start: plan.loop_start,
        next_playhead: plan.next_playhead,
        cycle,
        audio_take,
        effective_base,
        rendering,
        stop_offset: stop_offset.flatten(),
        song_pos_beats,
        override_epoch,
        transport,
    }
}

/// Old tempo over new when the tempo changed since the previous block
/// (`last` is NaN before the first block) and no seek (already at the new
/// tempo) was applied this block.
pub(super) fn rescale_ratio(last: f64, tempo: f64, seeked: bool) -> Option<f64> {
    // not song time: a ratio of two tempos, not a conversion
    (!seeked && last.is_finite() && last != tempo).then(|| last / tempo)
}
