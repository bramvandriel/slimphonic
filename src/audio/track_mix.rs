//! Rendering the tracks and the master stage of one block.

use super::*;
use crate::note_log::{TapEvent, TapKind};

/// Delays `buffer` by `frames` through one of the track's preallocated alignment delays. A
/// wait past the delay's capacity is clamped and counted in `sidechain_misaligned_blocks`,
/// which counts any alignment wait that had to be clamped (the GUI does not read it). A wait of
/// 0 skips the line; a line that did not run in the block before (`serial`: a wait of 0, a muted
/// or wet-frozen track) is emptied first, so a rising wait never plays what it held earlier.
fn align_wait(
    track: &TrackHandle,
    delay: &Mutex<stereo_delay::StereoDelay>,
    buffer: &mut [f32],
    channels: usize,
    frames: usize,
    serial: u64,
) {
    if frames == 0 {
        return;
    }
    if frames > stereo_delay::MAX_ALIGN_FRAMES {
        track
            .effects
            .sidechain_misaligned_blocks
            .fetch_add(1, Ordering::Relaxed);
    }
    if let Ok(mut wait) = delay.try_lock_ignore_poison() {
        if !wait.ran_before(serial) {
            wait.reset();
        }
        wait.process(buffer, channels, frames);
    }
}

/// Grid assist's rule for this block: the published division and swing with the block's meter
/// and cycle, read here once on the callback. None while stopped (a count-in included) or
/// rendering, and while Grid assist is off.
pub(super) fn grid_hold(
    shared: &EngineShared,
    clock: &BlockClock,
) -> Option<crate::live_events::GridHold> {
    let division = shared.grid_assist.load(Ordering::Relaxed);
    (division > 0 && clock.is_playing && !clock.rendering).then(|| crate::live_events::GridHold {
        division,
        num: clock.transport.time_sig_num,
        den: clock.transport.time_sig_den,
        swing: crate::song_swing::current(),
        cycle: clock.cycle,
    })
}

/// Renders every track in `plan_routing`'s order, then does what needs the
/// finished tracks: the sum into Master and the render's stems.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_tracks(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    scratch: &mut CallbackScratch,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
    hardware: &mut HardwareBlock<'_>,
) {
    let dropouts = &shared.dropouts;
    let CallbackScratch {
        graph,
        routing: routing_scratch,
        phases: phase_times,
        ..
    } = scratch;
    let RoutingScratch {
        out_edges,
        direct_to_master,
        direct_to_master_gain,
        in_edges,
        pos,
        block_serial,
        order,
        compensation,
        sidechain_wait,
        incoming_max_latency,
        effective_latency,
        master_gain_curve,
        note_group,
        feeds_members,
        ..
    } = &*routing_scratch;
    let rendering = clock.rendering;
    let ctx = GraphCtx {
        shared,
        tracks,
        clock,
        out_channels,
        sample_rate,
        heard_ns: hardware.heard_ns,
        block_serial: *block_serial,
        pos,
        out_edges,
        in_edges,
        compensation,
        sidechain_wait,
        incoming_max_latency,
        effective_latency,
        note_group,
        feeds_members,
        // What a delivered live event needs to be dated on the song's timeline.
        capture: crate::live_events::BlockCapture {
            base_sample: clock.effective_base,
            wrap_at: clock.wrap_at,
            loop_start_sample: clock.loop_start,
            song: clock.song,
            frame_clock: clock.transport.frame_clock,
            playing: clock.is_playing,
            sink: Some(crate::live_events::CaptureSink {
                queue: &shared.captured,
                dropped: &dropouts.midi_capture_dropped,
            }),
            grid: grid_hold(shared, clock),
            hold: crate::live_events::HoldRule::current(),
        },
    };
    let shape = parallel::BlockShape {
        frames: clock.frame_count,
        out_channels,
        sample_rate,
        rendering,
    };
    let track_work_start = phase_times.as_ref().map(|_| std::time::Instant::now());
    // Before any track, on the caller, so the serial loop and the graph's tasks read the same
    // Group output.
    run_group_chains(&ctx, graph.caller());
    match graph.plan(shared, tracks, routing_scratch, &shape) {
        Some((pool, k)) => {
            shared
                .graph_workers_peak
                .fetch_max(k as u32, Ordering::Relaxed);
            // A panicking task aborts the run; the caller panics like a serial
            // panic would, inside `render_in_blocks`' `catch_unwind`.
            if graph.run(pool, k, &ctx, order).is_err() {
                panic!("a track task panicked");
            }
            if let Some(phases) = phase_times.as_mut() {
                phases.graph_k = k as u8;
                phases.graph_late = pool.last_run_was_late();
                phases.graph_invited = pool.last_run_arrivals(&mut phases.graph_arrivals) as u8;
            }
        }
        None => {
            // Counted only while the graph is enabled: with it off every block
            // is serial and the number would say nothing.
            let enabled = shared.graph_cap.load(Ordering::Relaxed) > 0;
            if enabled {
                DropoutCounters::add(&dropouts.graph_serial_blocks, 1);
            }
            // The cause log wants every track's cost, Threads Off included.
            let measure = (phase_times.is_some() && !rendering)
                || (enabled && graph.measure_this_serial_block());
            let task = graph.caller();
            for &i in order.iter() {
                #[cfg(test)]
                let _timer = TrackTimer {
                    times: phase_times.as_mut(),
                    index: i,
                    start: std::time::Instant::now(),
                };
                if measure {
                    parallel::render_measured(i, &ctx, task);
                } else {
                    render_track(i, &ctx, task);
                }
            }
        }
    }

    if let (Some(start), Some(phases)) = (track_work_start, phase_times.as_mut()) {
        phases.track_work = start.elapsed().as_nanos() as u64;
    }

    // After every track: the stems and the direct-to-Master sum, in `order`,
    // from the tracks that rendered this block (a muted track's output is
    // not this block's).
    let through_master_stem = rendering
        .then(|| shared.render.through_master_stem())
        .flatten();
    for &i in order.iter() {
        let track = &tracks[i];
        // A latency measurement's pings replace an Output Bus's send for as long as they are
        // published; a muted Bus sends them too.
        if !rendering {
            if let Some(current) = track.ping.current() {
                if let Some(ping) = current.as_ref() {
                    let frames = output.len() / out_channels.max(1);
                    hardware_bus::play_ping(track, ping, frames, sample_rate, hardware);
                    continue;
                }
            }
        }
        // A track that did not render this block (stale) adds nothing; a busy buffer is counted.
        track.output.read(*block_serial, dropouts, |out| {
            // A render's stem tap: post-fader and delay-compensated, after this
            // track's own inserts and before its routes.
            if rendering {
                shared.render.record_stem(track.id(), out);
            }
            // An Audio Output Bus sends its post-fader sum to its hardware ports and nowhere
            // else; its Master edge is never staged, and a render has no hardware to feed.
            if !rendering {
                if let Some(hw) = track.hardware_out.current().and_then(|g| **g) {
                    hardware_bus::write_extra_outputs(
                        hw,
                        out,
                        out_channels,
                        &mut hardware.extra_outputs,
                        &dropouts.hardware_out_lost,
                    );
                    return;
                }
            }
            // A through-master stem pass: Master hears only that stem, at its
            // tap (the Master fader but no route gain), whatever the track
            // routes to; every other track stays out of Master.
            let into_master = match through_master_stem {
                Some(stem) => (track.id() == stem).then_some(1.0),
                None => direct_to_master[i].then_some(direct_to_master_gain[i]),
            };
            // A 0-gain edge adds nothing, so skip it: `x * 0.0` is NaN for a NaN or infinite
            // sample (a Reference track's plugin must never reach the mix). Bit-identical
            // for finite input; one compare per edge per block.
            if let (Some(edge_gain), true) =
                (into_master.filter(|&g| g != 0.0), out.len() == output.len())
            {
                for (frame, &master_g) in master_gain_curve.iter().enumerate() {
                    let g = master_g * edge_gain;
                    let base = frame * out_channels;
                    for o in 0..out_channels {
                        output[base + o] += out[base + o] * g;
                    }
                }
            }
        });
    }
}

