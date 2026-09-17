/// The DAW's current tempo/time-signature/transport state, rebuilt fresh
/// from live engine state on every `render()` call — a plugin instrument
/// (Vital, say, syncing an LFO or arpeggiator to the host) always sees
/// up-to-date values with no separate "settings changed" notification
/// needed, since the next audio block just carries whatever is current.
#[derive(Clone, Copy)]
pub struct TransportInfo {
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub playing: bool,
    /// Song position, in beats, at the start of this block.
    pub song_pos_beats: f64,
}

/// Anything that can be plugged into a channel's instrument slot and
/// driven by MIDI note events. Implemented today by
/// `clap_host::ClapInstrument` — every instrument, bundled (Sampler,
/// TriadicSynth) or third-party, is a real CLAP plugin; there is no
/// special-cased Rust DSP module left in this app.
pub trait Instrument: Send {
    /// A note-on to apply at the start of the next rendered block.
    fn note_on(&mut self, note: u8, velocity: u8);
    fn note_off(&mut self, note: u8);
    /// Sample-accurate variants: `offset_frames` is where inside the
    /// *next* rendered block the event lands (`0..frame_count`, clamped
    /// by the implementor). `audio::mix_callback` uses these for
    /// piano-roll/sample-clip scheduling so an onset isn't quantized to
    /// the buffer size; live MIDI input goes through the plain versions
    /// (offset `0`). The defaults forward to the plain versions, so a
    /// test mock or an instrument without sub-block timing needs
    /// nothing extra.
    fn note_on_at(&mut self, note: u8, velocity: u8, offset_frames: u32) {
        let _ = offset_frames;
        self.note_on(note, velocity);
    }
    fn note_off_at(&mut self, note: u8, offset_frames: u32) {
        let _ = offset_frames;
        self.note_off(note);
    }
    /// A MIDI CC message (0..127 controller number, 0..127 value) —
    /// clip-bound automation's own MIDI-native emission
    /// (plans/D.Automation.md section 4.2) rides in alongside notes
    /// through this, not the `ParameterId`/`Parameter` machinery. A
    /// default no-op so every instrument doesn't have to implement it;
    /// `clap_host::ClapInstrument` is the one real implementor that does.
    fn control_change(&mut self, _cc: u8, _value: u8) {}
    /// A pitch-bend message, 14-bit (`0..=16383`, `8192` = center) — same
    /// reasoning as `control_change`.
    fn pitch_bend(&mut self, _value_14bit: u16) {}
    /// Renders `output.len() / out_channels` frames, *adding* into
    /// `output` (never overwriting) so it composes with anything else the
    /// track mixes in. `gain_l`/`gain_r` are the track's own gain/pan,
    /// already resolved by the mixer.
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &TransportInfo,
    );
    /// Immediately silences every voice — used by transport Stop so
    /// nothing keeps ringing (release tails included) after playback
    /// stops, while leaving the instrument ready for fresh input right
    /// away (unlike `note_off`, which lets release play out normally).
    fn reset(&mut self);
    /// Lets a caller holding only `&mut dyn Instrument` recover the
    /// concrete type when it needs a capability the shared trait doesn't
    /// have — today, downcasting to `clap_host::ClapInstrument` to load a
    /// sample into the bundled Sampler plugin.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// This instrument's own currently-reported `clap.latency`, in
    /// samples — `0` (the default) for anything that doesn't implement
    /// the extension at all. Feeds `audio::mix_callback`'s own plugin-
    /// delay-compensation pass (see that function's own doc comment);
    /// `clap_host::ClapInstrument` is the one real implementor that
    /// overrides this, delegating to its own identically-named inherent
    /// method (`clap_host.rs`'s own `latency_samples`) — a *cached*
    /// read, never a live call into the plugin (see
    /// `refresh_latency_cache`).
    fn latency_samples(&self) -> u32 {
        0
    }
    /// Refreshes whatever `latency_samples` reads — see
    /// `effects::Effect::refresh_latency_cache`'s own doc comment for
    /// why this must only ever be called from the main thread, and by
    /// whom.
    fn refresh_latency_cache(&self) {}
    /// This instrument's own parameters, as `effects::ParamCell`s — the
    /// same `value`/`user_controlled` cells its GUI-facing `EffectControl`
    /// list already exposes (`clap_host::ClapInstrument`/`vst3_host::
    /// Vst3Instrument` both build theirs from the exact same
    /// `EffectControl::cell()` at load time), reachable here too because
    /// `audio::mix_callback`'s automation-evaluation pass only ever has
    /// `&dyn Instrument` for a track's own instrument slot — unlike an
    /// effect-chain slot, which it reaches directly via `EffectSlot::
    /// controls` and so never needs this trait method for. `&[]` default:
    /// only the two real implementors above have parameters to automate
    /// at all.
    fn param_cells(&self) -> &[crate::effects::ParamCell] {
        &[]
    }
}
