//! The bundled Triadic Synth, a CLAP instrument: three oscillators, each
//! with coarse/fine tune, pan and a Freedom control, Osc 3 with up to 7
//! unison voices; a serial cross-mod chain (Osc 1 -> Osc 2 -> Osc 3,
//! FM/AM/RM); one filter per voice: a 2-pole SVF (LP/HP/BP) with
//! keytracking and a per-voice cutoff fade in/out, or a comb tuned to the
//! note that cleans up chaos (C1 every harmonic, C2 the odd ones, once or
//! twice in series; `comb`), with a Filter Mix from dry to filtered for
//! every type; one free-running LFO (vibrato, filter,
//! tremolo); an AHDSR with tension. Raw MIDI pitch bend (±2 semitones)
//! and mod wheel (CC 1, optionally scaling each cross-mod Amount) arrive
//! as `CLAP_EVENT_MIDI`. `clap.state` saves every param (the app saves them
//! by name itself). No native GUI; `ui/triadic_synth_ui.rs` draws the panel.
//!
//! Voices: the Voices param (1..16) caps how many sound at once. A note
//! past the cap steals one: the quietest released voice, else the oldest
//! held one. The stolen voice fades out over `STEAL_FADE_SECS` in its own
//! slot while the new note starts on its frame in another (there are
//! twice as many slots as voices, so a fade always has room), so a steal
//! never clicks. Lowering Voices fades out the excess the same way. A
//! key struck again while its previous note is still held fades that
//! note out (one held voice per key: CLAP's note-off here is by key, so
//! two held voices on a key could only ever be released together); a
//! released note on that key rings on like any other release.
//! `clap.voice-info` reports Voices out of a capacity of 16 and tells the
//! host when it changes.
//!
//! Glide and Voice Mode (Poly, Mono, Legato): see `voice.rs`.
//!
//! Events land on their own frame: `process` renders up to each one.
//!
//! The combs (Filter Type 4-7: C1, C1 twice, C2, C2 twice; one filter at a
//! time, so the type and once/twice are one param): per voice and channel,
//! tuned to the note times the first oscillator heard (its Coarse and
//! Fine) with the bend and vibrato, never to what a chaos generator or FM
//! makes of it. Resonance is the comb's decay (`comb::decay_periods`).
//! Filter Mix blends dry and comb, its wet share ramping in over the first
//! 5 ms of a note (`dsp::COMB_ONSET_SECS`); the filter's Fade knobs do
//! nothing in a comb mode. Then the low-pass, Cutoff, Keytrack and the LFO as in
//! LP, its Q fixed at 0.707 (Resonance being the comb's). A switch to or
//! from a comb fades the old filter out and the new one in (5 ms each, the
//! new one settling 2 ms unheard first); once to twice crossfades (10 ms),
//! the second comb joining warm; a cold comb's input fades in over 5 ms.
//! Off, LP, HP and BP switch among themselves at once, as they always did,
//! and at Filter Mix 100 sound as they did, bit for bit.
//!
//! Waveforms: `chaos_osc::waveform::WAVEFORMS`, the one list (names,
//! order, which oscillators reach which), a Waveform value its index:
//! Sine, Triangle, Block, Saw, Saw-Block (PolyBLEP/BLAMP band-limited, on
//! every oscillator), then on Osc 1 and 2 the chaos generators (Rössler,
//! Duffing, Hénon) and Noise. Chaos: one generator per
//! voice and oscillator, stereo, its X on the left and Y on the right
//! (levelled to the middle, Duffing's turned 45°: `chaos_osc`), Pan
//! as a balance (equal-power, as for a basic waveform). Freedom: 0 tuned
//! to the note, 1 free running. A chaos source feeds cross-mod with its
//! mid, (L + R)/2, and a stacked Osc 3 then reads it as one signal for all
//! its voices; FM into a chaos target (Osc 2) bends its pitch, +/-2
//! octaves at full Amount, divided by the bend's own mean so the average
//! pitch stays on the note at any Amount (`render::Voice::
//! chaos_osc_sample`; `fm_into_a_chaos_target_keeps_the_note_s_pitch`).
//! Each generator is
//! created on the voice's first render after its note (or a waveform
//! change), starting from a seed-chosen point on its attractor that
//! `activate`'s `chaos_osc::prepare` stored (so every note starts
//! differently, tuned from its first cycle, for about 0.1 µs), seeded from
//! its own generator (`CHAOS_SEED`), so a render is deterministic and
//! `reset` restores it. For the basic waveforms Freedom is Chaos, their
//! analog character (`chaos_osc::analog`: one state per oscillator and
//! unison voice in `Voice::analog`, drawn per note from its key, slot and
//! `notes_started`, plus a shared temperature per voice); at 0 they are the
//! clean waveforms, bit for bit. For Noise it
//! is the spectral slope, 1/f^(2·Freedom) in power (white, pink at 0.5,
//! brown at 1, all equally loud by ITU-R BS.1770's K-weighting;
//! `chaos_osc::basic::NoiseSlope`), one filter state per
//! voice-oscillator; white at 0, bit for bit.
//!
//! Unison (Szabo, "How to Emulate the Super Saw", KTH 2010; Vital's
//! `synth_oscillator.cpp`): every voice of a stack starts at a random
//! phase on each note, so a stack neither starts as one loud in-phase saw
//! nor sweeps the same way on every note; the detune bunches toward the
//! centre (`dsp::unison_voice`); the detuned voices sit at +/- Width,
//! alternating sides, each side holding sharp and flat voices; 1/sqrt(n)
//! keeps the level steady, since random phases add in power. A modulated
//! stack carries its modulators along: unison voice k of the target is
//! modulated by its source(s) detuned by the same ratio, so each voice is
//! a detuned copy of the one-voice timbre, not a detuned carrier against
//! an undetuned modulator (which smears FM/AM into inharmonic beating).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap triadic_synth
//!
//! Real-time safety: every parameter is an atomic, copied into the audio
//! state at the start of each block; `process` touches nothing else
//! shared and never allocates (`alloc_tests`).

