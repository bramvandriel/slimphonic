//! The per-callback scratch: what the stream callback and the track tasks keep across blocks.

use super::*;
use crate::thread_pool::MAX_DAG_TASKS;

/// Everything the stream callback keeps across blocks, sized once up
/// front (for `MAX_BLOCK_FRAMES` and `MAX_DAG_TASKS` tracks), so
/// not even the first busy block grows a buffer on the audio thread.
/// `EngineProcess` and the test harness both build it here.
pub(super) struct CallbackScratch {
    /// The per-slot track scratch; slot 0 is the callback thread's, which
    /// also serves the Master chain's sidechain lookup.
    pub(super) graph: parallel::GraphScratch,
    pub(super) routing: RoutingScratch,
    /// The Master chart's meter (its weighting filters have memory, so it lives across blocks).
    pub(super) master_meter: crate::metering::LevelMeter,
    /// One oversampled clipper per channel.
    pub(super) oversamplers: Vec<crate::oversampling::ChannelOversampler>,
    pub(super) metronome: Metronome,
    /// The A/B switch's crossfade and delay line.
    pub(super) ab: ab_stage::AbStage,
    /// "Send MIDI clock" state (see `midi_sync::clock_out`).
    pub(super) clock_out: crate::midi_sync::clock_out::ClockOutScratch,
    /// The output frame (`FrameClock`) of the next `mix_callback` block:
    /// set per backend block, advanced per rendered block.
    pub(super) next_out_frame: u64,
    /// The previous block ran with an audio take: its rise resets the pass stamps.
    pub(super) was_audio_take: bool,
    /// When this callback's first frame is heard, for the one Link tick the callback's first
    /// block makes once its clock is known, and the callback's whole period; `None` for a render
    /// and after the tick.
    pub(super) link_heard_ns: Option<(u64, u64)>,
    /// Where `mix_callback` records its per-phase timings: set while the cause
    /// log is on (or a benchmark sets it), `None` otherwise, so nothing is timed.
    pub(super) phases: Option<PhaseTimes>,
    /// The chunks of the callback in progress, for the cause log.
    pub(super) cost: cost_log::CostChunks,
}

/// Wall-clock ns of each phase of the last `mix_callback`, for the cause log
/// and the benchmark that models a parallel track graph.
#[derive(Default, Clone)]
pub(super) struct PhaseTimes {
    pub(super) begin_block: u64,
    pub(super) plan_routing: u64,
    pub(super) track_automation: u64,
    pub(super) clip_automation: u64,
    /// The track work: the graph run or the serial loop.
    pub(super) track_work: u64,
    /// Workers the graph used this chunk (0: serial), how many it invited,
    /// whether one was late, and each one's arrival after the wake.
    pub(super) graph_k: u8,
    pub(super) graph_invited: u8,
    pub(super) graph_late: bool,
    pub(super) graph_arrivals: [u32; cost_log::ARRIVALS],
    /// Test builds: indexed by track; pre-sized by the benchmark, so no
    /// allocation here.
    #[cfg(test)]
    pub(super) tracks: Vec<u64>,
    pub(super) render_master: u64,
}

impl PhaseTimes {
    /// Forgets the last chunk's graph run before this chunk's.
    pub(super) fn begin_chunk(&mut self) {
        self.graph_k = 0;
        self.graph_invited = 0;
        self.graph_late = false;
        self.graph_arrivals = [cost_log::NO_ARRIVAL; cost_log::ARRIVALS];
    }
}

/// Adds the time from its creation to its drop to one track's slot.
#[cfg(test)]
pub(super) struct TrackTimer<'a> {
    pub(super) times: Option<&'a mut PhaseTimes>,
    pub(super) index: usize,
    pub(super) start: std::time::Instant,
}

#[cfg(test)]
impl Drop for TrackTimer<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self
            .times
            .as_mut()
            .and_then(|times| times.tracks.get_mut(self.index))
        {
            *slot = self.start.elapsed().as_nanos() as u64;
        }
    }
}

impl CallbackScratch {
    pub(super) fn new(out_channels: usize, sample_rate: u32) -> Self {
        Self {
            graph: parallel::GraphScratch::new(),
            routing: RoutingScratch::new(),
            master_meter: crate::metering::LevelMeter::new(out_channels, sample_rate),
            oversamplers: (0..out_channels)
                .map(|_| {
                    crate::oversampling::ChannelOversampler::new(crate::effects::MAX_BLOCK_FRAMES)
                })
                .collect(),
            metronome: Metronome::new(),
            ab: ab_stage::AbStage::new(),
            clock_out: Default::default(),
            next_out_frame: 0,
            was_audio_take: false,
            link_heard_ns: None,
            phases: None,
            cost: cost_log::CostChunks::new(),
        }
    }

