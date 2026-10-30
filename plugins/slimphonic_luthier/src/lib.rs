//! Slim Luthier, the bundled physical-modelling string instrument: a thin
//! CLAP wrapper around `physmod_core::instrument::Instrument` (plan
//! `20260925.Luthier.md`: waveguide strings played by a pick, a finger,
//! a hammer or a bow, a modal body on one of three cabinet templates, one
//! close mic). Implements
//! `clap.params` (fixed ids in plan 19.9's slot layout, so automation
//! bound by id survives later phases adding objects), `clap.state`
//! (JSON: params by id), `clap.note-ports`, `clap.audio-ports` (stereo
//! out) and `com.slimphonic.luthier.readouts` (voices, CPU budget, guard
//! counters), which the panel shows.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_luthier.so luthier.clap.tmp && mv luthier.clap.tmp luthier.clap
//!
//! Main-thread/audio split as in the Dynamics plugins: parameter values
//! and readouts are plain atomics; `state_load`, `params.*` and the
//! readouts only ever touch those. The instrument itself lives in the
//! audio-thread state and is built (the only allocation) in `activate`.
//! `process` sets FTZ/DAZ for its duration and restores the caller's
//! mode (plan 3). The one thing it needs from the main thread is the
//! residual body FIR's table (plan 19.17): when the cabinet knobs ask for
//! a new one, `process` requests a callback, `on_main_thread` designs it
//! from the parameter values and offers it through a `Mailbox`, and the
//! next block installs it and hands the old one back to be freed there.

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, stream_write_all, write_c_string, Instance, MainThreadCell,
    ParamSpec, PluginInfo, PluginParams,
};
use physmod_core::canvas;
use physmod_core::instrument::{self, Instrument, NoteMatch};
use physmod_core::params::{self, ParamValues, PARAMS};
use physmod_core::residual::{self, ResidualKey, ResidualTable};
use rt_handoff::Mailbox;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// This thread's (allocations, frees) so far.
#[cfg(test)]
fn alloc_counts() -> (usize, usize) {
    (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    )
}

const PARAM_COUNT: usize = PARAMS.len();
const KEY_VEL_COUNT: usize = 2 * params::kv::COUNT;
const _: () = assert!(KEY_VEL_COUNT == CLAP_LUTHIER_KEY_VEL_SLIDERS);
/// How far from its macro's share a Key/Vel slider must be set to
/// detach (a host round-tripping the shown value must not detach it).
const DETACH_EPSILON: f64 = 1e-6;

/// An `f64` in an `AtomicU64` (the bits): a parameter value both threads
/// read and write.
struct AtomicF64(AtomicU64);

impl AtomicF64 {
    fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// What both threads touch: atomics only.
struct Shared {
    /// Parameter values, indexed like `PARAMS`, clamped to their ranges.
    /// A Key/Vel slider's is its own value, which counts only once it is
    /// detached from its macro.
    values: [AtomicF64; PARAM_COUNT],
    /// Key/Vel sliders detached from their macro, by `id - KEY_VEL`.
    detached: [AtomicBool; KEY_VEL_COUNT],
    readouts_valid: AtomicBool,
    voices: AtomicU32,
    voice_cap: AtomicU32,
    budget_used_ns: AtomicU32,
    budget_ns: AtomicU32,
    runaway_voices: AtomicU32,
    network_resets: AtomicU32,
    fdtd_fallbacks: AtomicU32,
    events_dropped: AtomicU32,
    hard_cuts: AtomicU32,
    overload_steals: AtomicU32,
    sym_replacements: AtomicU32,
    /// f32 bits.
    rattle_impacts_per_s: AtomicU32,
    /// Residual body tables designed on the main thread, on their way to
    /// `process` (and the replaced ones on their way back).
    residual: Mailbox<ResidualTable>,
    /// The rate `activate` was given (f64 bits; 0 before it).
    sample_rate_bits: AtomicU64,
    /// The (table, rate bits) last designed: `on_main_thread` designs only
    /// on a change.
    residual_designed: MainThreadCell<Option<(ResidualKey, u64)>>,
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT as u32;

    /// Ids are the fixed slot ids of `physmod_core::params`, not indices.
    fn id_at(index: u32) -> Option<u32> {
        PARAMS.get(index as usize).map(|spec| spec.id)
    }

    fn spec(id: u32) -> Option<ParamSpec> {
        let spec = params::spec(id)?;
        const RATTLE_MODULES: [&str; params::MAX_RATTLES] =
            ["Rattle 1", "Rattle 2", "Rattle 3", "Rattle 4"];
        const MIC_MODULES: [&str; params::MAX_MICS] = ["Mic 1", "Mic 2"];
        let rattles = params::RATTLE_0..params::RATTLE_0 + 100 * params::MAX_RATTLES as u32;
        let mics = params::MIC_0..params::MIC_0 + 100 * params::MAX_MICS as u32;
        let module = if rattles.contains(&spec.id) {
            RATTLE_MODULES[((spec.id - params::RATTLE_0) / 100) as usize]
        } else if mics.contains(&spec.id) {
            MIC_MODULES[((spec.id - params::MIC_0) / 100) as usize]
        } else if (params::CABINET..params::CABINET + 100).contains(&spec.id) {
            "Cabinet"
        } else if spec.id < params::STRING_0 {
            "Global"
        } else {
            "String 1"
        };
        let info = ParamSpec::new(spec.name, spec.min, spec.max, spec.default).with_module(module);
        Some(if spec.is_stepped() {
            info.stepped()
        } else {
            info
        })
    }

    /// A parameter's stored value. For a Key/Vel slider that is its own
    /// value, which counts only once it is detached; an attached one's
    /// effective value (its macro's share) reaches the panel through the
    /// readouts. Reporting the share here made every Dynamics move look
    /// like a plugin-side change of each attached slider to the host's
    /// parameter poll.
    fn value(&self, id: u32) -> Option<f64> {
        params::index_of(id).map(|i| self.values[i].get())
    }