mod balance;
mod comb;
mod dsp;
mod filter_chaos;
mod lfo;
mod params;
mod render;
mod voice;

use chaos_osc::Calibrations;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, host_extension, host_transport, request_callback, returns_true, write_c_string,
    HostTransport, Instance, ParamSpec, PluginInfo, PluginParams, SleepGap,
};
use comb::{CombLines, CombSettings};
use dsp::{pow2, FadeSettings, NoiseSlope};
use params::*;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
#[cfg(test)]
use voice::STEAL_FADE_SECS;
use voice::{NoteStack, Voice, VOICE_SLOTS};
use xorshift::XorShift64Star;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// The host's `effects::MAX_BLOCK_FRAMES`: the LFO buffer's size. Frames
/// past it (never requested) render with the LFO at 0.
pub(crate) const MAX_BLOCK_FRAMES: usize = 8192;

/// The chaos generators' seed source, restored by `reset`.
const CHAOS_SEED: u64 = 0xC4A0_5EED_0000_0001;

/// The unison start-phase generator's seed, restored by `reset`, so each
/// Play from Stop sounds the same.
const UNISON_PHASE_SEED: u64 = 0x7121_AD1C_5EED_0001;

/// What every thread touches: each param's `f64` bits, and what
/// `clap.voice-info` needs to tell the host about a Voices change.
struct Shared {
    params: [AtomicU64; PARAM_COUNT],
    /// The host, for `request_callback` and its `clap.voice-info`.
    host: AtomicPtr<ClapHost>,
    /// The host's `clap.voice-info`, looked up in `init`; null if it has
    /// none.
    host_voice_info: AtomicPtr<ClapHostVoiceInfo>,
    /// The voice count the host last got, from `get` or `changed`.
    reported_voice_count: AtomicU32,
    /// A callback is requested to report a Voices change, so `process`
    /// doesn't ask again every block until it runs.
    voice_info_callback_pending: AtomicBool,
}

impl Shared {
    /// The Voices param as a voice count, 1..=16 (a NaN gives 1).
    fn voice_limit(&self) -> usize {
        voice_limit(f64::from_bits(
            self.params[PARAM_VOICES].load(Ordering::Relaxed),
        ))
    }