    /// The start of a timed phase, `None` unless timing is on.
    pub(super) fn phase_start(&self) -> Option<std::time::Instant> {
        self.phases.as_ref().map(|_| std::time::Instant::now())
    }

    /// Stores the time since `start` through `slot`.
    pub(super) fn phase_end(
        &mut self,
        start: Option<std::time::Instant>,
        slot: fn(&mut PhaseTimes) -> &mut u64,
    ) {
        if let (Some(start), Some(times)) = (start, self.phases.as_mut()) {
            *slot(times) = start.elapsed().as_nanos() as u64;
        }
    }
}

/// The most output channels a track task's scratch is sized for. More
/// grows it once, on the audio thread: rare enough to accept.
pub(super) const MAX_GRAPH_CHANNELS: usize = 8;

/// Everything one track's render writes besides the track's own buffers:
/// owned by whoever runs the task, so tasks never share a scratch.
pub(super) struct TaskScratch {
    /// The track's signal while it is rendered.
    pub(super) track: Vec<f32>,
    /// Reused sidechain-lookup scratch.
    pub(super) sidechain: Vec<f32>,
    /// Stereo-interleaved live input.
    pub(super) input: Vec<f32>,
    /// What the tracks feeding this one routed in, summed.
    pub(super) received: Vec<f32>,
    /// Deferred note emission (see `queue_onset`).
    pub(super) note_offs: Vec<super::schedule::QueuedOff>,
    pub(super) note_ons: Vec<Onset>,
    /// A copy of one source's note log, for a MIDI Output Bus forwarding it.
    pub(super) note_scratch: Vec<crate::note_log::TapEvent>,
    /// A track's MIDI effects stage (`midi_stage.rs`).
    pub(super) midi_stage: super::midi_stage::MidiStageScratch,
}

impl TaskScratch {
    pub(super) fn new() -> Self {
        let samples = crate::effects::MAX_BLOCK_FRAMES * MAX_GRAPH_CHANNELS;
        Self {
            track: Vec::with_capacity(samples),
            sidechain: Vec::with_capacity(samples),
            input: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2),
            received: Vec::with_capacity(samples),
            note_offs: Vec::with_capacity(NOTES_RESERVED),
            note_ons: Vec::with_capacity(NOTES_RESERVED),
            note_scratch: Vec::with_capacity(crate::note_log::NOTE_LOG_ROOM),
            midi_stage: super::midi_stage::MidiStageScratch::new(),
        }
    }
}

/// The routing scratch is sized for the parallel graph's whole limit (`MAX_DAG_TASKS` tracks), so
/// every song the graph can run allocates nothing in the callback; past it the graph falls back
/// to the serial mix and the scratch grows once, on the audio thread: rare enough to accept.
/// Routes (and sidechain edges) per track: one to every other track, so no fan-in or fan-out
/// grows an edge list.
pub(super) const ROUTING_EDGES_RESERVED: usize = MAX_DAG_TASKS;
/// Automated targets the pass is sized for up front. More grows it once, on the audio
/// thread: rare enough to accept.
pub(super) const AUTOMATION_TARGETS_RESERVED: usize = 256;
/// Note events per track per block the note scratch is sized for.
pub(super) const NOTES_RESERVED: usize = 256;

/// What this block's lanes make of one target: the accumulators the pass fills lane by
/// lane in published order (so parallel equals serial) and applies once. Never one
/// entry per mode or clip.
pub(super) struct AutomationWrite {
    pub(super) target: crate::parameters::ParameterId,
    /// The song beat the target's audio is at (`slot_input_latency`, worked out once).
    pub(super) beat: f32,
    /// The Absolute lanes' values summed, in % of the knob's travel.
    pub(super) absolute: f32,
    pub(super) has_absolute: bool,
    /// The Multiply lanes' factors multiplied.
    pub(super) product: f32,
    /// The Add lanes' offsets summed, in % of the knob's travel.
    pub(super) add: f32,
}

impl AutomationWrite {
    pub(super) fn new(target: crate::parameters::ParameterId, beat: f32) -> Self {
        Self {
            target,
            beat,
            absolute: 0.0,
            has_absolute: false,
            product: 1.0,
            add: 0.0,
        }
    }
}