    /// Stores `value` for `id`, clamped to its range (a choice rounded to
    /// its step); non-finite values and unknown ids are ignored. A Key/Vel
    /// slider set onto its macro's share reattaches; set to anything other
    /// than both that share and its stored value it detaches (plan 19.9),
    /// so a host writing back the value it read changes nothing.
    fn set_value(&self, id: u32, value: f64) {
        let Some(i) = params::index_of(id) else {
            return;
        };
        let Some(v) = params::sanitize(&PARAMS[i], value) else {
            return;
        };
        if let Some(share) = self.macro_share(id) {
            let flag = &self.detached[(id - params::KEY_VEL) as usize];
            if (v - share).abs() <= DETACH_EPSILON {
                flag.store(false, Ordering::Relaxed);
            } else if (v - self.values[i].get()).abs() > DETACH_EPSILON {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.values[i].set(v);
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        format_value(id, value)
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        parse_value(id, text)
    }
}

impl Shared {
    fn macro_share(&self, id: u32) -> Option<f64> {
        let get = |id| params::index_of(id).map_or(0.0, |i| self.values[i].get());
        instrument::macro_share(id, get(params::DYNAMICS), get(params::KEY_FOLLOW))
    }

    /// The parameter values as the instrument reads them.
    fn param_values(&self) -> ParamValues {
        ParamValues(std::array::from_fn(|i| self.values[i].get()))
    }

    /// Main thread: the residual table the current values ask for at the
    /// activated rate, if it is not the one last designed.
    ///
    /// # Safety
    /// Only from a `[main-thread]` callback (`residual_designed`).
    unsafe fn design_residual(&self) -> Option<Box<ResidualTable>> {
        let bits = self.sample_rate_bits.load(Ordering::Relaxed);
        if bits == 0 {
            return None;
        }
        let key = instrument::residual_key_for(&self.param_values());
        let last = self.residual_designed.get();
        if *last == Some((key, bits)) {
            return None;
        }
        *last = Some((key, bits));
        Some(Box::new(residual::design(key, f64::from_bits(bits))))
    }

    fn is_detached(&self, id: u32) -> bool {
        params::key_vel(id).is_some()
            && self.detached[(id - params::KEY_VEL) as usize].load(Ordering::Relaxed)
    }

    fn publish(&self, inst: &Instrument) {
        let r = inst.readouts();
        self.voices.store(r.voices as u32, Ordering::Relaxed);
        self.voice_cap.store(r.voice_cap as u32, Ordering::Relaxed);
        self.hard_cuts.store(r.hard_cuts, Ordering::Relaxed);
        self.budget_used_ns
            .store((r.budget_used_ns as f32).to_bits(), Ordering::Relaxed);
        self.budget_ns
            .store((r.budget_ns as f32).to_bits(), Ordering::Relaxed);
        self.runaway_voices
            .store(r.engine.runaway_voices, Ordering::Relaxed);
        self.network_resets
            .store(r.engine.network_resets, Ordering::Relaxed);
        self.fdtd_fallbacks
            .store(r.engine.fdtd_fallbacks, Ordering::Relaxed);
        self.events_dropped
            .store(r.events_dropped, Ordering::Relaxed);
        self.overload_steals
            .store(r.overload_steals, Ordering::Relaxed);
        self.sym_replacements
            .store(inst.sympathetic_replacements(), Ordering::Relaxed);
        self.rattle_impacts_per_s
            .store((r.rattle_impacts_per_s as f32).to_bits(), Ordering::Relaxed);
        self.readouts_valid.store(true, Ordering::Release);
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    instrument: Instrument,
    /// The values last handed to the instrument, to notice changes the
    /// main thread made (`state_load`, `params.flush`).
    applied: [f64; PARAM_COUNT],
    /// The host transport was playing at the last block (a rising edge
    /// reseeds the notes, plan 3).
    was_playing: bool,
    /// The residual table last asked of the main thread (asked once each).
    residual_asked: Option<ResidualKey>,
}

impl AudioState {
    /// Hands every parameter the main thread changed since the last
    /// block to the instrument, from the block's start.
    fn sync_params(&mut self, shared: &Shared) {
        for (i, spec) in PARAMS.iter().enumerate() {
            let v = shared.values[i].get();
            if v != self.applied[i] {
                self.applied[i] = v;
                self.instrument.set_param(spec.id, v);
            }
        }
        for k in 0..KEY_VEL_COUNT {
            let id = params::KEY_VEL + k as u32;
            let detached = shared.is_detached(id);
            if detached != self.instrument.key_vel_detached(id) {
                self.instrument.set_key_vel_detached(id, detached);
            }
        }
    }
}

impl AudioState {
    /// Installs a residual table the main thread offered, when no swap is
    /// crossfading, and hands the one it replaces back to be freed there.
    fn take_residual(&mut self, shared: &Shared) {
        if !self.instrument.can_install_residual() {
            return;
        }
        if let Some(table) = shared.residual.take() {
            if let Some(old) = self.instrument.install_residual(table) {
                shared.residual.retire(old);
            }
        }
    }

    /// Tells the host which notes ended during the block (CLAP's note-end
    /// event, one per note), at the block's last frame. A full host queue
    /// leaves the rest for the next block.
    ///
    /// # Safety
    /// `out` is the host's output list for this block, or null.
    unsafe fn emit_note_ends(&mut self, out: *const ClapOutputEvents, frames: usize) {
        if out.is_null() {
            // Nobody to tell: do not let them pile up.
            while self.instrument.take_note_end().is_some() {}
            return;
        }
        let time = frames.saturating_sub(1) as u32;
        while let Some(end) = self.instrument.peek_note_end() {
            let event = ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: CLAP_EVENT_NOTE_END,
                    flags: 0,
                },
                note_id: end.note_id.unwrap_or(-1),
                port_index: 0,
                channel: end.channel,
                key: i16::from(end.key),
                velocity: 0.0,
            };
            if !((*out).try_push)(out, &event.header) {
                break;
            }
            self.instrument.pop_note_end();
        }
    }

    /// Asks the host for `on_main_thread` when the cabinet knobs want a
    /// residual table not yet asked for (after the block, whose events may
    /// have moved them).
    fn ask_residual(&mut self, host: *const ClapHost) {
        let Some(want) = self.instrument.residual_wanted() else {
            // Nothing is wanted now: a request made for a table the knobs
            // have since left is spent, and asking for it again later
            // must reach the host.
            self.residual_asked = None;
            return;
        };
        if self.residual_asked != Some(want) && !host.is_null() {
            self.residual_asked = Some(want);
            // SAFETY: the host outlives the plugin; `request_callback` is
            // `[thread-safe]`.
            unsafe { clap_plugin_support::request_callback(host) };
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let mut instrument = Instrument::new();
    // Stealing judges measured time, not only cost.rs's prices (plan 26
    // item 8): the laptop's clock swings 7x with power profile and heat.
    instrument.set_governor(true);
    Instance::new(
        host,
        Shared {
            values: std::array::from_fn(|i| AtomicF64::new(PARAMS[i].default)),
            detached: std::array::from_fn(|_| AtomicBool::new(false)),
            readouts_valid: AtomicBool::new(false),
            voices: AtomicU32::new(0),
            voice_cap: AtomicU32::new(0),
            budget_used_ns: AtomicU32::new(0),
            budget_ns: AtomicU32::new(0),
            runaway_voices: AtomicU32::new(0),
            network_resets: AtomicU32::new(0),
            fdtd_fallbacks: AtomicU32::new(0),
            events_dropped: AtomicU32::new(0),
            hard_cuts: AtomicU32::new(0),
            overload_steals: AtomicU32::new(0),
            sym_replacements: AtomicU32::new(0),
            rattle_impacts_per_s: AtomicU32::new(0),
            residual: Mailbox::new(),
            sample_rate_bits: AtomicU64::new(0),
            residual_designed: MainThreadCell::new(None),
        },
        AudioState {
            applied: std::array::from_fn(|i| instrument.params().0[i]),
            instrument,
            was_playing: false,
            residual_asked: None,
        },
    )
}

/// FTZ/DAZ on for the scope, the caller's MXCSR restored after (plan 3;
/// x86_64 only, a no-op elsewhere).
struct DenormalGuard {
    #[cfg(target_arch = "x86_64")]
    saved: u32,
}

impl DenormalGuard {
    fn new() -> Self {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            // MXCSR bit 15 = FTZ, bit 6 = DAZ.
            let mut csr: u32 = 0;
            std::arch::asm!("stmxcsr [{0}]", in(reg) &mut csr, options(nostack, preserves_flags));
            let saved = csr;
            csr |= 0x8040;
            std::arch::asm!("ldmxcsr [{0}]", in(reg) &csr, options(nostack, preserves_flags));
            Self { saved }
        }
        #[cfg(not(target_arch = "x86_64"))]
        Self {}
    }
}

impl Drop for DenormalGuard {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("ldmxcsr [{0}]", in(reg) &self.saved, options(nostack, preserves_flags));
        }
    }
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let audio = Plugin::audio_of(plugin);
        // Everything the audio thread will need is allocated here,
        // including the residual table for the values it starts with.
        audio.instrument.activate(sample_rate, max_frames as usize);
        audio.applied.fill(f64::NAN);
        audio.sync_params(shared);
        // Nothing offered or retired before this activation belongs to it:
        // a table designed for the old rate would otherwise be installed
        // by the first block, and the host's transport starts afresh.
        drop(shared.residual.take());
        shared.residual.collect_retired();
        audio.was_playing = false;
        shared
            .sample_rate_bits
            .store(sample_rate.to_bits(), Ordering::Relaxed);
        // The rebuilt instrument holds a table for its own values: design
        // for the current ones whatever was designed before.
        *shared.residual_designed.get() = None;
        if let Some(table) = shared.design_residual() {
            drop(audio.instrument.install_residual(table));
        }
        audio.residual_asked = None;
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).instrument.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_SLEEP: i32 = 4;
        let _denormals = DenormalGuard::new();
        let shared = Plugin::shared_of(plugin);
        let audio = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        audio.sync_params(shared);
        audio.take_residual(shared);
        if !proc.transport.is_null() {
            let transport = &*(proc.transport as *const ClapEventTransport);
            let playing = transport.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
            if playing && !audio.was_playing {
                audio.instrument.transport_started(0);
            }
            audio.was_playing = playing;
        }
        if !proc.in_events.is_null() {
            let list = &*proc.in_events;
            let n = (list.size)(proc.in_events);
            for i in 0..n {
                let header = (list.get)(proc.in_events, i);
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                let time = (*header).time;
                let inst = &mut audio.instrument;
                match (*header).event_type {
                    CLAP_EVENT_PARAM_VALUE => {
                        let ev = &*(header as *const ClapEventParamValue);
                        shared.set_value(ev.param_id, ev.value);
                        if let Some(i) = params::index_of(ev.param_id) {
                            let v = shared.values[i].get();
                            audio.applied[i] = v;
                            inst.set_key_vel_detached(ev.param_id, shared.is_detached(ev.param_id));
                            inst.set_param_at(ev.param_id, v, time);
                        }
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        // A note-on names one key; a wildcard there is a
                        // host bug with nothing to play.
                        if (0..128).contains(&ev.key) {
                            let id = (ev.note_id >= 0).then_some(ev.note_id);
                            inst.note_on_with(ev.key as u8, ev.channel, id, ev.velocity, time);
                        }
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        if let Some(m) = note_match(ev) {
                            inst.note_off_matching(m, time);
                        }
                    }
                    CLAP_EVENT_NOTE_CHOKE => {
                        let ev = &*(header as *const ClapEventNote);
                        if let Some(m) = note_match(ev) {
                            inst.choke(m, time);
                        }
                    }
                    CLAP_EVENT_MIDI => {
                        // Raw MIDI: notes (for hosts that send them this way),
                        // all-notes-off, pitch bend, the mod wheel and the sustain
                        // pedal (the host's way for the last three).
                        let ev = &*(header as *const ClapEventMidi);
                        let [status, key, velocity] = ev.data;
                        let (key, channel) = (key & 0x7f, (status & 0x0f) as i16);
                        let on_channel = NoteMatch {
                            key: Some(key),
                            channel: Some(channel),
                            note_id: None,
                        };
                        match status & 0xf0 {
                            0x90 if velocity > 0 => {
                                inst.note_on_with(key, channel, None, velocity as f64 / 127.0, time)
                            }
                            0x80 | 0x90 => inst.note_off_matching(on_channel, time),
                            // Channel-wide on this instrument (one set of
                            // voices): the 14-bit bend and the mod wheel.
                            0xe0 => {
                                let (lsb, msb) = (key as u16, velocity as u16 & 0x7f);
                                let value = (msb << 7 | lsb) as f64;
                                inst.pitch_bend((value - 8192.0) / 8192.0, time);
                            }
                            0xb0 if key == 1 => inst.mod_wheel(velocity as f64 / 127.0, time),
                            0xb0 if key == 64 => inst.sustain_pedal(velocity >= 64, time),
                            0xb0 if key == 67 => inst.una_corda(velocity >= 64, time),
                            0xb0 if key == 123 => inst.note_off_matching(
                                NoteMatch {
                                    channel: Some(channel),
                                    ..NoteMatch::all()
                                },
                                time,
                            ),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }

        let no_output = proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_outputs).data32.is_null();
        if no_output {
            // Nothing to render into: apply this block's events now (a
            // zero-length process does), so they are not replayed at stale
            // offsets inside the next block.
            audio.instrument.process(&mut [], &mut []);
            audio.emit_note_ends(proc.out_events, frame_count);
            audio.ask_residual(Plugin::host_of(plugin));
            shared.publish(&audio.instrument);
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);
        audio.instrument.process(out_l, out_r);
        audio.emit_note_ends(proc.out_events, frame_count);
        audio.ask_residual(Plugin::host_of(plugin));
        shared.publish(&audio.instrument);
        // Asleep (plan 26) the instrument writes silence until an event
        // or a param wakes it: the host may stop calling until then.
        if audio.instrument.is_asleep() {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

/// A CLAP note-off/choke's addressing: `-1` in key, channel or note id is
/// a wildcard. `None` for a key outside 0..128 that isn't the wildcard
/// (nothing can match it).
fn note_match(ev: &ClapEventNote) -> Option<NoteMatch> {
    let key = match ev.key {
        -1 => None,
        k if (0..128).contains(&k) => Some(k as u8),
        _ => return None,
    };
    Some(NoteMatch {
        key,
        channel: (ev.channel >= 0).then_some(ev.channel),
        note_id: (ev.note_id >= 0).then_some(ev.note_id),
    })
}

// clap.state: JSON through an explicit schema (the project's convention:
// a hand-written, versioned on-disk shape, not a derive on runtime
// state). Params by their fixed ids, so a state from before a parameter
// existed still loads (missing ones take their defaults); unknown ids
// are ignored.

/// Longest state blob `state_load` reads.
const MAX_STATE_BYTES: usize = 1 << 16;

/// What `physmod_core::state::encode` writes, as `state_load` reads it.
#[derive(serde::Deserialize)]
struct StateData {
    format: String,
    version: u32,
    /// Parameter values by id (JSON object keys are the ids as text). A
    /// Key/Vel slider's is its own value, used only if it is detached.
    params: std::collections::BTreeMap<u32, f64>,
    /// The Key/Vel sliders detached from their macro, by id.
    detached: Vec<u32>,
}

/// The state, through the one writer the factory presets use too.
fn state_json(shared: &Shared) -> String {
    physmod_core::state::encode(
        |i| shared.values[i].get(),
        (params::KEY_VEL..params::KEY_VEL + KEY_VEL_COUNT as u32)
            .filter(|&id| shared.is_detached(id)),
    )
}

/// Parses `state_json`'s format: `None` for anything else (another
/// format, another version, malformed JSON). Values out of range are
/// clamped by the caller.
fn parse_state(bytes: &[u8]) -> Option<StateData> {
    let state: StateData = serde_json::from_slice(bytes).ok()?;
    (state.format == physmod_core::state::FORMAT && state.version == physmod_core::state::VERSION)
        .then_some(state)
}

unsafe fn stream_read_to_end(stream: *const ClapIStream) -> Option<Vec<u8>> {
    let istream = &*stream;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = (istream.read)(stream, buf.as_mut_ptr() as *mut c_void, buf.len() as u64);
        if n < 0 {
            return None;
        }
        if n == 0 {
            return Some(bytes);
        }
        bytes.extend_from_slice(&buf[..n as usize]);
        if bytes.len() > MAX_STATE_BYTES {
            return None;
        }
    }
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        stream_write_all(stream, state_json(Plugin::shared_of(plugin)).as_bytes())
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly during `process`: only the atomics; `process`
        // hands changes to the instrument at its next block.
        let shared = Plugin::shared_of(plugin);
        let Some(bytes) = stream_read_to_end(stream) else {
            return false;
        };
        let Some(state) = parse_state(&bytes) else {
            return false;
        };
        for (i, spec) in PARAMS.iter().enumerate() {
            let v = state.params.get(&spec.id).copied().unwrap_or(spec.default);
            let v = params::sanitize(spec, v).unwrap_or(spec.default);
            shared.values[i].set(v);
        }
        for (k, flag) in shared.detached.iter().enumerate() {
            let id = params::KEY_VEL + k as u32;
            flag.store(state.detached.contains(&id), Ordering::Relaxed);
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// com.slimphonic.luthier.readouts

unsafe extern "C" fn readouts_get(
    plugin: *const ClapPlugin,
    out: *mut ClapLuthierReadouts,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        if out.is_null()
            || ((*out).size as usize) < std::mem::size_of::<ClapLuthierReadouts>()
            || !shared.readouts_valid.load(Ordering::Acquire)
        {
            return false;
        }
        let f = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        *out = ClapLuthierReadouts {
            size: std::mem::size_of::<ClapLuthierReadouts>() as u32,
            voices: shared.voices.load(Ordering::Relaxed),
            voice_cap: shared.voice_cap.load(Ordering::Relaxed),
            budget_used_ns: f(&shared.budget_used_ns),
            budget_ns: f(&shared.budget_ns),
            runaway_voices: shared.runaway_voices.load(Ordering::Relaxed),
            network_resets: shared.network_resets.load(Ordering::Relaxed),
            fdtd_fallbacks: shared.fdtd_fallbacks.load(Ordering::Relaxed),
            events_dropped: shared.events_dropped.load(Ordering::Relaxed),
            hard_cuts: shared.hard_cuts.load(Ordering::Relaxed),
            key_vel_detached: (0..KEY_VEL_COUNT)
                .filter(|&k| shared.detached[k].load(Ordering::Relaxed))
                .fold(0, |mask, k| mask | 1 << k),
            key_vel_share: std::array::from_fn(|k| {
                shared
                    .macro_share(params::KEY_VEL + k as u32)
                    .unwrap_or(0.0) as f32
            }),
            overload_steals: shared.overload_steals.load(Ordering::Relaxed),
            sym_replacements: shared.sym_replacements.load(Ordering::Relaxed),
            rattle_impacts_per_s: f(&shared.rattle_impacts_per_s),
        };
        true
    })
}

static READOUTS_EXT: ClapPluginLuthierReadouts = ClapPluginLuthierReadouts { get: readouts_get };

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_NOTE_PORTS {
            &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_LUTHIER_READOUTS {
            &READOUTS_EXT as *const ClapPluginLuthierReadouts as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

// clap.audio-ports: one stereo output

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 0 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, "Output");
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port, CLAP dialect preferred, MIDI fallback

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 1 } else { 0 })
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if !is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Notes In");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.params (through `PluginParams for Shared`): ids are the fixed slot
// ids of `physmod_core::params`, not indices.

/// A value as its knob shows it.
/// Every excited-string slot's copy of `base` (slot 0's id) maps to it,
/// so each slot's knob reads like slot 0's (and the Background's B like
/// Stiffness).
fn slot_base(id: u32) -> u32 {
    if id == params::BG_STIFFNESS {
        return params::STIFFNESS;
    }
    for base in [params::STEP, params::FINE] {
        if (0..params::MAX_EXCITED).any(|s| params::slot_param(base, s) == id) {
            return base;
        }
    }
    id
}

/// Whether `id` is string 2's or 3's Damping, Brightness or Stiffness: a
/// signed offset from the main row, shown with its sign.
fn slot_offset_base(id: u32) -> Option<u32> {
    [params::DAMPING, params::BRIGHTNESS, params::STIFFNESS]
        .into_iter()
        .find(|&base| (1..params::MAX_EXCITED).any(|s| params::slot_param(base, s) == id))
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// MIDI note `value` as a name, C4 = 60.
fn note_name(value: f64) -> String {
    let n = value.round() as i64;
    format!(
        "{}{}",
        NOTE_NAMES[n.rem_euclid(12) as usize],
        n.div_euclid(12) - 1
    )
}

/// A note name ("C3", "f#4") back to its MIDI number.
fn parse_note(text: &str) -> Option<f64> {
    let t = text.trim().to_ascii_uppercase();
    let (name, octave) = t.split_at(t.find(|c: char| c.is_ascii_digit() || c == '-')?);
    let pc = NOTE_NAMES.iter().position(|n| *n == name)?;
    let octave: i64 = octave.parse().ok()?;
    Some(((octave + 1) * 12 + pc as i64) as f64)
}

fn format_value(id: u32, value: f64) -> Option<String> {
    let spec = params::spec(id)?;
    if spec.is_choice() {
        return spec.label(value).map(str::to_string);
    }
    if let Some(base) = slot_offset_base(id) {
        return Some(if base == params::DAMPING {
            format!("{value:+.2} s")
        } else {
            format!("{:+.0} %", value * 100.0)
        });
    }
    Some(match (slot_base(id), spec.unit) {
        (params::STEP, _) => format!("{:+.0} st", value.round()),
        (params::FINE, _) => format!("{value:+.0} ct"),
        // B itself, in thousandths, not the knob position.
        (params::STIFFNESS, _) => {
            format!("{:.3} x1e-3", params::stiffness_from_knob(value) * 1e3)
        }
        (params::OUTPUT, _) => format!("{value:+.1} dB"),
        (params::UNISON_DETUNE, _) => format!("{value:.1} ct"),
        (_, "") if spec.max == 1.0 && spec.min == 0.0 => format!("{:.0} %", value * 100.0),
        (_, "") => format!("{value:.3}"),
        // The Key/Vel sliders, -1..1 shown as -100..+100 %.
        (_, "%") => format!("{:+.0} %", value * 100.0),
        (_, "note") => note_name(value),
        (_, "deg") => canvas::describe_angle(value),
        // The host has no Size to hand: the reach past the board in Size
        // units (the panel shows cm and m).
        (_, "travel") => canvas::describe_distance(value, None),
        (_, unit @ ("s" | "g" | "m/s" | "Hz" | "x" | "m")) => format!("{value:.2} {unit}"),
        // A rattle's gap spans a fifth of a millimetre.
        (_, "mm") if spec.max <= 1.0 => format!("{value:.3} mm"),
        (_, unit @ ("mm" | "cm")) => format!("{value:.1} {unit}"),
        (_, unit) => format!("{value:.0} {unit}"),
    })
}

/// Typed text back to a value: a choice's label, a note name, or a
/// number (a trailing `%` divides by 100; Stiffness is typed in B's
/// thousandths, as shown), clamped to the range.
fn parse_value(param_id: u32, text: &str) -> Option<f64> {
    let spec = params::spec(param_id)?;
    if spec.is_choice() {
        let i = spec
            .labels
            .iter()
            .position(|l| l.eq_ignore_ascii_case(text.trim()))?;
        return Some(i as f64);
    }
    if spec.unit == "travel" {
        return parse_distance(text).map(|v| v.clamp(spec.min, spec.max));
    }
    let numeric: String = text
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    let note = (spec.unit == "note").then(|| parse_note(text)).flatten();
    let mut v = note.or_else(|| numeric.parse::<f64>().ok())?;
    if text.trim_end().ends_with('%') {
        v /= 100.0;
    }
    if slot_base(param_id) == params::STIFFNESS {
        // Typed in B's thousandths, as shown.
        v = params::stiffness_to_knob(v * 1e-3);
    }
    Some(v.clamp(spec.min, spec.max))
}

/// A mic distance as `canvas::describe_distance` writes it without a
/// Size ("inside 40 %", "0.15 x Size") back to its travel; a bare number
/// is the travel itself.
fn parse_distance(text: &str) -> Option<f64> {
    let t = text.trim().to_ascii_lowercase();
    let number = |s: &str| -> Option<f64> {
        let n: String = s
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
            .collect();
        n.parse().ok()
    };
    if let Some(rest) = t.strip_prefix("inside") {
        return Some(number(rest)? / 100.0 * canvas::INSIDE_END);
    }
    if t.contains("size") {
        return Some(canvas::travel_for_radius(1.0, 1.0 + number(&t)?.max(0.0)));
    }
    number(&t)
}

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.luthier";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Luthier",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A physically modelled string instrument: plucked, struck and bowed strings on a resonant body",
    features: &[c"instrument", c"synthesizer", c"stereo"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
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

/// Frees the residual table `process` retired and designs the one the
/// values now ask for (plan 19.17).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        shared.residual.collect_retired();
        if let Some(table) = shared.design_residual() {
            shared.residual.offer(table);
            // A sleeping instance takes it at its next block.
            Plugin::request_process(plugin);
        }
    })
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod tests {
    use super::*;
    use clap_test_host::{TestPlugin, TimedEvent};

    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &clap_entry,
            PLUGIN_ID,
            true,
            std::time::Duration::from_secs(1),
        );
    }

    /// The residual's main-thread design and handoff under a concurrent
    /// `process`: each round moves Size and runs `on_main_thread`.
    #[test]
    fn process_runs_safely_while_the_residual_is_redesigned() {
        clap_test_host::process_while_main_thread_runs(
            &clap_entry,
            PLUGIN_ID,
            true,
            std::time::Duration::from_secs(1),
            |plugin, round| {
                plugin.flush_values(&[(params::SIZE, 0.5 + (round % 7) as f64 * 0.3)]);
                plugin.on_main_thread();
            },
        );
    }

    /// Plan 19.17 through the C ABI: a cabinet move asks the host once for
    /// a main-thread callback, which designs the residual table; the next
    /// block installs it.
    #[test]
    fn a_cabinet_move_redesigns_the_residual_on_the_main_thread() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let wanted = || {
            unsafe { Plugin::audio_of(plugin.ptr()) }
                .instrument
                .residual_wanted()
        };
        plugin.process(None, &mut l, &mut r, &[57]);
        assert_eq!(wanted(), None, "activate installed the table");
        let asked = plugin.callback_requests();
        plugin.flush_values(&[(params::SIZE, 2.0)]);
        plugin.process(None, &mut l, &mut r, &[]);
        assert!(wanted().is_some());
        plugin.process(None, &mut l, &mut r, &[]);
        assert_eq!(plugin.callback_requests(), asked + 1, "asked once");
        plugin.on_main_thread();
        plugin.process(None, &mut l, &mut r, &[]);
        assert_eq!(wanted(), None, "installed");
        assert!(l.iter().all(|v| v.is_finite()));
        // Nothing new to design: the next callback only frees the old one.
        plugin.on_main_thread();
        plugin.process(None, &mut l, &mut r, &[]);
        assert_eq!(plugin.callback_requests(), asked + 1);
    }

