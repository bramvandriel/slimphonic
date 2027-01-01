//! The bundled Sampler, a CLAP instrument in Rust built on
//! `crates/resampling`/`sample_asset`. No native GUI: every parameter is
//! reachable through `clap.params`, a sample is loaded through
//! `clap.state`, and a short default sine tone plays until one is. Raw
//! ABI structs come from `crates/clap_abi`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap sampler
//!
//! Real-time safety: every parameter is a plain atomic read fresh each
//! block. A new sample is decoded on the main thread (`state_load`) and
//! handed to `process` through an `rt_handoff::Mailbox`; the replaced one
//! comes back to `on_main_thread` to be freed, so `process` never
//! allocates or frees for it (see `Shared`). Whole-sample work
//! (the edit toggles' rescan, the cubic path's band-limited copies) runs
//! on a per-instance `sampler-derive` worker thread and reaches `process`
//! through a second `Mailbox` (see `DeriveShared`).
//! `clap.note-ports`/`clap.voice-info` are implemented honestly even
//! though Slimphonic's host only partly exercises them: voice-info reports
//! the Polyphony setting against the pool's fixed capacity, and a change
//! reaches the host's `changed` on the main thread (see
//! `Shared::report_voice_info`).
//!
//! This file holds the shared state (`Shared`, `AudioState`), the `clap_plugin` vtable with
//! `process`, and the extension lookup; the concepts live in the sibling modules, listed in
//! `CLAUDE.md` beside `Cargo.toml`.

mod derive;
mod derive_link;
mod note_names;
mod notes;
mod params;
mod playhead;
mod regions;
mod render;
mod sample_source;
mod sample_swap;
mod slices;
mod state;

use derive::{DeriveRequest, DeriveShared, Derived};
use note_names::NOTE_NAME_EXT;
use notes::{collect_finished, send_note_end, Pending, MODE_FADE_SECS};
use params::*;
use playhead::SAMPLER_PLAYHEAD_EXT;
use render::render_segment;
use resampling::{SincBank, VoicePool};
use rt_handoff::Mailbox;
use sample_asset::SampleAsset;
use sample_source::{build_default_tone_asset, DEFAULT_TONE_SAMPLE_RATE};
use sample_swap::{new_voice_pool, SamplerSwap};
use slices::{PlayedSlices, ResolvedFor, SliceMain, SAMPLER_SLICES_EXT};
use state::STATE_EXT;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, event_walk, ext, ext_lookup, port_channels, returns_true, stereo_slices_mut,
    transport_tempo, AudioPort, Instance, LatencyCell, MainThreadReport, NoteEvent, NoteNameHost,
    NotePort, ParamSpec, PluginAudioPorts, PluginInfo, PluginLatency, PluginNotePorts,
    PluginParams, PluginRender, RenderMode, Step, VoiceInfoHost,
};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// What both threads touch: atomics, a `Mutex` only the main thread
/// locks, and the handoff mailbox.
struct Shared {
    params: Params,
    /// The rate `activate` last got (`f64` bits), for main-thread callers.
    sample_rate_bits: AtomicU64,
    /// The path last loaded, persisted by `clap.state`; `None` while
    /// playing the default tone or raw PCM. Main thread only.
    sample_path: Mutex<Option<String>>,
    /// The path whose decoded sample is playing; `None` for raw PCM, the default tone or a
    /// path that failed to load. Main thread only.
    playing_path: Mutex<Option<String>>,
    /// The slice table and what goes with it. Main thread only.
    slices: Mutex<SliceMain>,
    /// Resolved tables to `process`, tagged with their asset generation.
    slice_install: Mailbox<PlayedSlices>,
    /// What the installed table was last resolved for.
    resolved_for: ResolvedFor,
    /// A callback is requested to resolve again, so `process` asks once.
    slices_report: MainThreadReport,
    /// Resolves made, so a test can count them.
    #[cfg(test)]
    resolves: AtomicU64,
    swap: Mailbox<SamplerSwap>,
    /// Main thread only: the last generation handed out.
    next_generation: AtomicU64,
    /// The host, for `request_callback` and its `clap.voice-info`.
    host: AtomicPtr<ClapHost>,
    /// The latency `clap.latency` reports: Keys keep tempo's while it is on (never in Slicer
    /// mode), else 0.
    latency: LatencyCell,
    /// What Keys keep tempo costs at the rate `activate` last got.
    keep_tempo_latency: AtomicU32,
    /// `activate` has run: a latency change asks the host to restart only from then on.
    activated: AtomicBool,
    /// The host's `clap.voice-info` and the Polyphony count it last heard.
    voice_info: VoiceInfoHost,
    /// The host's `clap.note-name` and the named keys it was last told about
    /// (`note_names::names_signature`).
    note_names: NoteNameHost,
    derive: Arc<DeriveShared>,
    /// The Sinc kernels every voice pool reads, built once with the instance (main thread).
    sinc_bank: Arc<SincBank>,
    /// The worker, for `process` to unpark; set once in `init`.
    worker_thread: OnceLock<std::thread::Thread>,
    /// Main thread only: joined when `Shared` drops (in `destroy`).
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// Export's `clap.render` switch: an offline render waits for the builds it asks for
    /// (`install_derived`).
    render: RenderMode,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }

    /// Read at every block, nothing is built from it at `activate`.
    fn render_mode_needs_restart(&self) -> bool {
        false
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.value(id)
    }

    fn set_value(&self, id: u32, value: f64) {
        self.params.set_value(id, value)
    }

    /// `flush` may run on the audio thread, so a Polyphony change is
    /// reported from `on_main_thread`.
    fn after_flush_or_load(&self) {
        self.request_voice_info_report();
        self.sync_latency();
        self.request_resolve_if_stale();
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        params::value_to_text(id, value)
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let value = Self::spec(id)?.value_of(text)?;
        Some(if params::is_shown_as_percent(id) {
            value / 100.0
        } else {
            value
        })
    }
}