/// Per-block scratch for `mix_callback`, owned by the callback closure
/// and reused: every `Vec` is sized by track count and cleared in place,
/// never reallocated per block — an allocator lock can stall the audio
/// thread however small the request. It never shrinks either: the
/// per-track `Vec<Vec<_>>`s keep their high-water length (dropping an
/// inner `Vec` would free on the audio thread), and `mix_callback` only
/// reads their first `n` entries.
pub(super) struct RoutingScratch {
    /// One entry per automated target for this block, in first-seen order.
    pub(super) automation_writes: Vec<AutomationWrite>,
    /// `out_edges[i]`/`out_gains[i]`: which tracks `i` itself routes
    /// into, and at what gain.
    pub(super) out_edges: Vec<Vec<usize>>,
    pub(super) out_gains: Vec<Vec<f32>>,
    pub(super) direct_to_master: Vec<bool>,
    pub(super) direct_to_master_gain: Vec<f32>,
    /// Latency-only edges: the Input Bus (index) an Output Bus returns to.
    pub(super) returns_to: Vec<Option<usize>>,
    /// The Group whose MIDI chain output each instrument plays (`GraphRoutes::note_group`).
    pub(super) note_group: Vec<Option<usize>>,
    /// Whether a track is a Group some instrument takes its notes from: its notes run in the
    /// pre-pass (`run_group_chains`), never in its own render.
    pub(super) feeds_members: Vec<bool>,
    /// Ordering-only edges from a sidechain source to its consumer; never
    /// merged into `out_edges` (those carry audio).
    pub(super) sidechain_order_edges: Vec<Vec<usize>>,
    /// `out_edges` plus `sidechain_order_edges`, for the topological sort.
    pub(super) combined_edges: Vec<Vec<usize>>,
    pub(super) in_degree: Vec<u32>,
    pub(super) queue: std::collections::VecDeque<usize>,
    pub(super) processed: Vec<bool>,
    pub(super) order: Vec<usize>,
    pub(super) own_latency: Vec<u32>,
    /// Working buffers for `compute_latency_compensation_into`.
    pub(super) incoming_max_latency: Vec<u32>,
    pub(super) effective_latency: Vec<u32>,
    pub(super) compensation: Vec<u32>,
    /// How long each track's input waits for the sidechain sources of its
    /// effects (`compute_latency_compensation_into`).
    pub(super) sidechain_wait: Vec<u32>,
    /// Frames since the loop last wrapped, as of the end of the previous
    /// block; `u64::MAX` after a seek or start and while stopped.
    pub(super) frames_since_wrap: u64,
    /// Frames played since the latest Play, as of the end of the previous block.
    pub(super) frames_since_play: u64,
    /// Beats played since the latest start, as of the end of the previous block: what the
    /// blocks advanced along the tempo map, so a loop wrap or a seek adds to it, never undoes it.
    pub(super) beats_played: f64,
    /// `in_edges[j]`: every `(source, gain)` routed into `j`, in `order` of
    /// the source (then edge order), so a pulled sum adds in the order the
    /// old push did.
    pub(super) in_edges: Vec<Vec<(usize, f32)>>,
    /// Where each track sits in `order`.
    pub(super) pos: Vec<usize>,
    /// Names this block's writes to the per-track buffers (`Stamped`: a
    /// stamp equal to it means "written this block"). Starts at 1; a stamp
    /// starts at 0. Advances after Master, which reads the tracks' buffers.
    pub(super) block_serial: u64,
    /// This block's master-volume curve, one value per frame, ramped
    /// from where the previous block ended (see `ramp_gain`) — applied
    /// inside the direct-to-master sum so a master fader move doesn't
    /// step once per block.
    pub(super) master_gain_curve: Vec<f32>,
    pub(super) last_master_gain: f32,
    pub(super) last_master_pan_l: f32,
    pub(super) last_master_pan_r: f32,
    /// When the previous block started (`live_events::now_ns`), for
    /// placing live events; 0 before the first block.
    pub(super) prev_block_start_ns: u64,
    /// This callback's first output frame and the time it is heard, `None` while a render or a
    /// freewheel makes the times synthetic: what an anchored seek is measured against.
    pub(super) heard: Option<(u64, i64)>,
    /// The previous block wrapped the loop partway through, so this one is
    /// the first to evaluate clip-bound automation after the wrap.
    pub(super) wrapped_mid_block: bool,
    /// The `reset_generation` and `playing` the previous block saw: a
    /// change to either (a Stop reset, a fresh Play) ends every
    /// automation override, as a loop wrap does.
    pub(super) last_reset_generation: u64,
    pub(super) was_playing: bool,
    /// The previous block's map: its start tempo (NaN before the first), whether it was flat
    /// and which publish it was, so an install can remap the playhead and the note-off
    /// deadlines (see `begin_block`).
    pub(super) last_start_bpm: f64,
    pub(super) last_map_flat: bool,
    pub(super) last_map_generation: u64,
    /// The beat the playhead was at when the previous block ended (NaN before the first): what
    /// an install into or out of a ramp map keeps.
    pub(super) playhead_beat: f64,
    /// "This pass ends at the loop range's end", else at the song end
    /// (`schedule::wrap_plan`). Set by every wrap; re-decided from the
    /// playhead only on a seek, a fresh Play, a range change and when
    /// recording stops.
    pub(super) wrap_to_range: bool,
    /// The loop range the previous block saw (its packed bits, `None` when
    /// unusable or before the first block), to spot a change.
    pub(super) last_loop_range: Option<Option<u64>>,
    /// The previous block ran without wrapping (`no_wrap`).
    pub(super) was_no_wrap: bool,
    /// A take (audio or MIDI) began while a loop range was set and the pass was
    /// heading for its end: the recording may keep wrapping there. Cleared when
    /// no take runs.
    pub(super) started_in_range: bool,
    /// The previous block ran with a take of either kind.
    pub(super) was_recording: bool,
}