    /// A cabinet moved away and back before the host called back, then
    /// away again, still gets its table: the second ask for the same
    /// table must not be taken for the first.
    #[test]
    fn a_residual_asked_for_twice_is_not_lost() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let audio = || unsafe { Plugin::audio_of(plugin.ptr()) };
        plugin.process(None, &mut l, &mut r, &[57]);
        let home = plugin.get_value(params::SIZE).unwrap();
        plugin.flush_values(&[(params::SIZE, 2.0)]);
        plugin.process(None, &mut l, &mut r, &[]);
        assert!(audio().instrument.residual_wanted().is_some());
        plugin.flush_values(&[(params::SIZE, home)]);
        plugin.on_main_thread();
        plugin.process(None, &mut l, &mut r, &[]);
        assert_eq!(audio().instrument.residual_wanted(), None);
        let asked = plugin.callback_requests();
        plugin.flush_values(&[(params::SIZE, 2.0)]);
        plugin.process(None, &mut l, &mut r, &[]);
        assert!(audio().instrument.residual_wanted().is_some());
        assert_eq!(plugin.callback_requests(), asked + 1, "asked again");
        plugin.on_main_thread();
        plugin.process(None, &mut l, &mut r, &[]);
        assert_eq!(
            audio().instrument.residual_wanted(),
            None,
            "B was installed"
        );
    }

    /// A table offered before a re-activation is dropped with it: one
    /// designed for the old rate (44.1 and 48 kHz share a length, so the
    /// engine would not refuse it) must not reach the first block.
    #[test]
    fn activate_drops_a_stale_residual_offer() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        let ptr = plugin.ptr();
        unsafe {
            let shared = Plugin::shared_of(ptr);
            let key = instrument::residual_key_for(&shared.param_values());
            shared
                .residual
                .offer(Box::new(residual::design(key, 48_000.0)));
            ((*ptr).stop_processing)(ptr);
            ((*ptr).deactivate)(ptr);
            assert!(((*ptr).activate)(ptr, 44_100.0, 1, 8192));
            assert!(
                shared.residual.take().is_none(),
                "the 48 kHz offer survived the activation"
            );
            assert!(((*ptr).start_processing)(ptr));
        }
        plugin.process(None, &mut l, &mut r, &[]);
        assert!(l.iter().all(|v| v.is_finite()));
    }

    const FRAMES: usize = 256;

    /// A note at frame 100 is silent before it and sounds from there on.
    #[test]
    fn a_note_starts_on_its_own_frame() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        plugin.process_timed(None, &mut l, &mut r, &[TimedEvent::On(100, 60, 1.0)]);
        assert!(
            l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
            "silent before frame 100"
        );
        assert!(
            l[100..].iter().any(|s| s.abs() > 1e-6),
            "sounds from frame 100"
        );
    }

    /// A release and a param change mid-block render exactly as if the
    /// block had been split at their frames: the same audio, bit for bit.
    #[test]
    fn mid_block_events_match_a_block_split_at_their_frames() {
        let setup = [TimedEvent::On(0, 57, 0.8)];
        let off = TimedEvent::Off(0, 57);
        let level = TimedEvent::Param(0, params::OUTPUT, -9.0);
        let at = |event: TimedEvent, frame: u32| match event {
            TimedEvent::On(_, k, v) => TimedEvent::On(frame, k, v),
            TimedEvent::Off(_, k) => TimedEvent::Off(frame, k),
            TimedEvent::Param(_, id, v) => TimedEvent::Param(frame, id, v),
            TimedEvent::Choke(_, k) => TimedEvent::Choke(frame, k),
            TimedEvent::Midi(_, s, d1, d2) => TimedEvent::Midi(frame, s, d1, d2),
            TimedEvent::Expression(_, k, id, v) => TimedEvent::Expression(frame, k, id, v),
        };
        let run = |split: bool| {
            let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
            let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
            // Several blocks of the note, then the two events.
            plugin.process_timed(None, &mut l, &mut r, &setup);
            for _ in 0..8 {
                plugin.process_timed(None, &mut l, &mut r, &[]);
            }
            let mut out = Vec::new();
            if split {
                for (from, to, event) in [
                    (0, 70, None),
                    (70, 190, Some(at(off, 0))),
                    (190, FRAMES, Some(at(level, 0))),
                ] {
                    let events: Vec<TimedEvent> = event.into_iter().collect();
                    plugin.process_timed(None, &mut l[from..to], &mut r[from..to], &events);
                }
            } else {
                plugin.process_timed(None, &mut l, &mut r, &[at(off, 70), at(level, 190)]);
            }
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
            out
        };
        let whole = run(false);
        assert!(whole.iter().any(|s| s.abs() > 1e-6));
        assert_eq!(whole, run(true));
    }

    /// After a reset (the host's Stop) a note sounds exactly as on a fresh
    /// instance: no leftover voices, bend, wheel or Mechanics noise state.
    #[test]
    fn reset_returns_to_the_start_up_state() {
        let play = |plugin: &TestPlugin| {
            let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
            let mut out = Vec::new();
            plugin.process_timed(None, &mut l, &mut r, &[TimedEvent::On(0, 60, 0.9)]);
            out.extend_from_slice(&l);
            for _ in 0..40 {
                plugin.process_timed(None, &mut l, &mut r, &[]);
                out.extend_from_slice(&l);
                out.extend_from_slice(&r);
            }
            out
        };
        let fresh = play(&TestPlugin::new(&clap_entry, PLUGIN_ID));
        let used = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let busy = [
            TimedEvent::On(0, 40, 0.7),
            TimedEvent::On(5, 52, 1.0),
            TimedEvent::On(9, 67, 0.4),
        ];
        used.process_timed(None, &mut l, &mut r, &busy);
        for _ in 0..30 {
            used.process_timed(None, &mut l, &mut r, &[]);
        }
        used.reset();
        assert_eq!(play(&used), fresh);
    }

    #[test]
    fn state_round_trips_and_rejects_foreign_bytes() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let defaults = plugin.save().expect("state");
        let moved: Vec<(u32, f64)> = plugin
            .params()
            .iter()
            .map(|&(id, min, max)| (id, min + (max - min) * 0.3))
            .collect();
        plugin.flush_values(&moved);
        let changed = plugin.save().unwrap();
        assert_ne!(defaults, changed);
        assert!(plugin.load(&defaults));
        assert_eq!(plugin.save().unwrap(), defaults);
        assert!(!plugin.load(b"GATE\x01\x00\x00\x00"));
        assert!(plugin.load(&changed));
        for (id, v) in moved {
            let got = plugin.get_value(id).unwrap();
            // A choice rounds to its step.
            let v = params::sanitize(params::spec(id).unwrap(), v).unwrap();
            assert!((got - v).abs() < 1e-12, "param {id}: {got} vs {v}");
        }
    }

    /// The readouts' view of Key/Vel slider `k`: (detached, macro share).
    fn key_vel_readout(plugin: &TestPlugin, k: usize) -> (bool, f32) {
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process(None, &mut l, &mut r, &[]);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .expect("readouts extension")
        };
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        (out.key_vel_detached >> k & 1 == 1, out.key_vel_share[k])
    }

    /// Plan 19.9: an attached Key/Vel slider follows its macro (the share
    /// reaches the panel through the readouts; `get_value` keeps the
    /// slider's own stored value, so moving Dynamics never looks like a
    /// change of the slider to the host's poll). Setting it away from both
    /// its share and its stored value detaches it, and it then keeps its
    /// value through macro moves and a state round trip; a host writing
    /// back the value it read changes nothing; setting it onto the share
    /// reattaches it.
    #[test]
    fn key_vel_sliders_detach_and_reattach() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let k = 2 * params::kv::HARDNESS + 1;
        let id = params::KEY_VEL + k as u32;
        let share = |d: f64| instrument::macro_share(id, d, 0.4).unwrap() as f32;
        assert_eq!(plugin.get_value(id), Some(0.0));
        plugin.flush_values(&[(params::DYNAMICS, 0.3)]);
        assert_eq!(plugin.get_value(id), Some(0.0), "the macro doesn't move it");
        assert_eq!(key_vel_readout(&plugin, k), (false, share(0.3)));
        plugin.flush_values(&[(id, 0.0)]);
        assert!(
            !key_vel_readout(&plugin, k).0,
            "a round trip stays attached"
        );

        plugin.flush_values(&[(id, -0.25)]);
        plugin.flush_values(&[(params::DYNAMICS, 0.9)]);
        assert_eq!(plugin.get_value(id), Some(-0.25));
        assert!(key_vel_readout(&plugin, k).0, "detached");
        plugin.flush_values(&[(id, -0.25)]);
        assert!(key_vel_readout(&plugin, k).0, "a round trip stays detached");
        let saved = plugin.save().unwrap();
        let fresh = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(fresh.load(&saved));
        assert_eq!(fresh.get_value(id), Some(-0.25));
        fresh.flush_values(&[(params::DYNAMICS, 0.2)]);
        assert!(key_vel_readout(&fresh, k).0, "stays detached");

        fresh.flush_values(&[(id, share(0.2) as f64)]);
        assert_eq!(
            key_vel_readout(&fresh, k),
            (false, share(0.2)),
            "reattached"
        );
    }

    /// Every factory preset (`assets/presets/luthier`) carries the state
    /// this plugin saves: it loads, saves back byte for byte (the
    /// generator writes it with the plugin's own writer,
    /// `physmod_core::state`), and its params beside it are those values.
    #[test]
    fn factory_presets_carry_the_state_the_plugin_saves() {
        fn base64(text: &str) -> Vec<u8> {
            const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
            for c in text.bytes().filter(|&c| c != b'=') {
                acc = acc << 6 | ABC.iter().position(|&a| a == c).expect("base64") as u32;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((acc >> bits) as u8);
                }
            }
            out
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/presets/luthier");
        let mut count = 0;
        for entry in std::fs::read_dir(dir).expect("factory presets") {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "luthier") {
                continue;
            }
            let file: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let state = base64(file["state"].as_str().expect("a state"));
            let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
            assert!(plugin.load(&state), "{path:?}");
            assert_eq!(plugin.save().unwrap(), state, "{path:?}");
            for (name, value) in file["params"].as_object().unwrap() {
                let spec = PARAMS.iter().find(|s| s.name == name).unwrap();
                let got = plugin.get_value(spec.id).unwrap();
                assert_eq!(
                    got as f32,
                    value.as_f64().unwrap() as f32,
                    "{path:?} {name}"
                );
            }
            count += 1;
        }
        assert!(count >= 6);
    }

    #[test]
    fn a_note_sounds_and_the_readouts_follow() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.process(None, &mut l, &mut r, &[57]);
        let mut peak = 0.0f32;
        for _ in 0..40 {
            plugin.process(None, &mut l, &mut r, &[]);
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        assert!(peak > 0.05, "peak {peak}");
        // The Init mics are a stereo pair: the channels differ.
        assert_ne!(l, r);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .expect("readouts extension")
        };
        let mut small = ClapLuthierReadouts::default();
        assert!(
            !unsafe { (ext.get)(plugin.ptr(), &mut small) },
            "a struct without its size set is refused"
        );
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        assert_eq!(out.events_dropped, 0);
        assert_eq!(out.voices, 1);
        // One voice is too light a block for the governor to judge (it
        // learns from blocks priced at a quarter of the budget or more),
        // so the cap is cost.rs's.
        assert!(
            out.voice_cap >= 8 && out.voice_cap <= 16,
            "{}",
            out.voice_cap
        );
        assert_eq!(out.hard_cuts, 0);
        assert!(out.budget_used_ns > 0.0 && out.budget_used_ns < out.budget_ns);
    }

    fn note_event(event_type: u16, key: i16, channel: i16, note_id: i32) -> ClapEventNote {
        ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type,
                flags: 0,
            },
            note_id,
            port_index: 0,
            channel,
            key,
            velocity: 0.8,
        }
    }

    struct Events<'a>(&'a [ClapEventNote]);

    unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
        let events = &*((*list).ctx as *const Events);
        events.0.len() as u32
    }

    unsafe extern "C" fn events_get(
        list: *const ClapInputEvents,
        index: u32,
    ) -> *const ClapEventHeader {
        let events = &*((*list).ctx as *const Events);
        events
            .0
            .get(index as usize)
            .map_or(std::ptr::null(), |e| &e.header)
    }

    thread_local! {
        /// The note-end events the host side of `process_notes` was
        /// pushed: (note id, channel, key).
        static NOTE_ENDS: std::cell::RefCell<Vec<(i32, i16, i16)>> = const {
            std::cell::RefCell::new(Vec::new())
        };
    }

    unsafe extern "C" fn count_try_push(
        _list: *const ClapOutputEvents,
        header: *const ClapEventHeader,
    ) -> bool {
        if (*header).event_type == CLAP_EVENT_NOTE_END {
            let e = &*(header as *const ClapEventNote);
            NOTE_ENDS.with(|n| n.borrow_mut().push((e.note_id, e.channel, e.key)));
        }
        true
    }

    /// The note-end events pushed so far on this thread, taken.
    fn take_note_ends() -> Vec<(i32, i16, i16)> {
        NOTE_ENDS.with(|n| std::mem::take(&mut *n.borrow_mut()))
    }

    /// One block through the C ABI with CLAP note events (ids, channels,
    /// wildcards) and an optional transport; returns the voice count.
    fn process_notes(
        plugin: &TestPlugin,
        events: &[ClapEventNote],
        playing: Option<bool>,
        frames: usize,
    ) -> (Vec<f32>, u32) {
        let list = Events(events);
        let in_events = ClapInputEvents {
            ctx: &list as *const Events as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let transport = playing.map(|p| ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: if p { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
            song_pos_beats: 0,
            song_pos_seconds: 0,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        });
        let out_events = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: count_try_push,
        };
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut output = ClapAudioBuffer {
            data32: channels.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = ClapProcess {
            steady_time: -1,
            frames_count: frames as u32,
            transport: transport.as_ref().map_or(std::ptr::null(), |t| {
                t as *const ClapEventTransport as *const c_void
            }),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut output,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        unsafe { ((*plugin.ptr()).process)(plugin.ptr(), &process) };
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .unwrap()
        };
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        (l, out.voices)
    }

    /// Plan 22 queue item 5 through the C ABI: note ids and channels
    /// address single notes; `-1` is a wildcard; a choke stops only what
    /// it names.
    #[test]
    fn clap_note_ids_channels_and_wildcards() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let on = |key, ch, id| note_event(CLAP_EVENT_NOTE_ON, key, ch, id);
        let off = |key, ch, id| note_event(CLAP_EVENT_NOTE_OFF, key, ch, id);
        let choke = |key, ch, id| note_event(CLAP_EVENT_NOTE_CHOKE, key, ch, id);
        let (_, v) = process_notes(
            &plugin,
            &[on(60, 0, 1), on(64, 0, 2), on(67, 3, 3)],
            None,
            256,
        );
        assert_eq!(v, 3);
        // Choke by id only (key and channel wildcards).
        process_notes(&plugin, &[choke(-1, -1, 2)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        assert_eq!(v, 2);
        // A choke on key 60 but another channel matches nothing.
        process_notes(&plugin, &[choke(60, 5, -1)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        assert_eq!(v, 2);
        // An off for channel 3, any key and id, releases note 3 only.
        process_notes(&plugin, &[off(-1, 3, -1)], None, 256);
        process_notes(&plugin, &[choke(60, -1, -1)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        // Note 3 is released (still ringing), note 1 choked.
        assert_eq!(v, 1);
    }

    /// A plain MIDI-style off (key and channel, id -1) answers one on: a
    /// key struck again (a clip and a live key) keeps the later note
    /// ringing through the ABI.
    #[test]
    fn a_wildcard_off_leaves_a_retriggered_key_ringing_through_the_abi() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let on = |key, ch, id| note_event(CLAP_EVENT_NOTE_ON, key, ch, id);
        let off = |key, ch, id| note_event(CLAP_EVENT_NOTE_OFF, key, ch, id);
        process_notes(&plugin, &[on(60, 0, -1)], None, 4_096);
        // The clip's off and the live key's on land in one block.
        process_notes(&plugin, &[on(60, 0, -1), off(60, 0, -1)], None, 4_096);
        let (tail, v) = process_notes(&plugin, &[], None, 24_000);
        assert_eq!(v, 1, "the new note is still held");
        assert!(tail[12_000..].iter().any(|x| x.abs() > 1e-4));
        process_notes(&plugin, &[off(60, 0, -1)], None, 256);
        let (_, v) = process_notes(&plugin, &[], None, 48_000);
        assert_eq!(v, 0, "its own off releases it");
    }

    /// Every note ends once: a released one when its damper has stopped
    /// it, a choked or stolen one when its fade is done, each with the
    /// note's own key, channel and id.
    #[test]
    fn every_note_sends_exactly_one_note_end() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let on = |key, ch, id| note_event(CLAP_EVENT_NOTE_ON, key, ch, id);
        let off = |key, ch, id| note_event(CLAP_EVENT_NOTE_OFF, key, ch, id);
        let choke = |key, ch, id| note_event(CLAP_EVENT_NOTE_CHOKE, key, ch, id);
        take_note_ends();
        process_notes(
            &plugin,
            &[on(60, 0, 11), on(64, 2, 12), on(67, 0, 13), on(72, 1, 14)],
            None,
            256,
        );
        assert!(take_note_ends().is_empty(), "nothing ended yet");
        // 64 is choked, 60 released; 67 and 72 keep sounding.
        process_notes(&plugin, &[choke(64, 2, 12), off(60, 0, 11)], None, 256);
        for _ in 0..40 {
            process_notes(&plugin, &[], None, 1_024);
        }
        let mut ends = take_note_ends();
        ends.sort_unstable();
        assert_eq!(ends, vec![(11, 0, 60), (12, 2, 64)]);
        // The rest go with the host's stop (reset), once each.
        unsafe { ((*plugin.ptr()).reset)(plugin.ptr()) };
        process_notes(&plugin, &[], None, 256);
        process_notes(&plugin, &[], None, 256);
        let mut ends = take_note_ends();
        ends.sort_unstable();
        assert_eq!(ends, vec![(13, 0, 67), (14, 1, 72)]);
    }

    /// Plan 3 / queue item 6: the transport's rising edge reseeds, so the
    /// same note after two starts renders bit-identically (Mechanics on,
    /// everything rung down in between).
    #[test]
    fn a_transport_start_reseeds_through_the_abi() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let take = |extra: bool| {
            process_notes(&plugin, &[], Some(false), 256);
            let (first, _) = process_notes(
                &plugin,
                &[note_event(CLAP_EVENT_NOTE_ON, 52, 0, -1)],
                Some(true),
                4_096,
            );
            if extra {
                process_notes(
                    &plugin,
                    &[note_event(CLAP_EVENT_NOTE_ON, 70, 0, -1)],
                    Some(true),
                    256,
                );
            }
            process_notes(
                &plugin,
                &[note_event(CLAP_EVENT_NOTE_CHOKE, -1, -1, -1)],
                Some(true),
                256,
            );
            for _ in 0..(20 * 48_000 / 8_192) {
                process_notes(&plugin, &[], Some(true), 8_192);
            }
            first
        };
        let a = take(true);
        let b = take(false);
        assert!(a.iter().any(|v| *v != 0.0));
        assert_eq!(a, b);
    }

    /// Plan 11: the plugin activates and plays at 192 kHz (the budget then
    /// holds fewer voices, and says so), without allocating in process.
    #[test]
    fn activates_and_plays_at_192_khz() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 192_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        let chord: Vec<_> = (0..6)
            .map(|i| note_event(CLAP_EVENT_NOTE_ON, 48 + 4 * i, 0, -1))
            .collect();
        let (first, voices) = process_notes(&plugin, &chord, None, 1_024);
        assert!(voices >= 1);
        let mut peak = first.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let (mut l, mut r) = (vec![0.0f32; 1_024], vec![0.0f32; 1_024]);
        let before = alloc_counts();
        for block in 0..200 {
            let keys = [60, 72];
            plugin.process(None, &mut l, &mut r, &keys[..(block % 7 / 5)]);
            assert!(l.iter().all(|v| v.is_finite()));
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        assert_eq!(alloc_counts(), before);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .unwrap()
        };
        let mut r = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut r) });
        println!(
            "192 kHz: peak {peak:.3}, voice cap {}, budget {:.0}/{:.0} ns",
            r.voice_cap, r.budget_used_ns, r.budget_ns
        );
        assert!(peak > 0.05, "plays at 192 kHz: {peak}");
        // At cost.rs's prices the default budget (35 % of the period,
        // `cost::BUDGET_SHARE`) holds about 16 Eco plucks here. The
        // plugin's governor divides the budget by the measured load, which
        // only lowers that while the machine is at least as fast as the
        // table: a release build reads ~1.0, this unoptimised-by-LTO test
        // build up to ~4 (cap 1-7).
        assert!((1..=16).contains(&r.voice_cap), "cap {}", r.voice_cap);
        assert_eq!(r.hard_cuts, 0);
    }

    /// Test 13 through the C ABI: after activation, blocks with notes
    /// allocate nothing (the counting allocator is thread-local).
    #[test]
    fn process_does_not_allocate() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        let before = alloc_counts();
        for block in 0..200i16 {
            let keys = [40 + block % 40, 45 + block % 30];
            plugin.process(None, &mut l, &mut r, &keys[..(block % 3) as usize]);
        }
        let after = alloc_counts();
        assert_eq!(before, after, "(allocations, frees) in process");
    }

    /// A block with no frames (or no outputs) applies its events at
    /// once instead of leaving them queued: the note it carried sounds
    /// from the start of the next block, not at a stale offset.
    #[test]
    fn a_zero_frame_block_does_not_defer_its_events() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 0], vec![0.0f32; 0]);
        plugin.process(None, &mut l, &mut r, &[57]);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.process(None, &mut l, &mut r, &[]);
        let onset = l.iter().position(|v| v.abs() > 1e-6);
        assert!(onset.is_some_and(|i| i < 200), "onset {onset:?}");
    }

    #[test]
    fn null_text_pointers_are_refused() {
        let mut v = 0.0;
        let text = c"1.0";
        assert!(!unsafe {
            (PARAMS_EXT.text_to_value)(std::ptr::null(), 0, std::ptr::null(), &mut v)
        });
        assert!(!unsafe {
            (PARAMS_EXT.text_to_value)(std::ptr::null(), 0, text.as_ptr(), std::ptr::null_mut())
        });
    }

    #[test]
    fn parameter_text_round_trips() {
        for spec in PARAMS {
            let text = format_value(spec.id, spec.default).unwrap();
            let c = std::ffi::CString::new(text.clone()).unwrap();
            let mut v = f64::NAN;
            assert!(unsafe {
                (PARAMS_EXT.text_to_value)(std::ptr::null(), spec.id, c.as_ptr(), &mut v)
            });
            let tolerance = (spec.max - spec.min) * 0.01;
            assert!(
                (v - spec.default).abs() <= tolerance,
                "{}: {text} -> {v}",
                spec.name
            );
        }
    }
}