/// Everything a track's task reads that is shared and fixed for the block:
/// references and copies only, so tasks can later run on other threads.
pub(super) struct GraphCtx<'a> {
    pub(super) shared: &'a EngineShared,
    pub(super) tracks: &'a [Arc<TrackHandle>],
    pub(super) clock: &'a BlockClock<'a>,
    pub(super) out_channels: usize,
    pub(super) sample_rate: u32,
    /// When this callback's first frame is heard, for the notes a MIDI Output Bus forwards.
    pub(super) heard_ns: u64,
    /// `RoutingScratch::block_serial` of this block.
    pub(super) block_serial: u64,
    /// Each track's place in the rendering order.
    pub(super) pos: &'a [usize],
    pub(super) out_edges: &'a [Vec<usize>],
    pub(super) in_edges: &'a [Vec<(usize, f32)>],
    pub(super) compensation: &'a [u32],
    pub(super) sidechain_wait: &'a [u32],
    pub(super) incoming_max_latency: &'a [u32],
    pub(super) effective_latency: &'a [u32],
    /// `RoutingScratch::note_group` and `feeds_members` of this block.
    pub(super) note_group: &'a [Option<usize>],
    pub(super) feeds_members: &'a [bool],
    /// What a delivered live event needs to be dated on the song's timeline.
    pub(super) capture: crate::live_events::BlockCapture<'a>,
}

/// What every track does first in a block, muted or not, and a Group's pre-pass before it
/// schedules: a pending Stop reset and panic acknowledged, the audio chain's panic, the note-off
/// deadlines put on a newly installed map. Each step is keyed by its generation, so a second
/// call in the same block does nothing. `note_source`: a Group whose notes its instruments
/// play, reset like an instrument track (its scheduled notes and live ring cleared) through a
/// sink that writes into `scratch_log`.
fn catch_up(
    track: &TrackHandle,
    clock: &BlockClock,
    scratch_log: &mut Vec<TapEvent>,
    note_source: bool,
) {
    // A pending Stop/shutdown reset, acknowledged even by a muted
    // track or one without an instrument, so `reset_all_and_wait`
    // never waits on them. A busy instrument retries next block.
    if track.reset_applied.load(Ordering::Relaxed) != clock.reset_generation {
        if let Ok(mut slot) = track.instrument.try_lock_audio() {
            match slot.as_mut() {
                Some(instrument) => track.apply_reset(instrument.as_mut()),
                None if note_source => {
                    track.apply_reset(&mut RecordingSink::new(None, scratch_log));
                    scratch_log.clear();
                }
                None => track.reset_midi_stage(),
            }
            track
                .reset_applied
                .store(clock.reset_generation, Ordering::Release);
        }
    }
    // A pending panic, likewise for every track, muted or not; a busy
    // instrument or effect retries next block.
    if track.panic_applied.load(Ordering::Relaxed) != clock.panic_generation {
        if let Ok(mut slot) = track.instrument.try_lock_audio() {
            match slot.as_mut() {
                Some(instrument) => track.apply_panic(instrument.as_mut()),
                None if note_source => {
                    track.apply_panic(&mut RecordingSink::new(None, scratch_log));
                    scratch_log.clear();
                }
                None => track.reset_midi_stage(),
            }
            track
                .panic_applied
                .store(clock.panic_generation, Ordering::Release);
        }
    }
    track.effects.apply_panic(clock.panic_generation);
    // A map installed since this track last ran moves its frozen note-off deadlines onto the
    // new map. Before the muted return, so a track skipped for any reason catches up.
    let applied = track.map_generation_applied.load(Ordering::Relaxed);
    if applied != clock.map_generation {
        // A flat map over a flat map in the block it came in: today's ratio, for a track that
        // saw the map before; every other case puts each deadline back on its beat.
        match clock
            .tempo_rescale
            .filter(|_| applied == clock.prev_map_generation)
        {
            Some(ratio) => track.rescale_note_off_deadlines(ratio),
            None => track.remap_note_off_deadlines(&clock.song),
        }
        track
            .map_generation_applied
            .store(clock.map_generation, Ordering::Relaxed);
    }
}

/// A track's own notes of the block into `instrument`: live input first (a held key, the
/// test-note button, a clip preview), regardless of transport, none in a render; then the
/// clips', each onset and note-off at its own frame offset (`schedule_block`).
fn feed_track_notes(
    track: &TrackHandle,
    ctx: &GraphCtx,
    instrument: &mut dyn Instrument,
    live: bool,
    rechase: bool,
    note_offs: &mut Vec<super::schedule::QueuedOff>,
    note_ons: &mut Vec<Onset>,
) {
    let clock = ctx.clock;
    let fate = if clock.rendering {
        Some(LiveFate::Discard)
    } else {
        live.then_some(LiveFate::Play)
    };
    if let Some(fate) = fate {
        track.consume_live(
            fate,
            Some(instrument),
            &clock.live_timing,
            &ctx.capture,
            &ctx.shared.dropouts,
        );
    }
    if clock.is_playing {
        let dropped = schedule_block(
            track,
            instrument,
            note_offs,
            note_ons,
            clock.effective_base as i64,
            clock.frame_count,
            clock.wrap_at,
            clock.loop_start as i64,
            rechase,
            clock.stop_offset,
            &clock.song,
        );
        DropoutCounters::add(&ctx.shared.dropouts.midi_events_dropped, dropped);
    } else {
        // No schedule pass reads this block's releases, and a live release on a key no clip
        // note holds is recorded too.
        track.clear_live_offs();
    }
}