    /// Looks up the host's `clap.voice-info`. Main thread, from `init`.
    fn query_host_voice_info(&self) {
        // SAFETY: the host outlives the plugin; `get_extension` may be
        // called from `init` on.
        let ext = unsafe {
            host_extension::<ClapHostVoiceInfo>(
                self.host.load(Ordering::Relaxed),
                CLAP_EXT_VOICE_INFO,
            )
        };
        self.host_voice_info.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostVoiceInfo as *mut ClapHostVoiceInfo
            }),
            Ordering::Relaxed,
        );
    }

    /// What `clap.voice-info.get` answers: Voices out of `MAX_VOICES`.
    /// Notes are matched by key, not note id, so no overlapping notes.
    fn voice_info(&self) -> ClapVoiceInfo {
        ClapVoiceInfo {
            voice_count: self.voice_limit() as u32,
            voice_capacity: MAX_VOICES as u32,
            flags: 0,
        }
    }

    /// Any thread: if Voices no longer matches what the host was told,
    /// asks for `on_main_thread` (once) to tell it. `changed` itself is
    /// `[main-thread]`.
    fn request_voice_info_report(&self) {
        let count = self.voice_limit() as u32;
        if count != self.reported_voice_count.load(Ordering::Relaxed)
            && !self
                .voice_info_callback_pending
                .swap(true, Ordering::AcqRel)
        {
            // SAFETY: the host outlives the plugin; `[thread-safe]`.
            unsafe { request_callback(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Main thread: calls the host's `changed` if Voices moved since the
    /// host last heard.
    fn report_voice_info(&self) {
        self.voice_info_callback_pending
            .store(false, Ordering::Release);
        let count = self.voice_limit() as u32;
        if self.reported_voice_count.swap(count, Ordering::Relaxed) == count {
            return;
        }
        let ext = self.host_voice_info.load(Ordering::Relaxed);
        if !ext.is_null() {
            // SAFETY: from the host's `get_extension`, alive as long as
            // the host; this is the main thread.
            unsafe { ((*ext).changed)(self.host.load(Ordering::Relaxed)) };
        }
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT as u32;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params
            .get(id as usize)
            .map(|p| f64::from_bits(p.load(Ordering::Relaxed)))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    /// `flush` may run on the audio thread, so a Voices change is reported
    /// from `on_main_thread`.
    fn after_flush_or_load(&self) {
        self.request_voice_info_report();
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// This block's param values, copied from `Shared` at its start and
    /// updated by its own param events in order.
    p: [f64; PARAM_COUNT],
    /// The voice slots (see `VOICE_SLOTS`).
    voices: [Voice; VOICE_SLOTS],
    /// Note-ons so far, each voice's `age`; restarted by `reset`.
    notes_started: u64,
    /// The LFO -> Voice's cursor: free-running, shared by every voice.
    lfo: lfo::LfoCursor,
    /// The LFO -> Osc's shared Free cursor, read as where it was at its
    /// last rate change (`osc_lfo_base`, at frame `osc_lfo_base_frame`, at
    /// `osc_lfo_rate`) plus the frames since, counted by `osc_lfo_frames`
    /// (every rendered or slept frame), so any buffer size reads the same.
    osc_lfo_base: lfo::LfoCursor,
    osc_lfo_base_frame: u64,
    osc_lfo_rate: f64,
    osc_lfo_frames: u64,
    /// The host block's transport, and the frames of that block rendered
    /// so far (a block renders in pieces at its events).
    transport: HostTransport,
    block_offset: usize,
    /// The frames the host let the synth sleep (it returns
    /// `CLAP_PROCESS_SLEEP` once every voice is idle), which the LFO
    /// catches up on as if it had run through the sleep
    /// (`SleepGap`, from `steady_time`); a muted track or a dry bypass
    /// doesn't advance `steady_time`, so the LFO waits out those as before.
    sleep_gap: SleepGap,
    /// The LFO's value per frame of the current block.
    lfo_buf: Box<[f64]>,
    /// Per frame of the current block, the pitch ratio of the LFO's
    /// vibrato and the pitch bend, and the LFO's cutoff ratio (filled only
    /// while a voice sounds, the second only with the filter on).
    vibrato_buf: Box<[f64]>,
    filter_lfo_buf: Box<[f64]>,
    /// -1..+1, from MIDI pitch bend; channel-wide, not a param.
    pitch_bend: f64,
    /// 0..1, from MIDI CC 1; channel-wide, not a param.
    mod_wheel: f64,
    /// Draws each note's unison start phases.
    rng: XorShift64Star,
    /// Seeds each chaos generator (its own, so the unison draws above stay
    /// as they were).
    chaos_rng: XorShift64Star,
    /// The chaos generators' calibrations, from `activate` (until then no
    /// chaos generator is made, so none ever calibrates on this thread).
    calibrations: Option<&'static Calibrations>,
    /// Per oscillator, Noise's slope for its Freedom, remade only when
    /// that (or the rate) changes, and only while the oscillator is Noise.
    noise_slope: [NoiseSlope; NUM_OSC],
    /// The combs' delay lines, per voice slot (`comb::CombLines`), sized at
    /// `activate` for its rate.
    comb_lines: CombLines,
    /// The Voice Mode in force (`AudioState::follow_voice_mode`).
    voice_mode: VoiceMode,
    /// Mono and Legato: the keys held, and the one voice's slot (kept after
    /// it falls silent, so Mono can glide from where it was).
    note_stack: NoteStack,
    mono_voice: Option<usize>,
    /// Poly: the last note played, which a new voice glides from while
    /// anything sounds.
    poly_glide_from: Option<f64>,
    /// The Output Gain as a gain, slewed toward the param through
    /// `output_gain_follow` (`AudioState::apply_output_gain`).
    output_gain: f64,
    output_gain_follow: f64,
}

impl AudioState {
    fn new() -> Self {
        Self {
            sample_rate: 0.0,
            p: std::array::from_fn(|i| PARAM_SPECS[i].default),
            voices: [Voice::default(); VOICE_SLOTS],
            notes_started: 0,
            lfo: lfo::LfoCursor::default(),
            osc_lfo_base: lfo::LfoCursor::default(),
            osc_lfo_base_frame: 0,
            osc_lfo_rate: 0.0,
            osc_lfo_frames: 0,
            transport: HostTransport::default(),
            block_offset: 0,
            sleep_gap: SleepGap::default(),
            lfo_buf: vec![0.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            vibrato_buf: vec![1.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            filter_lfo_buf: vec![1.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            pitch_bend: 0.0,
            mod_wheel: 0.0,
            rng: XorShift64Star::new(UNISON_PHASE_SEED),
            chaos_rng: XorShift64Star::new(CHAOS_SEED),
            calibrations: None,
            noise_slope: [NoiseSlope::new(0.0, 44_100.0); NUM_OSC],
            comb_lines: CombLines::empty(),
            voice_mode: VoiceMode::default(),
            note_stack: NoteStack::default(),
            mono_voice: None,
            poly_glide_from: None,
            output_gain: balance::db_to_gain(balance::DEFAULT_OUTPUT_GAIN_DB),
            output_gain_follow: balance::db_to_gain(balance::DEFAULT_OUTPUT_GAIN_DB),
        }
    }

    /// Each oscillator's pitch ratio from Coarse and Fine.
    fn osc_ratio(&self, o: usize) -> f64 {
        pow2((self.p[osc_coarse(o)] + self.p[osc_fine(o)] / 100.0) / 12.0)
    }

    fn unison_count(&self, o: usize) -> usize {
        if o == UNISON_OSC {
            (self.p[PARAM_UNISON_VOICES] as i32).clamp(1, MAX_UNISON as i32) as usize
        } else {
            1
        }
    }

    fn fade_settings(&self) -> FadeSettings {
        FadeSettings {
            cutoff: self.p[PARAM_FILTER_CUTOFF],
            fade_in_ms: self.p[PARAM_FILTER_FADE_IN_TIME],
            fade_out_ms: self.p[PARAM_FILTER_FADE_OUT_TIME],
            fade_out_semitones: self.p[PARAM_FILTER_FADE_OUT_SEMITONES],
        }
    }

    /// A comb's settings, if `mode` is one.
    fn comb_settings(&self, mode: FilterMode) -> Option<CombSettings> {
        match mode {
            FilterMode::Comb { kind, twice } => Some(CombSettings::new(
                kind,
                twice,
                self.p[PARAM_FILTER_RESONANCE],
                self.sample_rate_or_default(),
            )),
            _ => None,
        }
    }

    /// The makeup gain filter `mode` takes at the current Resonance.
    fn filter_makeup(&self, mode: FilterMode) -> f64 {
        let resonance = self.p[PARAM_FILTER_RESONANCE];
        match mode {
            FilterMode::Off => 1.0,
            FilterMode::Svf(t) => balance::svf_makeup(t, filter_q(resonance)),
            FilterMode::Comb { kind, twice } => balance::comb_makeup(kind, twice, resonance),
        }
    }

    fn sample_rate_or_default(&self) -> f64 {
        if self.sample_rate > 0.0 {
            self.sample_rate
        } else {
            44_100.0
        }
    }

    fn midi(&mut self, data: [u8; 3]) {
        match data[0] & 0xF0 {
            // 14-bit pitch bend, LSB then MSB, centred at 8192.
            0xE0 => {
                let raw14 = ((data[2] as i32) << 7) | data[1] as i32;
                self.pitch_bend = (raw14 as f64 - 8192.0) / 8192.0;
            }
            // CC 1, the mod wheel; other CCs are ignored.
            0xB0 if data[1] == 1 => self.mod_wheel = data[2] as f64 / 127.0,
            _ => {}
        }
    }

    /// Back to the start-up state (StyleGuide section 11): the host resets
    /// on Stop, and the next Play must sound the same every time, with no
    /// leftover pitch bend, mod wheel or LFO position.
    fn reset(&mut self) {
        self.voices = [Voice::default(); VOICE_SLOTS];
        self.notes_started = 0;
        self.lfo = lfo::LfoCursor::default();
        self.osc_lfo_base = lfo::LfoCursor::default();
        self.osc_lfo_base_frame = 0;
        self.osc_lfo_rate = 0.0;
        self.osc_lfo_frames = 0;
        self.sleep_gap.forget();
        self.pitch_bend = 0.0;
        self.mod_wheel = 0.0;
        self.rng = XorShift64Star::new(UNISON_PHASE_SEED);
        self.chaos_rng = XorShift64Star::new(CHAOS_SEED);
        self.note_stack.clear();
        self.mono_voice = None;
        self.poly_glide_from = None;
        let output_gain = balance::db_to_gain(self.p[PARAM_OUTPUT_GAIN]);
        self.output_gain = output_gain;
        self.output_gain_follow = output_gain;
    }
}

/// The instance behind `plugin_data`. The main-thread callbacks that may
/// run alongside `process` (`params.*`) touch only `Shared`.
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let params = std::array::from_fn(|i| AtomicU64::new(PARAM_SPECS[i].default.to_bits()));
    let shared = Shared {
        params,
        host: AtomicPtr::new(host as *mut ClapHost),
        host_voice_info: AtomicPtr::new(std::ptr::null_mut()),
        reported_voice_count: AtomicU32::new(voice_limit(PARAM_SPECS[PARAM_VOICES].default) as u32),
        voice_info_callback_pending: AtomicBool::new(false),
    };
    Instance::new(host, shared, AudioState::new())
}

// clap_plugin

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

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::shared_of(plugin).query_host_voice_info();
        true
    })
}

/// Reports a Voices change (see `Shared::request_voice_info_report`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::shared_of(plugin).report_voice_info())
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        // The chaos generators' one-time calibration, here rather than on
        // the audio thread at the first chaos note.
        let calibrations = chaos_osc::prepare();
        let audio = Plugin::audio_of(plugin);
        audio.calibrations = Some(calibrations);
        audio.sample_rate = sample_rate;
        audio.sleep_gap.forget();
        // The combs' lines, here and never in `process` (up to 2 MiB at
        // 48 kHz, 4 at 96).
        audio.comb_lines = CombLines::new(VOICE_SLOTS, sample_rate);
        // Generators run at the rate they were made at: remake them. Combs
        // likewise start again on their new lines.
        for voice in &mut audio.voices {
            voice.chaos = [None; NUM_CHAOS_OSC];
            voice.comb = Default::default();
            voice.filter_kind = Default::default();
        }
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        #[cfg(test)]
        if panic_tests::PANIC_IN_PROCESS.with(|p| p.get()) {
            panic!("test-triggered panic in process");
        }
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_SLEEP: i32 = 4;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;

        for (value, param) in inst.p.iter_mut().zip(&shared.params) {
            *value = f64::from_bits(param.load(Ordering::Relaxed));
        }
        // The host let it sleep: the LFO picks up where it would be had it
        // run through the sleep (not through a mute or bypass).
        let slept = inst.sleep_gap.skipped(proc.steady_time, proc.frames_count);
        if slept > 0 {
            let sr = inst.sample_rate_or_default();
            if sr > 0.0 {
                inst.lfo.advance(inst.p[PARAM_LFO_RATE] * slept as f64 / sr);
            }
            inst.osc_lfo_frames += slept;
        }
        inst.transport = host_transport(process);
        inst.block_offset = 0;
        // Voice Mode may have moved and Voices been lowered between blocks
        // (a flush, the GUI).
        inst.follow_voice_mode();
        inst.enforce_voice_limit();
        let mut output = if proc.audio_outputs_count == 0 || proc.audio_outputs.is_null() {
            None
        } else {
            let output = &*proc.audio_outputs;
            (output.channel_count >= 2 && !output.data32.is_null()).then(|| {
                let frames = proc.frames_count as usize;
                (
                    std::slice::from_raw_parts_mut(*output.data32, frames),
                    std::slice::from_raw_parts_mut(*output.data32.add(1), frames),
                )
            })
        };
        // Events land on their own frame: the block is rendered up to each
        // one's `time` before it applies (CLAP delivers them time-ordered).
        let mut rendered = 0usize;
        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            for i in 0..(events.size)(proc.in_events) {
                let header = (events.get)(proc.in_events, i);
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                if let Some((out_l, out_r)) = output.as_mut() {
                    let at = ((*header).time as usize).clamp(rendered, out_l.len());
                    if at > rendered {
                        inst.render(&mut out_l[rendered..at], &mut out_r[rendered..at]);
                        rendered = at;
                    }
                }
                match (*header).event_type {
                    CLAP_EVENT_PARAM_VALUE => {
                        let ev = &*(header as *const ClapEventParamValue);
                        // A non-finite value (only host arithmetic can
                        // make one) is dropped, as `flush` drops it.
                        let value = inst.p.get_mut(ev.param_id as usize);
                        if let Some(value) = value.filter(|_| ev.value.is_finite()) {
                            *value = ev.value;
                            shared.set_value(ev.param_id, ev.value);
                            match ev.param_id as usize {
                                PARAM_VOICES => inst.enforce_voice_limit(),
                                PARAM_VOICE_MODE => inst.follow_voice_mode(),
                                _ => {}
                            }
                        }
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        inst.note_on(ev.key, ev.velocity);
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        inst.note_off(ev.key);
                    }
                    CLAP_EVENT_MIDI => {
                        let ev = &*(header as *const ClapEventMidi);
                        inst.midi(ev.data);
                    }
                    _ => {}
                }
            }
        }

        if let Some((out_l, out_r)) = output {
            let end = out_l.len();
            if end > rendered {
                inst.render(&mut out_l[rendered..end], &mut out_r[rendered..end]);
            }
        }
        shared.request_voice_info_report();
        // With every voice idle the output is exact silence until the next
        // note: the host may stop calling `process` until then.
        if inst.voices.iter().all(|v| v.env.is_idle()) {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_NOTE_PORTS {
            &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_VOICE_INFO {
            &VOICE_INFO_EXT as *const ClapPluginVoiceInfo as *const c_void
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
        write_c_string(&mut info.name, "Stereo Out");
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX; // CLAP_INVALID_ID: no in-place pair
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port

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
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Notes In");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

const STATE_MAGIC: u32 = 0x5452_4953; // "TRIS"
/// Bumped whenever the param list changes: a blob of another layout must
/// fail cleanly rather than land its values on the wrong params.
const STATE_VERSION: u32 = 1;

/// The generic f64 state: a host that saves only `clap.state` keeps the patch.
static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.voice-info

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        let answer = shared.voice_info();
        // The host now knows this count; a `changed` for it would be noise.
        shared
            .reported_voice_count
            .store(answer.voice_count, Ordering::Relaxed);
        *info = answer;
        true
    })
}

static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};

// Descriptor, factory, entry point

/// Still the old "TriWave" id: a saved project finds its instrument by
/// this id, so a rename must never change it.
const PLUGIN_ID: &CStr = c"com.slimphonic.triadic_synth";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Triadic Synth",
    vendor: c"Slimphonic",
    version: c"1.0.0",
    description: c"Slimphonic's built-in 3-oscillator synth: subtractive, FM/AM/RM and chaos",
    features: &[c"instrument"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod plugin_tests;

#[cfg(test)]
mod filter_tests;

#[cfg(test)]
mod voice_tests;

#[cfg(test)]
mod glide_tests;

#[cfg(test)]
mod unison_diag;

#[cfg(test)]
mod loudness_diag;

#[cfg(test)]
mod loudness_tests;

#[cfg(test)]
mod analog_tests;

#[cfg(test)]
mod lfo_tests;

#[cfg(test)]
mod filter_chaos_tests;

/// A panic inside `process` is contained by `clap_abi::guarded_process`
/// instead of aborting the host.
#[cfg(test)]
mod panic_tests {
    use std::cell::Cell;

    thread_local! {
        /// Makes `process` panic, on this thread only.
        pub(super) static PANIC_IN_PROCESS: Cell<bool> = const { Cell::new(false) };
    }
}