/// The worker is stopped and joined before the rest of the instance is
/// freed.
impl Drop for Shared {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl Shared {
    fn sample_rate(&self) -> f64 {
        f64::from_bits(self.sample_rate_bits.load(Ordering::Relaxed))
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// The raw asset as loaded (edit toggles of the time applied). See
    /// `DeriveShared` for this `Arc`'s ownership chain.
    asset: Arc<SampleAsset>,
    voice_pool: VoicePool,
    /// The `PARAM_POLYPHONY` limit the pool is set to, checked once per
    /// block.
    voice_pool_capacity: usize,
    /// Changes whenever `asset` is replaced; a derived build is only
    /// installed for the generation it was built from.
    asset_generation: u64,
    /// The latest build installed for this generation: the edit-applied
    /// asset and, for the cubic path, the band-limited copies. Until the
    /// first one arrives `process` renders `asset` directly (and the
    /// cubic path unfiltered); after that, a newer build replaces it
    /// only when it arrives, so a toggle or a higher note keeps the old
    /// state for the few milliseconds a build takes.
    derived: Option<Box<Derived>>,
    /// The request last left for the worker and not yet satisfied; a build
    /// is installed only if it matches.
    requested: Option<DeriveRequest>,
    /// Whether `requested` was asked for while the render mode was already offline: only such
    /// a build is waited for (a build asked for live may still be in flight when a render
    /// starts, and a live block never waits).
    requested_offline: bool,
    /// The request an offline wait timed out on: not waited for again, so a worker that never
    /// answers it costs one `offline_wait`, not one per block.
    gave_up: Option<DeriveRequest>,
    /// How long an offline block waits for one build (a field so a test can shorten it).
    offline_wait: std::time::Duration,
    /// Sleeps of the offline wait, so a test can tell a block that waited from one that did not.
    #[cfg(test)]
    wait_sleeps: u64,
    /// The last positive song tempo the host's transport gave; `None`
    /// before any, when nothing stretches.
    song_tempo: Option<f64>,
    /// The resolved slice table for `asset_generation`, read by a slice note-on.
    slices: Box<PlayedSlices>,
    /// A table resolved for a sample whose swap `process` has not taken yet; installed right
    /// after that swap.
    slices_waiting: Option<Box<PlayedSlices>>,
    /// The Mode the voices were started in: a change fades them all.
    slicer_mode: bool,
    /// Builds this instance installed, so a test can count them.
    #[cfg(test)]
    installed_builds: u64,
    finished_notes: Vec<(u32, u8, i64)>,
    /// Voices that finished in one segment, before they get a time.
    finished_voices: Vec<(u8, i64)>,
}

/// Starting capacity of `AudioState`'s scratch `Vec`, so it doesn't grow on a first busy block.
const FINISHED_CAPACITY: usize = MAX_POLYPHONY as usize * 2;

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

impl PluginNotePorts for Shared {
    const INPUTS: &'static [NotePort] = &[NotePort::clap_and_midi(0, "Notes In")];
    const OUTPUTS: &'static [NotePort] = &[];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();
static NOTE_PORTS_EXT: ClapPluginNotePorts = Plugin::note_ports_ext();

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = DEFAULT_TONE_SAMPLE_RATE as f64;
    let asset = Arc::new(build_default_tone_asset());
    let sinc_bank = Arc::new(SincBank::new(8));
    let shared = Shared {
        params: Params::new(),
        sample_rate_bits: AtomicU64::new(sample_rate.to_bits()),
        sample_path: Mutex::new(None),
        playing_path: Mutex::new(None),
        slices: Mutex::new(SliceMain::default()),
        slice_install: Mailbox::new(),
        resolved_for: ResolvedFor::new(),
        slices_report: MainThreadReport::new(0),
        #[cfg(test)]
        resolves: AtomicU64::new(0),
        swap: Mailbox::new(),
        next_generation: AtomicU64::new(0),
        host: AtomicPtr::new(host as *mut ClapHost),
        latency: LatencyCell::new(0),
        keep_tempo_latency: AtomicU32::new(0),
        activated: AtomicBool::new(false),
        voice_info: VoiceInfoHost::new(DEFAULT_POLYPHONY as u32),
        note_names: NoteNameHost::new(0),
        sinc_bank: sinc_bank.clone(),
        derive: Arc::new(DeriveShared {
            request: Mutex::new(None),
            source: Mutex::new(Some((0, asset.clone()))),
            results: Mailbox::new(),
            shutdown: AtomicBool::new(false),
            onsets: Mutex::new(Default::default()),
            #[cfg(test)]
            detector_runs: AtomicU64::new(0),
            #[cfg(test)]
            worker_builds: AtomicU64::new(0),
            #[cfg(test)]
            panic_builds: AtomicU64::new(0),
            failed: Mutex::new(None),
            failure_reported: AtomicBool::new(false),
            #[cfg(test)]
            failure_reports: AtomicU64::new(0),
        }),
        worker_thread: OnceLock::new(),
        worker: Mutex::new(None),
        render: RenderMode::default(),
    };
    let slices = shared.resolve_slices(0, &asset);
    Instance::new(
        host,
        shared,
        AudioState {
            sample_rate,
            asset,
            voice_pool: new_voice_pool(sample_rate, DEFAULT_POLYPHONY as usize, &sinc_bank, false),
            voice_pool_capacity: DEFAULT_POLYPHONY as usize,
            asset_generation: 0,
            derived: None,
            requested: None,
            requested_offline: false,
            gave_up: None,
            offline_wait: derive_link::OFFLINE_BUILD_WAIT,
            #[cfg(test)]
            wait_sleeps: 0,
            song_tempo: None,
            slices,
            slices_waiting: None,
            slicer_mode: false,
            #[cfg(test)]
            installed_builds: 0,
            finished_notes: Vec::with_capacity(FINISHED_CAPACITY),
            finished_voices: Vec::with_capacity(FINISHED_CAPACITY),
        },
    )
}

impl Shared {
    /// The latency the params ask for: every voice sounds that far behind its key while Keys
    /// keep tempo is on (never in Slicer mode), so the host can compensate; none otherwise.
    fn wanted_latency(&self) -> u32 {
        if self.params.keep_tempo_active() {
            self.keep_tempo_latency.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    /// Any thread: publishes a changed latency and asks the host to restart so it reads it
    /// (and `activate` builds the stretchers).
    fn sync_latency(&self) {
        let wanted = self.wanted_latency();
        if self.activated.load(Ordering::Relaxed) {
            // SAFETY: the host outlives the plugin.
            unsafe {
                self.latency
                    .publish(self.host.load(Ordering::Relaxed), wanted)
            };
        } else {
            self.latency.set(wanted);
        }
    }
}

// clap_plugin vtable

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        // SAFETY: the host outlives the plugin; main thread, from `init`.
        unsafe { shared.voice_info.init(shared.host.load(Ordering::Relaxed)) };
        // SAFETY: as above.
        unsafe { shared.note_names.init(shared.host.load(Ordering::Relaxed)) };
        shared.start_worker()
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = Plugin::shared_of(plugin);
        let audio = Plugin::audio_of(plugin);
        audio.sample_rate = sample_rate.max(1.0);
        inst.sample_rate_bits
            .store(audio.sample_rate.to_bits(), Ordering::Relaxed);
        // A sample loaded before activation; main thread, so collected at once. Its pool was
        // built for the params of the time, so this one replaces it.
        inst.install_pending_swap(audio);
        inst.swap.collect_retired();
        audio.voice_pool_capacity = inst.params.polyphony_limit();
        audio.voice_pool = new_voice_pool(
            audio.sample_rate,
            audio.voice_pool_capacity,
            &inst.sinc_bank,
            inst.params.keep_tempo_active(),
        );
        inst.keep_tempo_latency
            .store(audio.voice_pool.keep_tempo_lead() as u32, Ordering::Relaxed);
        inst.latency.set(inst.wanted_latency());
        inst.activated.store(true, Ordering::Relaxed);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let audio = Plugin::audio_of(plugin);
        // A cut, not a fade: Stop silences at once (B23's exception, with a sample swap).
        audio.voice_pool.reset();
        Plugin::shared_of(plugin).drop_stale_build(audio);
        // A build still in flight is forgotten (the next block end asks again), so an offline
        // render never waits for one asked for before it began.
        audio.requested = None;
        audio.gave_up = None;
    })
}

/// A Mode change fades every sounding voice, in both directions; no slice clicks (B23). Asked
/// before a render or a note, so a Mode change lands ahead of what follows it on its frame.
fn follow_slicer_mode(inst: &mut AudioState, params: &Params) {
    let slicer = params.slicer_mode();
    if slicer != inst.slicer_mode {
        inst.slicer_mode = slicer;
        let frames = inst.fade_frames(MODE_FADE_SECS);
        inst.voice_pool.fade_out_all(frames);
    }
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let params = &shared.params;
        let proc = &*process;
        let frame_count = proc.frames_count as usize;
        // A missing or non-positive tempo keeps the last good one.
        if let Some(tempo) = transport_tempo(process) {
            inst.song_tempo = Some(tempo);
        }

        // A sample `state_load` decoded on the main thread: installed by
        // swapping, and the replaced one handed back to be freed there.
        // `on_main_thread` frees what these retire.
        if shared.install_pending_swap(inst) | shared.install_slices(inst) {
            Plugin::request_callback(plugin);
        }
        shared.install_derived(inst);

        // Polyphony: a limit on a pool built for `MAX_POLYPHONY`, so a change
        // never reallocates.
        let capacity = params.polyphony_limit();
        if capacity != inst.voice_pool_capacity {
            inst.voice_pool.set_active_limit(capacity);
            inst.voice_pool_capacity = capacity;
        }
        shared.request_voice_info_report();

        let outputs = port_channels(proc.audio_outputs, proc.audio_outputs_count, 0, 2)
            .filter(|_| frame_count > 0);
        let Some(outputs) = outputs else {
            return CLAP_PROCESS_CONTINUE;
        };
        let (out_l, out_r) = stereo_slices_mut(outputs, frame_count);
        out_l.fill(0.0);
        out_r.fill(0.0);

        // `(finish offset, note, note_id)` so `NOTE_END` carries the real finish time.
        //
        // `finished_notes` is moved out of `inst` (`mem::take`) rather than borrowed in
        // place: `render_segment` takes `&mut inst` as a whole, which the borrow checker
        // can't reconcile with a live borrow of one of its fields across that call. It is
        // moved back at the end, drained, with its capacity intact.
        let mut finished_notes = std::mem::take(&mut inst.finished_notes);
        // Read when a render needs them, again after a parameter changed.
        let mut render_settings = None;
        // Events land on their own frame, the block rendered in between, so a note starts or
        // stops at its exact sample and a parameter holds from its frame.
        let mut at = 0u32;
        for step in event_walk(proc.in_events, frame_count) {
            match step {
                Step::Render(range) => {
                    follow_slicer_mode(inst, params);
                    let (interp_quality, loop_settings) =
                        *render_settings.get_or_insert_with(|| {
                            (
                                interp_quality_from_param(params.interp_quality.get()),
                                inst.loop_settings(params),
                            )
                        });
                    render_segment(
                        inst,
                        interp_quality,
                        loop_settings,
                        out_l,
                        out_r,
                        range.start,
                        range.end,
                    );
                    at = range.end as u32;
                    collect_finished(&mut inst.finished_voices, &mut finished_notes, at);
                    let gain = decibel::db_to_gain(params.output_gain_db.get());
                    if gain != 1.0 {
                        for i in range {
                            out_l[i] *= gain;
                            out_r[i] *= gain;
                        }
                    }
                }
                Step::Param(id, value) => {
                    let was_through = params.play_through.get() >= 0.5;
                    shared.apply_value(id, value);
                    if was_through && params.play_through.get() < 0.5 {
                        inst.end_play_through(params);
                    }
                    render_settings = None;
                }
                Step::Note(event) => {
                    let pending = match event {
                        NoteEvent::On {
                            key,
                            note_id,
                            velocity,
                            ..
                        } => Pending::NoteOn {
                            key,
                            note_id: note_id.map_or(-1, i64::from),
                            velocity: velocity as f32,
                        },
                        NoteEvent::Off { note, .. } => Pending::NoteOff(note),
                        NoteEvent::Choke(note) => Pending::Choke(note),
                        NoteEvent::Expression { note, kind, value } => match kind.known() {
                            Some(kind) => Pending::Expression { note, kind, value },
                            None => continue,
                        },
                        NoteEvent::Midi(_) => continue,
                    };
                    follow_slicer_mode(inst, params);
                    // Offline, the build the knobs call for is here before a note is struck on
                    // it (its length, and the tune it carries), and the filtered copy the
                    // note needs before its first frame renders, not a block later.
                    let quality = interp_quality_from_param(params.interp_quality.get());
                    if shared.offline_derive_at_event(inst, quality) {
                        render_settings = None;
                    }
                    inst.apply(params, pending);
                    collect_finished(&mut inst.finished_voices, &mut finished_notes, at);
                    if shared.offline_derive_at_event(inst, quality) {
                        render_settings = None;
                    }
                }
            }
        }
        shared.request_resolve_if_stale();
        shared.sync_latency();
        let interp_quality = interp_quality_from_param(params.interp_quality.get());

        for (time, note, note_id) in finished_notes.drain(..) {
            send_note_end(
                proc.out_events,
                time.min(frame_count.saturating_sub(1) as u32),
                note,
                note_id,
            );
        }

        // Drained by now; moved back so next block's growth (if any) builds on today's
        // capacity instead of starting from zero.
        inst.finished_notes = finished_notes;
        shared.request_derive(inst, interp_quality);

        // No voice left: exact silence until the next note, so the host may
        // stop calling until then.
        if inst.voice_pool.active_voice_count() == 0 {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

// clap.voice-info

impl Shared {
    /// What `clap.voice-info.get` answers: the Polyphony setting out of a pool built for
    /// `MAX_POLYPHONY`. Voices are matched by key, not note id, so overlapping notes on one key
    /// aren't supported.
    pub(crate) fn voice_info(&self) -> ClapVoiceInfo {
        ClapVoiceInfo {
            voice_count: self.params.polyphony_limit() as u32,
            voice_capacity: MAX_POLYPHONY as u32,
            flags: 0,
        }
    }

    /// Any thread: asks for `on_main_thread` (once) when Polyphony no longer matches what the
    /// host was told.
    pub(crate) fn request_voice_info_report(&self) {
        // SAFETY: the host outlives the plugin; `[thread-safe]`.
        unsafe {
            self.voice_info.request(
                self.params.polyphony_limit() as u32,
                self.host.load(Ordering::Relaxed),
            )
        };
    }

    /// Main thread: calls the host's `changed` if Polyphony moved since the host last heard.
    pub(crate) fn report_voice_info(&self) {
        // SAFETY: the host outlives the plugin; main thread.
        unsafe {
            self.voice_info.serve(
                self.params.polyphony_limit() as u32,
                self.host.load(Ordering::Relaxed),
            )
        };
    }
}

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        let answer = shared.voice_info();
        // The host now knows this count; a `changed` for it would be noise.
        shared.voice_info.answered(answer.voice_count);
        *info = answer;
        true
    })
}