/// The block as `track`'s MIDI effects stage sees it.
fn stage_block<'a>(ctx: &'a GraphCtx, track: &'a TrackHandle) -> midi_stage::StageBlock<'a> {
    let clock = ctx.clock;
    midi_stage::StageBlock {
        chain: crate::effects::ChainBlock {
            frames: clock.frame_count,
            sample_rate: ctx.sample_rate,
            map: clock.song.map(),
            transport: &clock.transport,
            playhead_samples: clock.effective_base,
            lateness: crate::effects::InputLateness {
                frames: 0,
                frames_since_wrap: clock.frames_since_wrap,
            },
        },
        channels: ctx.out_channels,
        panic_generation: clock.panic_generation,
        held: &track.midi_held,
        seeked: clock.seeked,
    }
}

/// The pre-pass, on the caller before any track renders: every Group some instrument takes
/// its notes from runs them (its clips, takes, patterns and live keys) through its MIDI chain
/// once, into `group_out`, which each member then plays as its own notes. A Group whose chain
/// does not run passes them through unchanged. A muted Group runs too: muting it mutes its
/// members, which take nothing, as before.
pub(super) fn run_group_chains(ctx: &GraphCtx, task: &mut TaskScratch) {
    for (g, _) in ctx.feeds_members.iter().enumerate().filter(|(_, &f)| f) {
        run_group_chain(g, ctx, task);
    }
}

fn run_group_chain(g: usize, ctx: &GraphCtx, task: &mut TaskScratch) {
    let track = &ctx.tracks[g];
    let clock = ctx.clock;
    let dropouts = &ctx.shared.dropouts;
    let TaskScratch {
        note_offs,
        note_ons,
        note_scratch,
        midi_stage: stage_scratch,
        ..
    } = task;
    catch_up(track, clock, note_scratch, true);
    // The Group's slot holds no instrument; holding its lock makes this the live ring's one
    // consumer, as it is for any track. A miss leaves the keys queued and plays nothing of the
    // Group this block.
    let Ok(_slot) = track.instrument.try_lock_audio() else {
        DropoutCounters::add(&dropouts.lost_instrument_lock, 1);
        track.midi_effects.idle_block(clock.panic_generation);
        return;
    };
    let Some(mut out) = track.group_out.try_open(dropouts) else {
        track.midi_effects.idle_block(clock.panic_generation);
        return;
    };
    out.clear();
    let runs = midi_stage::runs(&track.midi_effects);
    track
        .midi_held
        .note_block(&track.midi_effects, runs, clock.transport.block_serial);
    // A force-end due (this block's, or one held back by a block this pass could not run)
    // goes to the members as ordinary offs at frame 0, ahead of the block's notes: each member
    // plays `group_out` once, and passes an off only for a key it holds from the Group
    // (`StageKeys::admits_from_group`), so every member gets each off once.
    let dropped = track.midi_held.service(None, Some(&mut out));
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
    let mut feed = |sink: &mut dyn Instrument| {
        feed_track_notes(track, ctx, sink, true, clock.seeked, note_offs, note_ons);
    };
    if runs {
        midi_stage::run(
            &track.midi_effects,
            stage_scratch,
            feed,
            None,
            Some(&mut out),
            &stage_block(ctx, track),
            dropouts,
        );
    } else {
        let mut sink = RecordingSink::new(None, &mut out);
        feed(&mut sink);
        DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
        note_log::sort_by_offset(&mut out);
        track.midi_effects.idle_block(clock.panic_generation);
    }
    // Before the guard goes, so a member that reads `group_out` sees the record of it too.
    track.midi_held.sounding.fold(&out, ctx.block_serial);
    drop(out);
    track.group_out.mark(ctx.block_serial);
}