impl RoutingScratch {
    pub(super) fn new() -> Self {
        let tracks = MAX_DAG_TASKS;
        let per_track = |edges: usize| -> Vec<Vec<usize>> {
            (0..tracks).map(|_| Vec::with_capacity(edges)).collect()
        };
        Self {
            automation_writes: Vec::with_capacity(AUTOMATION_TARGETS_RESERVED),
            out_edges: per_track(ROUTING_EDGES_RESERVED),
            out_gains: (0..tracks)
                .map(|_| Vec::with_capacity(ROUTING_EDGES_RESERVED))
                .collect(),
            direct_to_master: Vec::with_capacity(tracks),
            direct_to_master_gain: Vec::with_capacity(tracks),
            returns_to: Vec::with_capacity(tracks),
            note_group: Vec::with_capacity(tracks),
            feeds_members: Vec::with_capacity(tracks),
            sidechain_order_edges: per_track(ROUTING_EDGES_RESERVED),
            combined_edges: per_track(ROUTING_EDGES_RESERVED * 2),
            in_degree: Vec::with_capacity(tracks),
            queue: std::collections::VecDeque::with_capacity(tracks),
            processed: Vec::with_capacity(tracks),
            order: Vec::with_capacity(tracks),
            own_latency: Vec::with_capacity(tracks),
            incoming_max_latency: Vec::with_capacity(tracks),
            effective_latency: Vec::with_capacity(tracks),
            compensation: Vec::with_capacity(tracks),
            sidechain_wait: Vec::with_capacity(tracks),
            frames_since_wrap: u64::MAX,
            frames_since_play: 0,
            beats_played: 0.0,
            in_edges: (0..tracks)
                .map(|_| Vec::with_capacity(ROUTING_EDGES_RESERVED))
                .collect(),
            pos: Vec::with_capacity(tracks),
            block_serial: 1,
            master_gain_curve: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES),
            last_master_gain: f32::NAN,
            last_master_pan_l: f32::NAN,
            last_master_pan_r: f32::NAN,
            prev_block_start_ns: 0,
            heard: None,
            wrapped_mid_block: false,
            last_reset_generation: 0,
            was_playing: false,
            last_start_bpm: f64::NAN,
            last_map_flat: true,
            last_map_generation: 0,
            playhead_beat: f64::NAN,
            wrap_to_range: true,
            last_loop_range: None,
            was_no_wrap: false,
            started_in_range: false,
            was_recording: false,
        }
    }

    /// Seeds the transport state the previous block would have seen, so
    /// the first block of a new stream doesn't read the current `playing`/
    /// `reset_generation` as a fresh Play or a Stop reset.
    pub(super) fn continue_transport(&mut self, playing: bool, reset_generation: u64) {
        self.was_playing = playing;
        self.last_reset_generation = reset_generation;
    }

    /// Sizes every field to `n` tracks (a no-op while the count is
    /// stable). Fields that are accumulated into (`in_degree`,
    /// `processed`, the latency buffers) are zero-filled every call; the
    /// rest are fully overwritten by index each block.
    pub(super) fn ensure_len(&mut self, n: usize) {
        resize_vov(&mut self.out_edges, n);
        resize_vov(&mut self.out_gains, n);
        resize_vov(&mut self.sidechain_order_edges, n);
        resize_vov(&mut self.combined_edges, n);
        resize_vov(&mut self.in_edges, n);
        self.pos.resize(n, 0);
        self.direct_to_master.resize(n, false);
        self.direct_to_master_gain.resize(n, 0.0);
        self.returns_to.resize(n, None);
        self.note_group.resize(n, None);
        self.feeds_members.resize(n, false);
        self.feeds_members.fill(false);
        self.own_latency.resize(n, 0);
        self.in_degree.resize(n, 0);
        self.in_degree.fill(0);
        self.processed.resize(n, false);
        self.processed.fill(false);
        self.incoming_max_latency.resize(n, 0);
        self.incoming_max_latency.fill(0);
        self.effective_latency.resize(n, 0);
        self.effective_latency.fill(0);
        self.compensation.resize(n, 0);
        self.sidechain_wait.resize(n, 0);
        self.sidechain_wait.fill(0);
        self.order.clear();
        self.queue.clear();
        self.automation_writes.clear();
    }
}