static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.render

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_VOICE_INFO, ext(&VOICE_INFO_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_SAMPLER_PLAYHEAD, ext(&SAMPLER_PLAYHEAD_EXT)),
            (CLAP_EXT_SAMPLER_SLICES, ext(&SAMPLER_SLICES_EXT)),
            (CLAP_EXT_NOTE_NAME, ext(&NOTE_NAME_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

/// Frees what `process` retired (see `Shared::install_pending_swap`) and
/// reports a voice-count change (see `Shared::request_voice_info_report`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        shared.swap.collect_retired();
        shared.slice_install.collect_retired();
        shared.report_voice_info();
        shared.refresh_slices();
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.sampler";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Sampler",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Sample playback instrument with loop points and non-destructive edits",
    features: &[c"instrument", c"sampler"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod alloc_tests;
#[cfg(test)]
mod bake_pin_tests;
#[cfg(test)]
mod dense_note_tests;
#[cfg(test)]
mod derive_failure_tests;
#[cfg(test)]
mod derive_install_tests;
#[cfg(test)]
mod expression_tests;
#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod keep_tempo_tests;
#[cfg(test)]
mod mirror_tests;
#[cfg(test)]
mod note_off_tests;
#[cfg(test)]
mod offline_first_frame_tests;
#[cfg(test)]
mod offline_wait_tests;
#[cfg(test)]
mod repeatability_tests;
#[cfg(test)]
mod sample_message_tests;
#[cfg(test)]
mod slice_active_tests;
#[cfg(test)]
mod slice_play_tests;
#[cfg(test)]
mod slice_stop_tests;
#[cfg(test)]
mod slices_tests;
#[cfg(test)]
mod slicing_tests;
#[cfg(test)]
mod stretch_tests;
#[cfg(test)]
mod voice_info_tests;