/// One track: instrument, live input, routed-in audio, inserts,
/// fader/pan, compensation, meters, then its block into its own `output`
/// for Master and the tracks it feeds to pull.
pub(super) fn render_track(i: usize, ctx: &GraphCtx, task: &mut TaskScratch) {
    let GraphCtx {
        shared,
        tracks,
        clock,
        out_channels,
        sample_rate,
        capture,
        ..
    } = ctx;
    let (out_channels, sample_rate) = (*out_channels, *sample_rate);
    let dropouts = &shared.dropouts;
    let BlockClock {
        frame_count,
        live_timing,
        reset_generation,
        panic_generation,
        is_playing,
        song,
        wrap_at,
        loop_start,
        effective_base,
        transport,
        seeked,
        tempo_rescale,
        rendering,
        stop_offset,
        ..
    } = **clock;
    let effective_latency = ctx.effective_latency;
    let track = &tracks[i];
    let TaskScratch {
        track: track_scratch,
        sidechain: sidechain_scratch,
        input: input_scratch,
        received,
        note_offs,
        note_ons,
        note_scratch,
        midi_stage: stage_scratch,
    } = task;
    let block_len = track_scratch.len();
    let mut sidechain_lookup = |source_id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
        copy_sidechain_tap(
            tracks,
            effective_latency,
            source_id,
            ctx.block_serial,
            block_len,
            scratch,
            dropouts,
        )
    };
    // A Group some instrument takes its notes from: they ran in the pre-pass, so nothing here
    // feeds them, runs its MIDI chain or drains its live keys again.
    let feeds = ctx.feeds_members[i];
    // The Group whose chain output this instrument plays as its own; none while a Groovebox
    // Play has taken it.
    let group = ctx.note_group[i].filter(|_| !track.group_notes_withheld());
    catch_up(track, clock, note_scratch, feeds);
    if !feeds {
        // A Group no member plays keeps no record, so none is stale when one links again.
        track.midi_held.sounding.forget();
    }
    if track.muted.load(Ordering::Relaxed)
        && !(rendering && shared.render.forces_unmuted(track.id()))
    {
        // The Group's notes go on without it; it chases them when it plays again.
        track.group_chase_due.store(true, Ordering::Relaxed);
        // Not processed, but its plugins still take pending params.
        track.deliver_pending_params();
        // A muted input's monitor is drained and dropped, not left to
        // fill: a full ring would read as lost audio, and unmuting
        // would start on stale input.
        if let Some(input) = track.input.current() {
            if let Some(capture) = input.as_ref() {
                capture.discard_monitor();
            }
        }
        if !rendering {
            // A rope-fed Recording track keeps cutting its take while muted.
            hand_rope_to_input(ctx, i, transport.frame_clock, out_channels, block_len);
            if feeds {
                // The pre-pass drained the ring.
            } else if let Ok(mut slot) = track.instrument.try_lock_audio() {
                // The ring is only ever popped under the instrument lock; a busy one leaves it
                // for next block. A take track records the keys routed to it and plays none;
                // any other track also drains, so nothing queued fires on unmute.
                let fate = if track.drain_monitor.load(Ordering::Relaxed) {
                    LiveFate::CaptureOnly
                } else {
                    LiveFate::ReleasesOnly
                };
                track.consume_live(
                    fate,
                    slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                    &live_timing,
                    capture,
                    dropouts,
                );
            }
        }
        // No MIDI effects stage on a muted track: its chain only keeps up, the keys its output
        // holds end now (or at the first block that gets the instrument), and its plugins are
        // reset before the unmute's first block. A muted Group's chain runs on in the pre-pass:
        // its muted members take nothing of it, as they took nothing of its notes before.
        if !feeds {
            track.midi_effects.idle_block(panic_generation);
            track.midi_stage_skipped();
        }
        if !feeds
            && (track.midi_held.needs_service()
                || track.midi_held.holds_group_keys()
                || track.midi_held.delays.is_queued())
        {
            if let Ok(mut slot) = track.instrument.try_lock_audio() {
                // What the delay lines hold back ends as the chain's notes do: its releases go
                // to the instrument now, its note-ons never sound.
                track
                    .midi_held
                    .delays
                    .release_into(slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument));
                let dropped = track.midi_held.service(
                    slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                    None,
                );
                DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
                // The keys its Group's output holds here end too, since a muted member takes
                // none of the Group's offs: straight to the instrument, except, behind a chain
                // of its own, a note that went through it, which the force-end of that chain's
                // keys just above ended.
                track.end_group_keys(
                    slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                    !midi_stage::runs(&track.midi_effects),
                );
            }
        }
        // Its buffers keep last block's stamp, so no reader takes them.
        return;
    }
    track_scratch.fill(0.0);
    if !rendering {
        // Borrowed, not cloned: the last `Arc` must never drop on this thread.
        if let Some(current) = track.midi_out.current() {
            if let Some(target) = current.as_ref() {
                hardware_bus::forward_roped_notes(i, ctx, target, note_scratch);
            }
        }
    }
    let frozen_mode = track.frozen_mode();
    // A frozen buffer takes the place of the strip up to its tap: the dry
    // one of the instrument and the input stage, the wet one of everything
    // up to the sidechain tap. Either way it lands in `track_scratch` now. Stopped, it plays
    // nothing, as the clip player does: the parked playhead would repeat one block.
    if frozen_mode != FROZEN_NONE && is_playing {
        let played = match track.frozen.current() {
            Some(frozen) => frozen.as_ref().as_ref().is_some_and(|frozen| {
                frozen.copy_block(
                    effective_base,
                    loop_start,
                    wrap_at,
                    stop_offset,
                    track_scratch,
                    out_channels,
                );
                true
            }),
            None => false,
        };
        if played {
            track.frozen_blocks_played.fetch_add(1, Ordering::Relaxed);
        }
    }

    // Set when the instrument comes back from a freeze: its sounding notes are chased again.
    let resumed = std::cell::Cell::new(false);
    // The track's MIDI effects, between the notes and everything that hears them; with the chain
    // empty or off, the sites below run as if it were not there.
    let midi_chain = !feeds && midi_stage::runs(&track.midi_effects);
    // Instruments render regardless of transport so live input can be
    // monitored while stopped. Pan and fader apply further down, once.
    //
    // The notes an instrument is sent (live keys first, then the
    // clips') also go into the track's note log while an effect takes
    // this track as its MIDI source; `RecordingSink` is the instrument
    // to the scheduler and writes the log on the way through. Without
    // an instrument, or with its lock missed, the clips' notes still
    // reach the log, so a receiver follows the song. The log holds the
    // notes after the MIDI chains, as late as those are; a receiver takes
    // that number with them and puts each note back on its song frame
    // (`copy_note_log`).
    let mut log = if track.note_listeners() > 0 {
        let mut log = track.note_out.try_open(dropouts);
        if let Some(log) = log.as_mut() {
            log.clear();
            track.set_note_log_lateness(track.note_log_lateness(midi_chain, group.is_some()));
        }
        log
    } else {
        None
    };
    // A chain off or emptied, or changed since the last block, ends the keys its output
    // holds: the offs its plugins would have sent never come.
    if !feeds {
        track
            .midi_held
            .note_block(&track.midi_effects, midi_chain, transport.block_serial);
    }
    let mut stage_ran = false;
    let stage_block = || stage_block(ctx, track);
    // The Group's chain output joins this instrument's notes: with no chain of its own they are
    // collected and replayed in time order, as the stage replays its output.
    let merges_group = group.is_some_and(|g| {
        tracks[g]
            .group_out
            .read(ctx.block_serial, dropouts, |events| !events.is_empty())
            == Read::Fresh(true)
    });
    let mut feed_notes = |instrument: &mut dyn Instrument, live: bool| {
        if feeds {
            return;
        }
        // `live`: these notes reach the instrument (not only the log), which then holds the
        // Group's keys. A link gone or changed ends what the old Group's output holds here, at
        // frame 0, on the path its note took: through this track's own chain or around it.
        if live && track.midi_held.relink(group.map_or(0, |g| tracks[g].id())) {
            track.end_group_keys(Some(instrument), true);
        }
        // The Group's output: ordinary notes for this instrument, each with its own `LIVE` flag
        // and lit like its own; a Group clip's `BYPASS` goes around this track's chain too (as
        // written, marked `GROUP`).
        let feed_group_event = |instrument: &mut dyn Instrument, event: &TapEvent| {
            if live {
                if !track.midi_held.admits_from_group(event) {
                    return;
                }
                match event.kind {
                    TapKind::NoteOn => track.mark_note_on(event.key),
                    TapKind::NoteOff => {
                        track.mark_note_off(event.key);
                        // After this block's own notes: a clip note on the key restarts at the
                        // next block's start.
                        track.note_live_off_sent(event.key, 0);
                    }
                    _ => {}
                }
            }
            let flags = if event.is_bypass() {
                TapEvent::BYPASS | TapEvent::GROUP
            } else {
                0
            };
            note_log::send_flagged(instrument, flags, |sink| {
                event.replay(sink, event.is_live())
            });
        };
        // `leading`: only the offs that open the Group's output at frame 0 (its force-ends),
        // which go before this track's own notes, so a forced off never cuts an own note
        // starting on that key at frame 0; otherwise the rest, after them.
        let feed_group = |instrument: &mut dyn Instrument, leading: bool| {
            let Some(g) = group else {
                return;
            };
            tracks[g]
                .group_out
                .read(ctx.block_serial, dropouts, |events| {
                    let lead = events
                        .iter()
                        .take_while(|e| e.offset_frames == 0 && e.kind == TapKind::NoteOff)
                        .count();
                    let part = if leading {
                        &events[..lead]
                    } else {
                        &events[lead..]
                    };
                    for event in part {
                        feed_group_event(instrument, event);
                    }
                });
        };
        feed_group(instrument, true);
        // Back from a mute or a freeze: the Group's notes still sounding start again here, at
        // frame 0, as a fresh Group note would (the member's own clips are chased by the
        // catch-up, `rechase` below). Not before a block that feeds the instrument, and not
        // until the Group's record is this block's.
        if live && (resumed.get() || track.group_chase_due.load(Ordering::Relaxed)) {
            let chased = group.is_none_or(|g| {
                tracks[g]
                    .midi_held
                    .sounding
                    .chase(ctx.block_serial, |event| {
                        if !track.midi_held.group_holds(event.channel, event.key) {
                            feed_group_event(instrument, &event);
                        }
                    })
            });
            track.group_chase_due.store(!chased, Ordering::Relaxed);
        }
        // A freeze's way back chases the clips' sounding notes again.
        let rechase = is_playing && (seeked || resumed.take());
        // Behind a Group's latent chain this track's own notes wait as long as the Group's
        // output did (`StageDelays::own`), so both reach this track's chain and instrument
        // together; with no latency and nothing queued they go straight on.
        let own_delay = group.map_or(0, |_| track.group_midi_latency());
        let line = &track.midi_held.delays.own;
        if line.engaged(own_delay) {
            note_scratch.clear();
            let mut sink = RecordingSink::new(None, note_scratch);
            feed_track_notes(track, ctx, &mut sink, live, rechase, note_offs, note_ons);
            DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
            note_log::sort_by_offset(note_scratch);
            line.pass(
                note_scratch.iter().copied(),
                own_delay,
                &midi_stage::LineBlock {
                    start: transport.frame_clock,
                    frames: frame_count,
                    seeked,
                },
                dropouts,
                |event| event.send(instrument),
            );
        } else {
            feed_track_notes(track, ctx, instrument, live, rechase, note_offs, note_ons);
        }
        feed_group(instrument, false);
    };
    let missed = match track.instrument.try_lock_audio() {
        Ok(mut slot) if frozen_mode != FROZEN_NONE => {
            // Not rendered, but it gets what a muted track's does: pending
            // parameters, its live events dropped. The clips' notes still
            // reach the log, so a MIDI route from this track follows the song.
            track.consume_live(
                LiveFate::Discard,
                slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                &live_timing,
                capture,
                dropouts,
            );
            if let Some(instrument) = slot.as_mut() {
                instrument.deliver_pending_params();
            }
            track.instrument_skipped.store(true, Ordering::Relaxed);
            if log.is_none() && !feeds {
                // Frozen with no listener, the stage does not run, and what the delay lines
                // hold back ends as on a muted track: the way back resets the instrument.
                track.midi_stage_skipped();
                track
                    .midi_held
                    .delays
                    .release_into(slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument));
            }
            // A Group's force-ends go to its members, in the pre-pass.
            if !feeds {
                let dropped = track.midi_held.service(
                    slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                    log.as_deref_mut(),
                );
                DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
            }
            if let (Some(log), true) = (log.as_deref_mut(), midi_chain) {
                // The chain still runs into the log, so a listener hears the same notes frozen
                // or not.
                midi_stage::run(
                    &track.midi_effects,
                    stage_scratch,
                    |sink| feed_notes(sink, false),
                    None,
                    Some(log),
                    &stage_block(),
                    dropouts,
                );
                stage_ran = true;
            } else if let Some(log) = log.as_deref_mut() {
                let mut sink = RecordingSink::new(None, log);
                feed_notes(&mut sink, false);
                DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
                note_log::sort_by_offset(log);
            }
            false
        }
        Ok(mut slot) => {
            // Back from a freeze: the instrument sat out blocks, so it starts
            // clean and the clips' sounding notes are chased again.
            if track.instrument_skipped.swap(false, Ordering::Relaxed) {
                if let Some(instrument) = slot.as_mut() {
                    track.apply_reset(instrument.as_mut());
                }
                resumed.set(true);
            }
            // A force-end due (this block's or one a missed lock held back) goes first, at frame 0;
            // a Group's goes to its members, in the pre-pass.
            if !feeds {
                let dropped = track.midi_held.service(
                    slot.as_mut().map(|i| i.as_mut() as &mut dyn Instrument),
                    log.as_deref_mut(),
                );
                DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
            }
            match (slot.as_mut(), log.as_deref_mut()) {
                (instrument, log) if midi_chain && (instrument.is_some() || log.is_some()) => {
                    midi_stage::run(
                        &track.midi_effects,
                        stage_scratch,
                        |sink| feed_notes(sink, true),
                        instrument.map(|i| i.as_mut() as &mut dyn Instrument),
                        log,
                        &stage_block(),
                        dropouts,
                    );
                    stage_ran = true;
                }
                (instrument, log) if merges_group && (instrument.is_some() || log.is_some()) => {
                    midi_stage::replay_in_order(
                        stage_scratch,
                        |sink| feed_notes(sink, true),
                        instrument.map(|i| i.as_mut() as &mut dyn Instrument),
                        log,
                        dropouts,
                    );
                }
                (Some(instrument), None) => feed_notes(instrument.as_mut(), true),
                (instrument, Some(log)) => {
                    let mut sink = RecordingSink::new(
                        instrument.map(|i| i.as_mut() as &mut dyn Instrument),
                        log,
                    );
                    feed_notes(&mut sink, true);
                    DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
                    note_log::sort_by_offset(log);
                }
                (None, None) => {}
            }
            if let Some(instrument) = slot.as_mut() {
                let render_start = std::time::Instant::now();
                // Unity here: the input stage's gain and pan ramp below,
                // over the instrument and the live input together.
                instrument.render(
                    track_scratch,
                    out_channels,
                    sample_rate,
                    1.0,
                    1.0,
                    &transport,
                );
                // Silence, not a dry pass (an instrument has none), and a reset like a Stop's on
                // the first bad block of an episode.
                if track
                    .audio_guard
                    .screen(track_scratch, out_channels, &dropouts.plugin_bad_audio)
                {
                    instrument.reset();
                }
                DropoutCounters::add(
                    &dropouts.midi_events_dropped,
                    instrument.take_dropped_events().min(u64::from(u32::MAX)) as u32,
                );
                let budget_secs = frame_count as f64 / sample_rate.max(1) as f64;
                if budget_secs > 0.0 {
                    track.instrument_cpu_load.fetch_max(
                        (render_start.elapsed().as_secs_f64() / budget_secs * 100.0) as f32,
                    );
                }
            }
            false
        }
        Err(_) => true,
    };
    if missed {
        DropoutCounters::add(&dropouts.lost_instrument_lock, 1);
        // The live keys stay queued for the instrument; the clips'
        // notes reach the log through no instrument (after the MIDI effects, which play nothing
        // this block).
        if let (Some(log), true) = (log.as_deref_mut(), midi_chain) {
            midi_stage::run(
                &track.midi_effects,
                stage_scratch,
                |sink| feed_notes(sink, false),
                None,
                Some(log),
                &stage_block(),
                dropouts,
            );
            stage_ran = true;
        } else if let Some(log) = log.as_deref_mut() {
            let mut sink = RecordingSink::new(None, log);
            feed_notes(&mut sink, false);
            DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
            note_log::sort_by_offset(log);
        }
    }
    if log.is_some() {
        drop(log);
        track.note_out.mark(ctx.block_serial);
    }
    if !stage_ran && !feeds {
        track.midi_effects.idle_block(panic_generation);
    }

    // The track's clips, played by the engine: song time from the block's wrap
    // plan, never from `playhead_samples`. Added under the live input below.
    match track.clip_schedule.current() {
        Some(schedule) if is_playing && frozen_mode == FROZEN_NONE => clip_player::play_block(
            &schedule,
            sample_rate,
            &track.clip_player,
            &BlockTiming {
                base: effective_base,
                loop_start,
                wrap_at,
                stop_offset,
                song,
                rescaled: tempo_rescale.is_some() || clock.playhead_remapped,
                map_generation: clock.map_generation,
            },
            track_scratch,
            out_channels,
        ),
        _ => track.clip_player.stand_down(),
    }

    // Live external input (a bound Recording track, `plans/
    // 20260919.AudioInput.md`): mixed in on top of
    // whatever the track already rendered above, through
    // the same input stage below.
    // `try_lock` only, like every other per-block read here: a
    // miss is silence for this block, never a stall.
    if frozen_mode != FROZEN_NONE {
        // The file has the input baked in: whatever it monitors is dropped.
        if let Some(input) = track.input.current() {
            if let Some(capture) = input.as_ref() {
                capture.discard_monitor();
            }
        }
    } else if out_channels >= 2 {
        if let Some(input) = track.input.current() {
            // A render hears no live input: drained, as on a muted track; so is the input of
            // a take track and of a Bus whose take track plays instead.
            let drain = rendering || track.drain_monitor.load(Ordering::Relaxed);
            if let (Some(capture), true) = (input.as_ref(), drain) {
                capture.discard_monitor();
            } else if let Some(capture) = input.as_ref() {
                let frames = track_scratch.len() / out_channels;
                if input_scratch.len() < frames * 2 {
                    input_scratch.resize(frames * 2, 0.0);
                }
                let popped = capture.pop_monitor_stereo(&mut input_scratch[..frames * 2]);
                for f in 0..popped {
                    track_scratch[f * out_channels] += input_scratch[f * 2];
                    track_scratch[f * out_channels + 1] += input_scratch[f * 2 + 1];
                }
            }
        }
    }

    // The input stage: Input gain and Input pan, ramped like the
    // fader, on this track's own signal only (routed-in audio joins
    // after).
    let (in_l, in_r) = input_stage_gains(
        track.input_gain_control.delivered_value(ctx.block_serial),
        track.input_pan_control.delivered_value(ctx.block_serial),
    );
    if frozen_mode != FROZEN_NONE {
        // Baked into the file.
    } else if out_channels >= 2 {
        let ended_l = ramp_gain(
            track_scratch,
            0,
            out_channels,
            load_f32(&track.last_input_gain_l_bits),
            in_l,
        );
        let ended_r = ramp_gain(
            track_scratch,
            1,
            out_channels,
            load_f32(&track.last_input_gain_r_bits),
            in_r,
        );
        store_f32(&track.last_input_gain_l_bits, ended_l);
        store_f32(&track.last_input_gain_r_bits, ended_r);
    } else {
        // Mono out has no pan, as the fader's own mono path.
        let gain = track.input_gain_control.delivered_value(ctx.block_serial) / 100.0;
        let ended = ramp_gain(
            track_scratch,
            0,
            1,
            load_f32(&track.last_input_gain_l_bits),
            gain,
        );
        store_f32(&track.last_input_gain_l_bits, ended);
    }

    // A track render's dry tap: this track's own signal, before the routes.
    if rendering && frozen_mode != FROZEN_WET {
        shared.render.record_tap(
            track.id(),
            render::TapPoint::Dry,
            track_scratch,
            track.instrument_latency_in_use(),
        );
    }

    let wet_frozen = frozen_mode == FROZEN_WET;
    let input_late = if wet_frozen {
        0
    } else {
        track
            .instrument_latency_in_use()
            .saturating_add(ctx.incoming_max_latency[i])
            .saturating_add(ctx.sidechain_wait[i])
    };
    if wet_frozen {
        // The file has the routed-in audio and the chain in it.
        track.effects.skip_frozen_block();
    } else {
        // Pull what upstream tracks routed here, scaled by each edge's gain, in
        // the order they render: a source muted this block wrote nothing, and
        // one placed after this track (a routing cycle) has not rendered yet.
        // The fold runs even with no sources: `x + 0.0` turns -0.0 into +0.0.
        received.clear();
        received.resize(track_scratch.len(), 0.0);
        // The latest audible cable that really arrives (a cable closing a loop is skipped).
        // `effective_latency` is final once `plan_routing` has run.
        let mut incoming: Option<usize> = None;
        for &(src, g) in ctx.in_edges[i].iter() {
            let source = &tracks[src];
            if !is_forward_edge(ctx.pos, src, i) {
                continue;
            }
            if g > 0.0 {
                incoming = Some(
                    incoming
                        .unwrap_or(0)
                        .max(ctx.effective_latency[src] as usize),
                );
            }
            source.output.read(ctx.block_serial, dropouts, |out| {
                if out.len() == received.len() {
                    for (d, s) in received.iter_mut().zip(out.iter()) {
                        *d += *s * g;
                    }
                }
            });
        }
        // The model is serial: the own sound (instrument, clip player, dry-frozen file, live
        // input) waits for the cable's latency and the cabled-in sum for the instrument's, so
        // both reach the chain `instrument + incoming` late, as `input_late` says. Live
        // monitoring on such a track is late by design; an exemption would move the live input
        // out of `track_scratch` first. An Input Bus's hardware return is already lined up with
        // what feeds it (`return_latency`), so its own sound does not wait again.
        // A line at wait 0 is skipped; `align_wait` empties one that did not run last block.
        let own_wait = match incoming {
            Some(incoming) if track.return_latency() == 0 => incoming,
            _ => 0,
        };
        align_wait(
            track,
            &track.own_sound_wait,
            track_scratch,
            out_channels,
            own_wait,
            ctx.block_serial,
        );
        let received_wait = match incoming {
            Some(_) => track.instrument_latency_in_use() as usize,
            None => 0,
        };
        align_wait(
            track,
            &track.received_wait,
            received,
            out_channels,
            received_wait,
            ctx.block_serial,
        );
        for (d, s) in track_scratch.iter_mut().zip(received.iter()) {
            *d += *s;
        }
        if !rendering {
            hand_rope_to_input(ctx, i, transport.frame_clock, out_channels, received.len());
        }

        // Insert effects run on the combined signal — post-gain,
        // pre-mix — before it's forwarded onward.
        // A slower sidechain source: the whole input waits for it.
        align_wait(
            track,
            &track.sidechain_wait,
            track_scratch,
            out_channels,
            ctx.sidechain_wait[i] as usize,
            ctx.block_serial,
        );
        // The notes a slot takes from another track: only from a track
        // that routes to this one (the rope is the route), is not muted
        // and is listened to; or this track's own, logged above before its chain runs.
        let routed_here = ctx.out_edges;
        let mut note_lookup = |source_id: u64, scratch: &mut Vec<crate::note_log::TapEvent>| {
            let src = tracks.iter().position(|t| t.id() == source_id)?;
            if src != i && !routed_here[src].contains(&i) {
                return None;
            }
            copy_note_log(&tracks[src], ctx.block_serial, scratch, dropouts)
        };
        let missed = track.effects.process_with_notes(
            track_scratch,
            out_channels,
            sample_rate,
            song.map(),
            &transport,
            effective_base,
            crate::effects::InputLateness {
                frames: input_late,
                frames_since_wrap: ctx.clock.frames_since_wrap,
            },
            sidechain_scratch,
            &mut sidechain_lookup,
            &mut crate::effects::ChainTaps {
                lookup: &mut note_lookup,
                dropped: &dropouts.midi_events_dropped,
                bad_audio: &dropouts.plugin_bad_audio,
                epoch: reset_generation.wrapping_add(panic_generation),
                seeked,
                rendering,
            },
        );
        DropoutCounters::add(&dropouts.lost_effect_lock, missed);
    }

    // A track render's wet tap: after the chain, before compensation and
    // the fader, as late as the chain's input plus the chain itself.
    if rendering {
        shared.render.record_tap(
            track.id(),
            render::TapPoint::Wet,
            track_scratch,
            if wet_frozen {
                0
            } else {
                input_late.saturating_add(track.effects.total_latency_samples())
            },
        );
    }

    // Publish the post-effects, pre-fader signal for sidechain
    // consumers.
    track
        .sidechain_tap
        .write(ctx.block_serial, dropouts, |tap| {
            if tap.len() != track_scratch.len() {
                tap.resize(track_scratch.len(), 0.0);
            }
            tap.copy_from_slice(track_scratch);
        });

    // Fader/pan, applied once to the whole strip, ramped (see
    // `ramp_gain`).
    // A Reference track's output stage is unity: its tap, output and meters carry one level.
    if !track.outside_mix() {
        let out_gain = track.volume_control.delivered_value(ctx.block_serial) / 100.0;
        if out_channels >= 2 {
            let (pan_l, pan_r) =
                pan_law(track.pan_control.delivered_value(ctx.block_serial) / 100.0);
            let gain_l = out_gain * pan_l;
            let gain_r = out_gain * pan_r;
            let ended_l = ramp_gain(
                track_scratch,
                0,
                out_channels,
                load_f32(&track.last_gain_l_bits),
                gain_l,
            );
            let ended_r = ramp_gain(
                track_scratch,
                1,
                out_channels,
                load_f32(&track.last_gain_r_bits),
                gain_r,
            );
            store_f32(&track.last_gain_l_bits, ended_l);
            store_f32(&track.last_gain_r_bits, ended_r);
        } else {
            let ended = ramp_gain(
                track_scratch,
                0,
                1,
                load_f32(&track.last_gain_l_bits),
                out_gain,
            );
            store_f32(&track.last_gain_l_bits, ended);
        }
    }

    // Plugin-delay compensation: delay this track's final output by
    // `ctx.compensation[i]` so it lines up with the slowest path.
    // `read_int(1)` is the sample just written, so `n + 1` delays by
    // exactly `n`; a longer delay clamps to the line's capacity.
    // A mono output has only the left line.
    if let (Ok(mut delay_l), Ok(mut delay_r)) = (
        track.compensation_delay_l.try_lock_ignore_poison(),
        track.compensation_delay_r.try_lock_ignore_poison(),
    ) {
        let comp = (ctx.compensation[i] as usize).saturating_add(1);
        for frame in 0..(track_scratch.len() / out_channels) {
            let base = frame * out_channels;
            delay_l.write(track_scratch[base]);
            track_scratch[base] = delay_l.read_int(comp);
            if out_channels >= 2 {
                delay_r.write(track_scratch[base + 1]);
                track_scratch[base + 1] = delay_r.read_int(comp);
            }
        }
    }

    // This track's final block, for the tracks it feeds and for Master.
    track.output.write(ctx.block_serial, dropouts, |out| {
        if out.len() != track_scratch.len() {
            out.resize(track_scratch.len(), 0.0);
        }
        out.copy_from_slice(track_scratch);
    });

    // The mixer's VU meter readings, post-fader, split by channel
    // (see `level_l_dbfs_bits`'s own doc comment). A mono output
    // device has no real right channel to read, so both meters
    // just read the same combined peak.
    if out_channels >= 2 {
        store_f32(
            &track.level_l_dbfs_bits,
            crate::metering::dbfs_peak_channel(track_scratch, 0, out_channels),
        );
        store_f32(
            &track.level_r_dbfs_bits,
            crate::metering::dbfs_peak_channel(track_scratch, 1, out_channels),
        );
    } else {
        let combined = crate::metering::dbfs_peak(track_scratch);
        store_f32(&track.level_l_dbfs_bits, combined);
        store_f32(&track.level_r_dbfs_bits, combined);
    }
    wake_if_lit(&[
        load_f32(&track.level_l_dbfs_bits),
        load_f32(&track.level_r_dbfs_bits),
    ]);
    // A Reference's loudness for Master's chart. Not in a render: the meter outlives streams
    // (Master's is rebuilt with each), so an export's audio would be what a curve shows after.
    if !rendering {
        track.push_level_meter(track_scratch, out_channels);
    }
}

/// The master stage: inserts, pan, the chart's meter point, the preview and the metronome, the oversampled
/// hard clip, and the knob VU readings.
pub(super) fn render_master(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    scratch: &mut CallbackScratch,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let EngineShared {
        master_effects,
        dropouts,
        master_pan,
        oversampling_factor,
        master_level_dbfs,
        master_peak_hold,
        master_peak_span,
        master_level_l_dbfs,
        master_level_r_dbfs,
        master_level_lufs,
        master_level_dba,
        ..
    } = shared;
    let CallbackScratch {
        graph,
        routing: routing_scratch,
        metronome,
        ab,
        master_meter,
        oversamplers,
        ..
    } = scratch;
    let sidechain_scratch = &mut graph.caller().sidechain;
    let oversamplers: &mut [crate::oversampling::ChannelOversampler] = oversamplers;
    let BlockClock {
        frame_count,
        effective_base,
        transport,
        panic_generation,
        frames_since_play,
        ..
    } = *clock;
    master_effects.apply_panic(panic_generation);
    // Master inserts, on the summed mix; a slot's sidechain source is any
    // track, whose tap this block is already current.
    // The Master's input is as late as the latest path into it. A source
    // later than that is not waited for (nothing downstream needs the
    // alignment more than the mix does); the chain counts it.
    let effective_latency = &routing_scratch.effective_latency;
    let to_master = &routing_scratch.direct_to_master;
    let block_len = output.len();
    let mut note_lookup = |source_id: u64, scratch: &mut Vec<crate::note_log::TapEvent>| {
        let src = tracks.iter().position(|t| t.id() == source_id)?;
        if !to_master.get(src).copied().unwrap_or(false) {
            return None;
        }
        copy_note_log(
            &tracks[src],
            routing_scratch.block_serial,
            scratch,
            dropouts,
        )
    };
    let missed = master_effects.process_with_notes(
        output,
        out_channels,
        sample_rate,
        clock.song.map(),
        &transport,
        effective_base,
        crate::effects::InputLateness {
            frames: shared.master_path_latency.load(Ordering::Relaxed),
            frames_since_wrap: clock.frames_since_wrap,
        },
        sidechain_scratch,
        &mut |source_id, scratch| {
            copy_sidechain_tap(
                tracks,
                effective_latency,
                source_id,
                routing_scratch.block_serial,
                block_len,
                scratch,
                dropouts,
            )
        },
        &mut crate::effects::ChainTaps {
            lookup: &mut note_lookup,
            dropped: &dropouts.midi_events_dropped,
            bad_audio: &dropouts.plugin_bad_audio,
            epoch: clock.reset_generation.wrapping_add(clock.panic_generation),
            seeked: clock.seeked,
            rendering: clock.rendering,
        },
    );
    DropoutCounters::add(&dropouts.lost_effect_lock, missed);

    // Master pan, ramped (see `ramp_gain`).
    if out_channels >= 2 {
        let master_pan = (master_pan.get() / 100.0).clamp(0.0, 1.0);
        let (mpan_l, mpan_r) = master_balance(master_pan);
        routing_scratch.last_master_pan_l = ramp_gain(
            output,
            0,
            out_channels,
            routing_scratch.last_master_pan_l,
            mpan_l,
        );
        routing_scratch.last_master_pan_r = ramp_gain(
            output,
            1,
            out_channels,
            routing_scratch.last_master_pan_r,
            mpan_r,
        );
    }

    // The chart's meter point: the mix after the chain and the pan, before the click and the
    // clip, so overs show and the click does not count. Pre-clip peak feeds the chart's dB mode.
    let metered = &output[..frame_count * out_channels];
    master_level_dbfs.set(decibel::gain_to_db(
        master_meter.push(metered, out_channels),
    ));
    master_level_lufs.set(master_meter.short_term_lufs());
    master_level_dba.set(master_meter.dba());
    if clock.rendering {
        shared.render.record_pre_clip(metered);
    }

    // The A/B switch: what the song's Master block is replaced by, live. After the meter point,
    // so the chart, LUFS, pre-clip dB and an export never see it; before the click and the
    // preview, which stay audible over a reference.
    if clock.rendering {
        ab.rest();
    } else {
        ab.mix(
            shared.ab_source.load(Ordering::Relaxed),
            tracks,
            routing_scratch.block_serial,
            || master_effects.total_latency_samples() as usize,
            dropouts,
            &mut output[..frame_count * out_channels],
            out_channels,
            sample_rate,
        );
    }

    // The Browser's preview and the metronome: after the meter point, before the clip, past the
    // Master chain, pan and its delay. Not in an export.
    if !clock.rendering {
        shared.preview.process_into(output, out_channels);
        render_metronome(shared, metronome, output, out_channels, sample_rate, clock);
    }

    // Hard clip: the final safety net. Oversampled so the clip's harmonics
    // don't fold back as aliasing (see `oversampling`).
    let oversampling_factor = oversampling_factor.load(Ordering::Relaxed);
    for (ch, sampler) in oversamplers.iter_mut().enumerate().take(out_channels) {
        sampler.process_clip_interleaved(output, ch, out_channels, oversampling_factor);
    }

    // Master VU reading, post-clip: split by channel (feeds the Mixer's Pan/Gain VU discs --
    // see `EngineShared::master_level_l_dbfs`'s doc comment). One pass also gives the smoke
    // run's hold of what left the Master.
    let peak = crate::metering::linear_peak(output);
    let [span_from, span_until] = master_peak_span;
    let span_until = span_until.load(Ordering::Relaxed);
    if span_until == 0
        || (span_from.load(Ordering::Relaxed)..span_until).contains(&frames_since_play)
    {
        master_peak_hold.fetch_max(peak);
    }
    if out_channels >= 2 {
        master_level_l_dbfs.set(crate::metering::dbfs_peak_channel(output, 0, out_channels));
        master_level_r_dbfs.set(crate::metering::dbfs_peak_channel(output, 1, out_channels));
    } else {
        let combined = crate::metering::dbfs_peak(output);
        master_level_l_dbfs.set(combined);
        master_level_r_dbfs.set(combined);
    }
    wake_if_lit(&[master_level_l_dbfs.get(), master_level_r_dbfs.get()]);
}

/// Wakes the GUI when a level reaches the meters' lit range: a stopped app draws no frame
/// until a meter has something to show. Two compares and, at most, an atomic swap.
fn wake_if_lit(levels_dbfs: &[f32]) {
    if levels_dbfs
        .iter()
        .any(|&db| db > crate::metering::VU_DARK_AT_DBFS)
    {
        crate::gui_wake::wake();
    }
}

/// A Recording track whose input is one rope into it (`audio_input::track_feed`): hands the
/// input what that rope delivered this block, scaled by its gain, or silence when its source
/// wrote nothing. Every block, so the take window keeps being cut even with the rope gone.
fn hand_rope_to_input(
    ctx: &GraphCtx,
    i: usize,
    out_frame: u64,
    out_channels: usize,
    samples: usize,
) {
    let Some(input) = ctx.tracks[i].input.current() else {
        return;
    };
    let Some(capture) = input.as_ref() else {
        return;
    };
    let Some(source_id) = capture.routed_source() else {
        return;
    };
    let latency = ctx.incoming_max_latency[i];
    let edge = ctx.in_edges[i]
        .iter()
        .find(|&&(src, _)| ctx.tracks[src].id() == source_id);
    fn block<'a>(
        (out_frame, frames, out_channels, latency): (u64, usize, usize, u32),
        edge: Option<(&'a [f32], f32)>,
    ) -> crate::audio_input::track_feed::RoutedBlock<'a> {
        crate::audio_input::track_feed::RoutedBlock {
            out_frame,
            frames,
            out_channels,
            edge,
            latency,
        }
    }
    let shape = (
        out_frame,
        samples / out_channels.max(1),
        out_channels,
        latency,
    );
    let Some(&(src, gain)) = edge else {
        capture.push_routed(block(shape, None));
        return;
    };
    let source = &ctx.tracks[src];
    if !is_forward_edge(ctx.pos, src, i) {
        capture.push_routed(block(shape, None));
        return;
    }
    let read = source
        .output
        .read(ctx.block_serial, &ctx.shared.dropouts, |out| {
            let routed = (out.len() == samples).then_some((out, gain));
            capture.push_routed(block(shape, routed));
        });
    if !matches!(read, Read::Fresh(())) {
        capture.push_routed(block(shape, None));
    }
}
