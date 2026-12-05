//! A format-agnostic insert-effect chain: up to `MAX_CHAIN_LEN` plugins
//! in series. The chain only calls `Effect::process`, so LADSPA, CLAP and
//! VST3 slots share one shape.

use crate::lock::{AudioMutex, LockIgnorePoison, WouldBlock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// `SlotSource` sentinel for "none". An atomic (read every block by
/// the audio thread); real ids start at 0.
pub const NO_SOURCE: u64 = u64::MAX;

/// One of a slot's inputs taken from another track: the one the user CHOSE
/// and the one IN EFFECT, which differ when the pick cannot be honoured (it
/// would close a loop). The slot has one per kind of input
/// (`EffectSlot::sidechain`, `EffectSlot::midi`); the helpers here are the
/// part they share, the per-kind extras live on `EffectSlot`.
pub struct SlotSource {
    /// What the user picked: GUI-thread state, saved and undone, never read by the audio
    /// thread. An atomic only because the slot is shared through an `Arc` and written
    /// through `&self`.
    chosen: AtomicU64,
    /// The source track's id in effect, or `NO_SOURCE`. Read every block; written only by
    /// `EffectSlot::publish_sources`.
    id: AtomicU64,
}

impl SlotSource {
    pub fn new() -> Self {
        SlotSource {
            chosen: AtomicU64::new(NO_SOURCE),
            id: AtomicU64::new(NO_SOURCE),
        }
    }

    /// The source in effect (what the audio thread hears).
    pub fn get(&self) -> Option<u64> {
        let id = self.id.load(Ordering::Relaxed);
        (id != NO_SOURCE).then_some(id)
    }

    /// The source the user chose, in effect or not.
    pub fn chosen(&self) -> Option<u64> {
        let id = self.chosen.load(Ordering::Relaxed);
        (id != NO_SOURCE).then_some(id)
    }

    fn choose(&self, id: Option<u64>) {
        self.chosen
            .store(id.unwrap_or(NO_SOURCE), Ordering::Relaxed);
    }

    fn set_in_effect(&self, id: Option<u64>) {
        self.id.store(id.unwrap_or(NO_SOURCE), Ordering::Relaxed);
    }

    /// For a track about to be deleted, or a pick a rule withdraws: clears the choice if it
    /// is that track. Whether it did.
    pub fn clear_chosen_if(&self, track_id: u64) -> bool {
        if self.chosen() != Some(track_id) {
            return false;
        }
        self.choose(None);
        true
    }

    /// The raw choice, for the dirty fingerprint.
    pub fn fingerprint(&self) -> u64 {
        self.chosen.load(Ordering::Relaxed)
    }
}

/// Which of a slot's inputs from another track: the sidechain audio or the
/// notes of a plugin with a note port.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlotInput {
    Sidechain,
    Midi,
}

/// What a chain's slots are, whatever the plugin's format: decided by the
/// chain a slot is loaded onto (`EffectChain::role`), and handed to the
/// format's load, which sets the plugin up for it (VST3 switches its event
/// output on for `Midi`; CLAP and LADSPA load the same either way). A
/// sandboxed slot's load request carries it to the host child.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EffectRole {
    /// A track's or Master's audio effect chain.
    #[default]
    Audio,
    /// A track's MIDI effects chain: the plugin's notes are what counts;
    /// it may have no audio output, and has no sidechain or MIDI source.
    Midi,
}

impl Default for SlotSource {
    fn default() -> Self {
        Self::new()
    }
}

/// The convention a bundled plugin uses to follow the wrapper's Sidechain
/// dropdown: a hidden, stepped param by this name, which
/// `EffectSlot::set_sidechain_source` sets to 1 with a source and 0
/// without. The host feeds the sidechain port silence when no source is
/// chosen, so the plugin could not tell otherwise (the Compressor).
pub const SIDECHAIN_FOLLOWS_SOURCE_PARAM: &str = "Sidechain";

use crate::atomic_value::AtomicF32;
use crate::audio::latency_line::LatencyLine;
use crate::plugin_source::{PluginFacts, PluginSource};
use crate::taper::Taper;

/// A bundled effect with its own dedicated panel. Adding one means a new
/// variant here plus its arms in `ui/effects_ui.rs`'s exhaustive matches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BundledEffectKind {
    ParametricEq,
    Delay,
    Reverb,
    Gate,
    Compressor,
    Limiter,
    Wummsgeber,
    Saturation,
    TransientShaper,
    Chorus,
    StereoImager,
    /// The one MIDI effect here: no audio, so no tap and no wet/dry.
    Arpeggiatore,
    /// Pitch correction (Zuiver pitch-correct): a note input, no analyzer.
    Zuiver,
    /// Slim Meter Bridge: the song against a reference, measured on the GUI side.
    MeterBridge,
}

impl BundledEffectKind {
    pub const ALL: [Self; 14] = [
        Self::ParametricEq,
        Self::Delay,
        Self::Reverb,
        Self::Gate,
        Self::Compressor,
        Self::Limiter,
        Self::Wummsgeber,
        Self::Saturation,
        Self::TransientShaper,
        Self::Chorus,
        Self::StereoImager,
        Self::Arpeggiatore,
        Self::Zuiver,
        Self::MeterBridge,
    ];

    pub fn plugin_id(self) -> &'static str {
        match self {
            Self::ParametricEq => crate::BUNDLED_PARAMETRIC_EQ_ID,
            Self::Delay => crate::BUNDLED_DELAY_ID,
            Self::Reverb => crate::BUNDLED_REVERB_ID,
            Self::Gate => crate::BUNDLED_GATE_ID,
            Self::Compressor => crate::BUNDLED_COMPRESSOR_ID,
            Self::Limiter => crate::BUNDLED_LIMITER_ID,
            Self::Wummsgeber => crate::BUNDLED_WUMMSGEBER_ID,
            Self::Saturation => crate::BUNDLED_SATURATION_ID,
            Self::TransientShaper => crate::BUNDLED_TRANSIENT_SHAPER_ID,
            Self::Chorus => crate::BUNDLED_CHORUS_ID,
            Self::StereoImager => crate::BUNDLED_STEREO_IMAGER_ID,
            Self::Arpeggiatore => crate::BUNDLED_ARPEGGIATORE_ID,
            Self::Zuiver => crate::BUNDLED_ZUIVER_ID,
            Self::MeterBridge => crate::BUNDLED_METER_BRIDGE_ID,
        }
    }

    pub fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.plugin_id() == plugin_id)
    }

    /// The spectrum tap a panel's analyzer or waveform overlay reads, if it
    /// has one: only those pay for it. The Limiter's loudness line and the
    /// EQ's analyzer read both channels; the Wummsgeber also draws the
    /// sidechain signal the slot is fed.
    pub fn spectrum_tap_layout(self) -> Option<TapLayout> {
        match self {
            Self::ParametricEq | Self::Limiter | Self::StereoImager => Some(TapLayout::Stereo),
            Self::Wummsgeber => Some(TapLayout::Sidechain),
            Self::MeterBridge => Some(TapLayout::StereoPair),
            Self::Gate | Self::Compressor | Self::Saturation | Self::TransientShaper => {
                Some(TapLayout::Mono)
            }
            // The Arpeggiatore's audio is silence: nothing to analyse; Zuiver's panel shows notes.
            Self::Delay | Self::Reverb | Self::Chorus | Self::Arpeggiatore | Self::Zuiver => None,
        }
    }
}

/// Bounded: a long chain adds up in CPU/latency; 12 is generous.
pub const MAX_CHAIN_LEN: usize = 12;

/// Upper bound on frames per callback; plugin scratch buffers are
/// allocated once at this size.
pub const MAX_BLOCK_FRAMES: usize = 8192;

/// One plugin's audio-thread side: processes an interleaved buffer in
/// place. The chain calls `set_transport` then `process` once per block.
pub trait Effect: Send {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32);
    /// `process` plus a sidechain signal (another track's output, resolved
    /// by `mix_callback` from `EffectSlot::sidechain_source`); `None` when
    /// nothing is connected. The default ignores it.
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        sample_rate: u32,
    ) {
        let _ = sidechain;
        self.process(buffer, channels, sample_rate);
    }
    /// Called once per block before `process` with the transport state and
    /// absolute sample position. Default no-op; `ClapEffect` forwards it as
    /// the CLAP transport event.
    fn set_transport(
        &mut self,
        _transport: &crate::instrument::TransportInfo,
        _playhead_samples: u64,
    ) {
    }
    /// Called before `process` in a block where the slot takes notes from
    /// another track (`EffectSlot::midi`), with what falls due in it,
    /// offsets relative to the block's start, in time order, aligned with
    /// the audio (`note_input`). Default: ignored. A plugin with a note
    /// port converts them and sends them with the block.
    fn set_notes(&mut self, _notes: &[crate::note_log::TapEvent]) {}
    /// Audio thread, after `process`: appends to `out` the notes that call
    /// produced (a plugin with a note output: an arpeggiator), offsets
    /// relative to its block, in time order, and empties the slot's own list.
    /// Default: no notes.
    fn take_notes(&mut self, _out: &mut crate::note_log::NoteList) {}
    /// Whether `take_notes` can hand anything back: the plugin declares a
    /// note output. A track's MIDI effects stage passes the notes of a slot
    /// without one through unchanged.
    fn has_note_output(&self) -> bool {
        false
    }
    /// Downcast to the concrete type for format-specific calls.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// Audio thread, in a block where `process` isn't called (a bypassed
    /// slot, a muted track): hands the plugin every pending param change
    /// without processing (CLAP `params.flush`, VST3 a zero-sample
    /// `process`), so it follows edits and automation while skipped, and
    /// acknowledges a save waiting on them (see `clap_host::
    /// ClapMainThread::await_param_delivery`).
    fn deliver_pending_params(&mut self) {}
    /// Main thread standing in for the audio thread (`audio_role`), while
    /// no stream renders the plugin: delivers every pending param change
    /// the way `deliver_pending_params` does, so a save with no stream
    /// running reads the state the host's controls show.
    fn flush_params_offline(&mut self) {}
    /// Main thread, while no stream renders anything (a sample-rate
    /// change): re-activates the plugin at `sample_rate`. `false` if it
    /// refused; it then processes as a pass-through until the next
    /// successful one.
    fn reactivate(&mut self, _sample_rate: u32) -> bool {
        true
    }
    /// Audio thread: clears the plugin's state (delay lines, reverb
    /// tails, envelopes) so it stops sounding at once; the top bar's Stop
    /// (`EffectChain::apply_panic`). Default no-op (LADSPA has no reset).
    fn reset(&mut self) {}
}

/// An `Effect` that does nothing: what a panel probe or a test builds an
/// `EffectSlot` around when no real plugin is needed.
pub(crate) struct NoopEffect;

impl Effect for NoopEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A control's range, default and knob taper, shared by every clone of
/// the control so a change (a LADSPA port scaled by the sample rate,
/// after a rate change) reaches every panel and the automation pass at
/// once.
pub struct ControlRange {
    min: AtomicF32,
    max: AtomicF32,
    default: AtomicF32,
    /// `Taper::to_bits`, or `TAPER_UNSET` until a panel's format or a
    /// knob declared it (`ui::seed_control_tapers`, `declare_knob_taper`).
    taper: AtomicU8,
}

const TAPER_UNSET: u8 = u8::MAX;

impl ControlRange {
    fn new(min: f32, max: f32, default: f32) -> Self {
        Self {
            min: AtomicF32::new(min),
            max: AtomicF32::new(max),
            default: AtomicF32::new(default),
            taper: AtomicU8::new(TAPER_UNSET),
        }
    }

    /// How the knob's travel maps onto the value; linear until declared.
    pub fn taper(&self) -> Taper {
        self.declared_taper().unwrap_or_default()
    }

    /// `None` until a panel or a knob declared the taper.
    pub fn declared_taper(&self) -> Option<Taper> {
        Taper::from_bits(self.taper.load(Ordering::Relaxed))
    }

    /// Main thread.
    pub fn set_taper(&self, taper: Taper) {
        self.taper.store(taper.to_bits(), Ordering::Relaxed);
    }

    /// `value_percent` (0..100 of the knob's travel) to the value.
    pub(crate) fn value_at_percent(&self, value_percent: f32) -> f32 {
        self.taper()
            .value_at(value_percent / 100.0, self.min(), self.max())
    }

    /// The knob position (0..100 of its travel) of `value`: `value_at_percent`'s inverse.
    pub(crate) fn percent_of_value(&self, value: f32) -> f32 {
        self.taper().position_of(value, self.min(), self.max()) * 100.0
    }

    pub fn min(&self) -> f32 {
        self.min.get()
    }

    pub fn max(&self) -> f32 {
        self.max.get()
    }

    pub fn default(&self) -> f32 {
        self.default.get()
    }

    /// Main thread. A reader racing it can see old and new bounds mixed
    /// for one read, which at worst maps one value into a stale range.
    pub fn set(&self, min: f32, max: f32, default: f32) {
        self.min.set(min);
        self.max.set(max);
        self.default.set(default);
    }
}

/// The control named `name`, if `controls` has one: how a panel finds
/// its plugin's params.
pub(crate) fn find_control<'a>(
    controls: &'a [EffectControl],
    name: &str,
) -> Option<&'a EffectControl> {
    controls.iter().find(|c| c.has_name(name))
}

/// What a plugin declares about a parameter beyond its range, as a small
/// bitfield: the generic panel picks its widget from it and the
/// automation target list leaves out what automation can't drive.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ControlFlags(u8);

impl ControlFlags {
    const HIDDEN: u8 = 1;
    const READ_ONLY: u8 = 1 << 1;
    const BYPASS: u8 = 1 << 2;
    const PERIODIC: u8 = 1 << 3;
    const STEPPED: u8 = 1 << 4;
    const ENUM: u8 = 1 << 5;
    const AUTOMATABLE: u8 = 1 << 6;

    /// A plain automatable control: what the DAW's own and LADSPA controls are.
    pub const DEFAULT: Self = Self(Self::AUTOMATABLE);

    /// From a `clap_param_info.flags` word.
    pub fn from_clap(flags: u32) -> Self {
        use clap_abi::*;
        let table = [
            (CLAP_PARAM_IS_HIDDEN, Self::HIDDEN),
            (CLAP_PARAM_IS_READONLY, Self::READ_ONLY),
            (CLAP_PARAM_IS_BYPASS, Self::BYPASS),
            (CLAP_PARAM_IS_PERIODIC, Self::PERIODIC),
            (CLAP_PARAM_IS_STEPPED, Self::STEPPED),
            (CLAP_PARAM_IS_ENUM, Self::ENUM),
            (CLAP_PARAM_IS_AUTOMATABLE, Self::AUTOMATABLE),
        ];
        Self(
            table
                .iter()
                .filter(|(clap, _)| flags & clap != 0)
                .fold(0, |acc, (_, own)| acc | own),
        )
    }

    /// From a VST3 `ParameterInfo`'s flags and step count: a step count
    /// makes it stepped (1 is a toggle), `kIsList` an enum, and a program
    /// change is hidden (it switches presets, not a sound). The step count
    /// itself goes in `ControlMeta::step_count`.
    pub fn from_vst3(flags: i32, step_count: i32) -> Self {
        use vst3_abi::*;
        let table = [
            (PARAM_IS_HIDDEN | PARAM_IS_PROGRAM_CHANGE, Self::HIDDEN),
            (PARAM_IS_READ_ONLY, Self::READ_ONLY),
            (PARAM_IS_BYPASS, Self::BYPASS),
            (PARAM_IS_WRAP_AROUND, Self::PERIODIC),
            (PARAM_IS_LIST, Self::ENUM | Self::STEPPED),
            (PARAM_CAN_AUTOMATE, Self::AUTOMATABLE),
        ];
        let own = table
            .iter()
            .filter(|(vst, _)| flags & vst != 0)
            .fold(0, |acc, (_, own)| acc | own);
        Self(own | if step_count > 0 { Self::STEPPED } else { 0 })
    }

    pub fn hidden(self) -> bool {
        self.0 & Self::HIDDEN != 0
    }
    /// These flags, hidden as well (a host decision the plugin didn't
    /// declare, such as VST3 MIDI proxies).
    pub fn with_hidden(self) -> Self {
        Self(self.0 | Self::HIDDEN)
    }
    pub fn read_only(self) -> bool {
        self.0 & Self::READ_ONLY != 0
    }
    pub fn bypass(self) -> bool {
        self.0 & Self::BYPASS != 0
    }
    /// Declared but nothing draws it differently yet.
    #[cfg(test)]
    pub fn periodic(self) -> bool {
        self.0 & Self::PERIODIC != 0
    }
    pub fn stepped(self) -> bool {
        self.0 & Self::STEPPED != 0
    }
    pub fn is_enum(self) -> bool {
        self.0 & Self::ENUM != 0
    }
    pub fn automatable(self) -> bool {
        self.0 & Self::AUTOMATABLE != 0
    }
}

/// A control's declared metadata. A control's position in its list is its
/// identity whatever these say (hiding, grouping or renaming never
/// renumbers).
#[derive(Clone, Debug)]
pub struct ControlMeta {
    /// The plugin's `module` path ("Osc/Filter"); empty when it has none.
    pub module: Arc<str>,
    pub flags: ControlFlags,
    /// How many steps a stepped control's range is cut into (a VST3
    /// `stepCount` over its normalized 0..1: 1 is a toggle, n gives n + 1
    /// values); 0 for whole-number steps of the range (CLAP's stepped
    /// params) or a continuous control.
    pub step_count: u32,
}

impl Default for ControlMeta {
    fn default() -> Self {
        Self {
            module: Arc::from(""),
            flags: ControlFlags::DEFAULT,
            step_count: 0,
        }
    }
}

impl ControlMeta {
    /// A stepped control's step over `min..max`: the range cut into
    /// `step_count` steps, else whole numbers.
    pub fn step_size(&self, min: f32, max: f32) -> f32 {
        if self.step_count > 0 {
            (max - min) / self.step_count as f32
        } else {
            1.0
        }
    }
}

/// A control's name and metadata, shared by every clone of the control
/// like `ControlRange`, so a plugin's `RESCAN_INFO` rename reaches every
/// panel and target list. GUI-thread data: the audio thread never reads
/// it, so plain locks are fine.
pub struct ControlInfo {
    name: Mutex<Arc<str>>,
    meta: Mutex<ControlMeta>,
}

/// Bumped whenever any control is made or has its name, metadata or range replaced, so a
/// panel can memoize what it works out from a whole control list (which control a header
/// promotes, the knob formats, the module grouping) and redo it only after a change: a
/// plugin's parameter rescan, a plugin swap or a new slot. Per thread in a test build, so
/// the tests running side by side do not invalidate each other's memo.
#[cfg(not(test))]
static CONTROL_INFO_GENERATION: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    static CONTROL_INFO_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn control_info_generation() -> u64 {
    #[cfg(not(test))]
    return CONTROL_INFO_GENERATION.load(Ordering::Relaxed);
    #[cfg(test)]
    CONTROL_INFO_GENERATION.with(|g| g.get())
}

fn bump_control_info_generation() {
    #[cfg(not(test))]
    CONTROL_INFO_GENERATION.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    CONTROL_INFO_GENERATION.with(|g| g.set(g.get() + 1));
}

impl ControlInfo {
    fn new(name: &str) -> Self {
        bump_control_info_generation();
        Self {
            name: Mutex::new(Arc::from(name)),
            meta: Mutex::new(ControlMeta::default()),
        }
    }
}

/// One editable parameter, shared lock-free between the GUI and the
/// plugin's processor. `Clone` shares the same live cells.
#[derive(Clone)]
pub struct EffectControl {
    /// Name and metadata; see `name()`, `meta()`.
    pub info: Arc<ControlInfo>,
    pub value: Arc<AtomicF32>,
    /// Range and declared default (double-click reset); see `min`,
    /// `max`, `default`.
    pub range: Arc<ControlRange>,
    /// Set while the user drags a widget bound to this control (or a
    /// VST3 editor holds a begin/endEdit gesture); automation skips the
    /// parameter while set.
    pub user_controlled: Arc<AtomicBool>,
    /// Counts `user_controlled` edges: odd while a gesture is open, +1 at
    /// every open and close. The audio half reads this one atomic to see
    /// the edges, including a gesture opened and closed between two
    /// blocks, which the flag alone would miss (`ParamMirror::queue_pending`).
    pub gesture_seq: Arc<AtomicU32>,
    /// The `automation_override` epoch the user last touched this control
    /// in (`NOT_OVERRIDDEN` if never): automation also skips it for the
    /// rest of that pass, so a value the user left stays put until the
    /// song loops, stops or starts again.
    pub override_epoch: Arc<AtomicU64>,
    /// Whether a controller link drives this control (`app_midi_links`),
    /// set by the link list so a panel's knob, which knows only its
    /// control, can show it.
    pub linked: Arc<AtomicBool>,
    /// What an Add or Multiply automation lane makes of this control in the current block
    /// (`HeardSlot`); `value` stays the base the user owns.
    pub heard: crate::atomic_value::HeardSlot,
    /// The format's own id of this parameter, fixed for the life of the instance (CLAP
    /// `clap_id`, VST3 `ParamID`, LADSPA port index); `None` for the app's own controls
    /// (a strip's Volume, Pan). See `index_of_stable_id`.
    pub stable_id: Option<u32>,
}

/// The control with this stable id; the first of two that share one (a buggy plugin).
/// A short scan: control lists are a few hundred long and the lookup runs on load.
pub fn index_of_stable_id(controls: &[EffectControl], id: u32) -> Option<usize> {
    controls.iter().position(|c| c.stable_id == Some(id))
}

/// The stable id of the control at `index`.
pub fn stable_id_at(controls: &[EffectControl], index: usize) -> Option<u32> {
    controls.get(index)?.stable_id
}

impl EffectControl {
    pub fn new(name: String, value: Arc<AtomicF32>, min: f32, max: f32, default: f32) -> Self {
        Self {
            info: Arc::new(ControlInfo::new(&name)),
            value,
            range: Arc::new(ControlRange::new(min, max, default)),
            user_controlled: Arc::new(AtomicBool::new(false)),
            gesture_seq: Arc::new(AtomicU32::new(0)),
            override_epoch: Arc::new(AtomicU64::new(crate::automation_override::NOT_OVERRIDDEN)),
            linked: Arc::new(AtomicBool::new(false)),
            heard: Default::default(),
            stable_id: None,
        }
    }

    pub fn with_stable_id(mut self, id: Option<u32>) -> Self {
        self.stable_id = id;
        self
    }

    pub fn with_meta(self, meta: ControlMeta) -> Self {
        self.set_meta(meta);
        self
    }

    /// Main thread; every clone sees it.
    pub fn set_meta(&self, meta: ControlMeta) {
        *self.info.meta.lock_ignore_poison() = meta;
        bump_control_info_generation();
    }

    /// A plugin's `RESCAN_INFO`: the name, metadata and range as it now
    /// declares them. Main thread; every clone sees it.
    pub fn set_info(&self, name: &str, meta: ControlMeta, min: f32, max: f32, default: f32) {
        *self.info.name.lock_ignore_poison() = Arc::from(name);
        self.range.set(min, max, default);
        self.set_meta(meta);
    }

    /// The plugin cleared this parameter's automation: the user's claim on
    /// it for this pass ends too.
    pub fn clear_automation_override(&self) {
        self.override_epoch.store(
            crate::automation_override::NOT_OVERRIDDEN,
            Ordering::Relaxed,
        );
    }

    /// A cheap clone of the current name (a rename reaches every clone).
    pub fn name(&self) -> Arc<str> {
        self.info.name.lock_ignore_poison().clone()
    }

    pub fn has_name(&self, name: &str) -> bool {
        **self.info.name.lock_ignore_poison() == *name
    }

    pub fn meta(&self) -> ControlMeta {
        self.info.meta.lock_ignore_poison().clone()
    }

    pub fn flags(&self) -> ControlFlags {
        self.info.meta.lock_ignore_poison().flags
    }

    pub fn min(&self) -> f32 {
        self.range.min()
    }

    pub fn max(&self) -> f32 {
        self.range.max()
    }

    /// The plugin's declared default (double-click reset).
    pub fn default(&self) -> f32 {
        self.range.default()
    }

    /// A two-state control (a plugin's bypass) read as on: past the middle
    /// of its range. Lock-free, so the audio thread may ask too.
    pub fn is_on(&self) -> bool {
        self.value.get() > (self.range.min() + self.range.max()) * 0.5
    }

    /// `is_on` as the audio path hears it in block `serial` (an adjustment lane may
    /// have moved it); `is_on` itself stays the base the GUI toggles.
    pub fn delivered_is_on(&self, serial: u64) -> bool {
        self.delivered_value(serial) > (self.range.min() + self.range.max()) * 0.5
    }

    /// The value the audio path hands the plugin or the mix in block `serial`: the heard
    /// value if an adjustment lane stamped one, else `value`. Every audio-side reader goes
    /// through this (or `HeardSlot::delivered` for a bare atomic).
    pub fn delivered_value(&self, serial: u64) -> f32 {
        self.heard.delivered(&self.value, serial)
    }

    /// The one read for drawing: the heard value while an adjustment lane moves the control
    /// (as of the GUI's clock, `atomic_value::shown_block`), else the base. Edits keep
    /// starting from `value`.
    pub fn shown_value(&self) -> f32 {
        self.heard
            .delivered_near(&self.value, crate::atomic_value::shown_block())
    }

    /// The set value moved by what a drag moved the drawn one (`shown` to `new`), clamped to the
    /// range: how a picture drawn from `shown_value` edits the base. `new` itself when nothing
    /// is heard (`shown` is the base), so a plain drag is exact.
    pub fn rebased(&self, shown: f32, new: f32) -> f32 {
        let base = self.value.get();
        if base == shown {
            return new;
        }
        (base + (new - shown)).clamp(self.min(), self.max())
    }

    /// Whether an adjustment lane is moving the control right now: a window showing it
    /// keeps repainting while this holds.
    pub fn is_adjusted(&self) -> bool {
        self.heard.adjusted_near(crate::atomic_value::shown_block())
    }

    /// The smallest difference a read-back of the plugin's own value counts as a change
    /// (`NativeGui::adopt_param_value`'s `epsilon`).
    pub fn change_epsilon(&self) -> f32 {
        ((self.max() - self.min()).abs() * 1e-4).max(1e-6)
    }

    /// The value a two-state control holds when `on` (`is_on`).
    pub fn on_value(&self, on: bool) -> f32 {
        if on {
            self.max()
        } else {
            self.min()
        }
    }

    pub fn set_linked(&self, linked: bool) {
        self.linked.store(linked, Ordering::Relaxed);
    }

    pub fn is_linked(&self) -> bool {
        self.linked.load(Ordering::Relaxed)
    }

    pub fn is_user_controlled(&self) -> bool {
        self.user_controlled.load(Ordering::Acquire)
    }

    /// Both edges latch the override: a drag held across a loop wrap
    /// still owns the parameter for the new pass after release.
    pub fn set_user_controlled(&self, controlled: bool) {
        self.latch_automation_override();
        // Main thread only (one writer), so load-then-store can't race.
        let seq = self.gesture_seq.load(Ordering::Relaxed);
        if (seq % 2 == 1) != controlled {
            self.gesture_seq
                .store(seq.wrapping_add(1), Ordering::Release);
            // A gesture edge is news for the plugin even if no value moves.
            self.value.mark_dirty();
        }
        // Release, after the latch: an automation pass that sees the drag
        // over also sees the release's latch, so it can't write one value
        // over the user's in between.
        self.user_controlled.store(controlled, Ordering::Release);
    }

    /// The user changed this control (a widget edit, a plugin's own GUI):
    /// automation leaves it alone for the rest of the current pass.
    pub fn latch_automation_override(&self) {
        self.override_epoch
            .store(crate::automation_override::current(), Ordering::Relaxed);
    }

    /// Latches the override for a user edit that `write` (a compare-
    /// exchange) may still decline: latched first, so an automation pass
    /// can't land between the write and the latch, and put back if `write`
    /// declines. Main thread only, like every latch.
    pub fn latched_for<T>(&self, write: impl FnOnce() -> Option<T>) -> Option<T> {
        let previous = self
            .override_epoch
            .swap(crate::automation_override::current(), Ordering::Relaxed);
        let written = write();
        if written.is_none() {
            self.override_epoch.store(previous, Ordering::Relaxed);
        }
        written
    }

    /// Whether automation currently leaves this control alone: a drag in
    /// progress, or a touch earlier in this pass.
    pub fn is_automation_overridden(&self) -> bool {
        automation_overridden(&self.user_controlled, &self.override_epoch)
    }

    /// Writes the value at `value_percent` (0..100) of the knob's travel
    /// (`ControlRange::taper`), unless the user has taken the parameter
    /// over (`is_automation_overridden`). An automation curve moves the
    /// knob, not the value: a straight ramp on a frequency knob sweeps
    /// equal octaves per beat.
    #[cfg(test)]
    pub fn apply_automated_percent(&self, value_percent: f32) {
        if !self.is_automation_overridden() {
            self.value.set(self.range.value_at_percent(value_percent));
        }
    }

    /// The live-value and manual-override cells with their range — what
    /// the automation pass needs to write through `&dyn Instrument`.
    pub fn cell(&self) -> ParamCell {
        ParamCell {
            value: self.value.clone(),
            user_controlled: self.user_controlled.clone(),
            override_epoch: self.override_epoch.clone(),
            range: self.range.clone(),
            heard: self.heard.clone(),
        }
    }
}

/// See `EffectControl::is_automation_overridden`.
pub(crate) fn automation_overridden(
    user_controlled: &AtomicBool,
    override_epoch: &AtomicU64,
) -> bool {
    user_controlled.load(Ordering::Acquire)
        || crate::automation_override::is_current(override_epoch.load(Ordering::Relaxed))
}

/// See `EffectControl::cell`.
pub struct ParamCell {
    pub value: Arc<AtomicF32>,
    pub user_controlled: Arc<AtomicBool>,
    pub override_epoch: Arc<AtomicU64>,
    pub range: Arc<ControlRange>,
    pub heard: crate::atomic_value::HeardSlot,
}

impl ParamCell {
    /// See `EffectControl::apply_automated_percent`.
    #[cfg(test)]
    pub fn apply_automated_percent(&self, value_percent: f32) {
        if !automation_overridden(&self.user_controlled, &self.override_epoch) {
            self.value.set(self.range.value_at_percent(value_percent));
        }
    }
}

/// One loaded plugin in a chain slot, shared by the GUI and the audio
/// thread (which `try_lock`s `processor`).
pub struct EffectSlot {
    pub id: u64,
    pub display_name: String,
    /// See `PluginSource`.
    pub source: PluginSource,
    /// The slot's own (dry) bypass, for a plugin without a bypass param of
    /// its own; see `is_bypassed`.
    bypassed: AtomicBool,
    /// The index of the plugin's own bypass param (`own_bypass`), or
    /// `NO_OWN_BYPASS`. Read by the audio thread every block.
    own_bypass: AtomicUsize,
    /// Whether this slot's parameter-editor OS window is currently open.
    pub show_editor: AtomicBool,
    /// A control's index is its identity everywhere (`ParameterId::PluginParam`,
    /// `ParamMirror`, the plugin's own param ids): hiding, grouping or renaming
    /// controls must never renumber them.
    pub controls: Vec<EffectControl>,
    pub processor: AudioMutex<Box<dyn Effect>>,
    /// Pre/post spectrum taps for a panel that draws an analyzer (the
    /// Parametric EQ).
    pub spectrum_tap: Option<Arc<SpectrumTap>>,
    /// This slot's Native/Generic tab (`None` = the plugin's default).
    /// GUI-thread only.
    pub wrapper_tab: Mutex<Option<crate::WrapperTab>>,
    /// The Native tab's embedded companion window, if open. GUI-thread only.
    pub embedded_gui: Mutex<Option<crate::embedded_gui::EmbeddedPluginGui>>,
    /// `ui_time` since when that GUI has been hidden; see
    /// `Track::gui_hidden_since`. GUI-thread only.
    pub gui_hidden_since: Mutex<Option<f64>>,
    /// The editor window's own undo of this slot's parameters. GUI-thread
    /// only.
    pub param_undo: Mutex<crate::param_undo::ParamUndo>,
    /// This slot's highest per-block CPU load since the GUI last took it
    /// (`fetch_max` here, `swap(0.0)` there), percent of the block's
    /// budget; smoothed display-side. A bypassed slot writes nothing, so
    /// it reads 0.
    pub cpu_load: AtomicF32,
    /// The track whose output feeds this slot's sidechain (the cleared flag
    /// drives the sidechain dropdown's warning badge).
    pub sidechain: SlotSource,
    /// The track whose notes this slot receives (a plugin with a note
    /// port); it must also route to the slot's owner.
    pub midi: SlotSource,
    /// Bumped whenever the MIDI pick is set; the audio thread notices a
    /// change of source (or a re-pick of the same one) by it.
    pub midi_epoch: std::sync::atomic::AtomicU32,
    /// The slot's notes in flight (the delay queue and the held notes),
    /// made with the first MIDI pick. The audio thread `try_lock`s it; the
    /// GUI takes a blocking lock only in `set_midi_source`, to create it.
    pub note_input: Mutex<Option<Box<crate::note_input::NoteInput>>>,
    /// The audio thread's last word on whether `note_input` still has
    /// notes to end, so a slot without a pick and without notes in flight
    /// is not even looked at.
    pub note_input_busy: AtomicBool,
    /// Bumped by every restart cycle the plugin went through (and a re-activation): its
    /// held notes are gone, which a MIDI effects stage reads in `EffectChain::note_shape`.
    restarts: AtomicU32,
    /// Meter/recorder values the audio thread publishes after each
    /// `process()` — the GUI reads these instead of locking `processor`
    /// every frame (see `plugin_readouts`).
    pub readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// What the plugin's output is checked with after each `process()`.
    pub audio_guard: crate::plugin_readouts::AudioGuard,
    /// Fixed capabilities of the hosted plugin, read once at
    /// construction so per-frame GUI code never locks `processor` for
    /// them. All `false` for a non-CLAP processor. The sidechain port
    /// follows a CLAP restart that changes the plugin's ports
    /// (`service_restart`), so it is an atomic.
    pub has_sidechain_port: AtomicBool,
    /// Whether the plugin has a note input (the wrapper bar's "MIDI in"
    /// dropdown); follows a restart like `has_sidechain_port`. Never true
    /// for LADSPA.
    pub has_note_port: AtomicBool,
    // kept for a future Browser preset drop (Bram, 2026-10-18)
    #[allow(dead_code)]
    pub loads_files: bool,
    pub context_menu_supported: bool,
    /// The plugin's main-thread half and the calls that reach it.
    pub host: crate::plugin_host::PluginHost,
    /// The plugin's latency in samples, which the audio thread sums
    /// without locking `processor`. Set before the slot can be published
    /// and refreshed through `host` (`refresh_latency`).
    pub latency: AtomicU32,
    /// The slot's input kept `latency` frames, so a dry slot plays on as late as the
    /// plugin did (`store_latency` sizes it; `None` while the latency is 0). Audio thread:
    /// `try_lock`ed for the whole slot visit; the GUI locks it only to swap in a new one.
    latency_line: Mutex<Option<LatencyLine>>,
    /// Set by a MIDI chain's `edit`: the slot's notes are not audio, so it keeps no line.
    in_midi_chain: AtomicBool,
    /// Delays this slot's sidechain tap to line up with the slot's own
    /// audio (see `EffectChain::process`). Sized when a source is chosen,
    /// so the audio thread never allocates. The audio thread `try_lock`s it;
    /// the GUI takes a blocking lock only in `set_sidechain_source`, to
    /// replace it with a fresh delay.
    sidechain_delay: Mutex<Option<crate::audio::stereo_delay::StereoDelay>>,
    /// Set when the plugin was not found or failed to start: the slot is a
    /// pass-through (`NoopEffect`, no controls, latency 0) that keeps the
    /// plugin's identity and saved state for the next save and undo.
    pub missing: Option<Arc<crate::missing_plugin::MissingPlugin>>,
    /// Only a Slim Meter Bridge has one: whether it follows a reference, and its readings.
    pub bridge: Option<crate::meter_bridge::MeterBridge>,
}

/// An id no slot has: for a copy built through `rebuild_effect_slot`.
pub fn fresh_effect_id() -> u64 {
    crate::app_state::new_id()
}

/// `EffectSlot::own_bypass` when the plugin has none.
const NO_OWN_BYPASS: usize = usize::MAX;

/// The first control a plugin declares as its bypass and lets the host set.
fn find_own_bypass(controls: &[EffectControl]) -> usize {
    controls
        .iter()
        .position(|control| {
            let flags = control.flags();
            flags.bypass() && !flags.read_only()
        })
        .unwrap_or(NO_OWN_BYPASS)
}

/// See `audio::TrackHandle`'s `Drop`: the main-thread half goes first.
impl Drop for EffectSlot {
    fn drop(&mut self) {
        self.host.drop_native_gui();
    }
}

impl EffectSlot {
    /// A slot for a plugin built outside `PluginSource::instantiate_effect` (a test double):
    /// its facts are read here.
    pub fn new(
        display_name: String,
        source: PluginSource,
        controls: Vec<EffectControl>,
        mut processor: Box<dyn Effect>,
        spectrum_tap: Option<Arc<SpectrumTap>>,
    ) -> Arc<Self> {
        let (native_gui, facts) = crate::plugin_source::detach_effect(&mut processor);
        Self::from_parts(
            display_name,
            source,
            controls,
            processor,
            native_gui,
            facts,
            spectrum_tap,
        )
    }

    /// A slot for a freshly instantiated plugin, whatever hosts it.
    pub fn from_parts(
        display_name: String,
        source: PluginSource,
        controls: Vec<EffectControl>,
        processor: Box<dyn Effect>,
        native_gui: Option<Box<dyn crate::plugin_gui::NativeGui>>,
        facts: PluginFacts,
        spectrum_tap: Option<Arc<SpectrumTap>>,
    ) -> Arc<Self> {
        let host = crate::plugin_host::PluginHost::new(native_gui);
        let latency = host.query_latency().unwrap_or(facts.latency);
        let latency = crate::audio::clamp_plugin_latency(latency, &display_name);
        // A plugin with its own bypass never plays dry: no line.
        let line = (find_own_bypass(&controls) == NO_OWN_BYPASS)
            .then(|| LatencyLine::for_latency(latency))
            .flatten();
        let bridge = (source.bundled_kind() == Some(BundledEffectKind::MeterBridge))
            .then(crate::meter_bridge::MeterBridge::new);
        Arc::new(Self {
            id: fresh_effect_id(),
            display_name,
            source,
            bypassed: AtomicBool::new(false),
            own_bypass: AtomicUsize::new(find_own_bypass(&controls)),
            show_editor: AtomicBool::new(false),
            controls,
            processor: AudioMutex::new(processor),
            spectrum_tap,
            wrapper_tab: Mutex::new(None),
            embedded_gui: Mutex::new(None),
            gui_hidden_since: Mutex::new(None),
            param_undo: Mutex::default(),
            cpu_load: AtomicF32::new(0.0),
            sidechain: SlotSource::new(),
            midi: SlotSource::new(),
            midi_epoch: AtomicU32::new(0),
            note_input: Mutex::new(None),
            note_input_busy: AtomicBool::new(false),
            restarts: AtomicU32::new(0),
            readouts: facts.readouts,
            audio_guard: Default::default(),
            has_sidechain_port: AtomicBool::new(facts.has_sidechain_port),
            has_note_port: AtomicBool::new(facts.has_note_port),
            loads_files: facts.loads_files,
            context_menu_supported: facts.context_menu_supported,
            host,
            latency: AtomicU32::new(latency),
            latency_line: Mutex::new(line),
            in_midi_chain: AtomicBool::new(false),
            sidechain_delay: Mutex::new(None),
            missing: None,
            bridge,
        })
    }

    /// A slot for a plugin that is not running: audio passes through it
    /// unchanged and it has no controls. `plugin` is what the project file
    /// and the undo stack keep of it.
    pub fn new_missing(plugin: Arc<crate::missing_plugin::MissingPlugin>) -> Arc<Self> {
        let mut slot = Self::new(
            plugin.display_name.clone(),
            plugin.source.clone(),
            Vec::new(),
            Box::new(NoopEffect),
            None,
        );
        Arc::get_mut(&mut slot)
            .expect("a slot fresh from `EffectSlot::new`, held nowhere else")
            .missing = Some(plugin);
        slot
    }

    /// Gives a slot fresh from `new` the id of the one it replaces, as
    /// undo bringing a removed slot back does, so everything naming that
    /// slot by id finds it again (or a project load gives it its saved id).
    /// Ids come from one source that never repeats one, so a reused one is
    /// never another live slot's.
    pub fn reuse_id(slot: &mut Arc<Self>, id: u64) {
        Arc::get_mut(slot)
            .expect("a slot fresh from `EffectSlot::new`, held nowhere else")
            .id = id;
    }

    /// Whether the plugin has a sidechain input now.
    pub fn has_sidechain_port(&self) -> bool {
        self.has_sidechain_port.load(Ordering::Relaxed)
    }

    /// Audio thread, with the processor locked: hands the plugin the notes
    /// that fall due in this block (`Effect::set_notes`).
    /// A source later than the slot counts in `misaligned`, the chain's
    /// `sidechain_misaligned_blocks`.
    fn feed_notes(
        &self,
        processor: &mut dyn Effect,
        block: &crate::note_input::NoteBlock,
        taps: &mut ChainTaps,
        misaligned: &AtomicU64,
    ) {
        let Ok(mut guard) = self.note_input.try_lock_ignore_poison() else {
            return;
        };
        let Some(input) = guard.as_mut() else {
            return;
        };
        let due = input.block(block, &mut *taps.lookup, taps.dropped, misaligned);
        processor.set_notes(due);
        self.note_input_busy.store(input.busy(), Ordering::Relaxed);
    }

    /// Audio thread, for a block the plugin is not called in (the slot
    /// passes dry): what is queued is dropped, and the notes the plugin
    /// holds end with the next call.
    fn suspend_notes(&self) {
        if self.midi.get().is_none() && !self.note_input_busy.load(Ordering::Relaxed) {
            return;
        }
        let Ok(mut guard) = self.note_input.try_lock_ignore_poison() else {
            return;
        };
        if let Some(input) = guard.as_mut() {
            input.flush();
            self.note_input_busy.store(input.busy(), Ordering::Relaxed);
        }
    }

    /// Whether the plugin has a note input now.
    pub fn has_note_port(&self) -> bool {
        self.has_note_port.load(Ordering::Relaxed)
    }

    /// Main thread, once the per-frame pass took this slot's
    /// `ATTENTION_RESTART`: runs the plugin's restart
    /// (`NativeGui::service_restart`) and follows it, storing its new
    /// latency (delay compensation picks that up at the next block) and
    /// whether it now has a sidechain input. The slot's sidechain source is
    /// kept either way: it feeds the port again if the plugin brings it
    /// back. `heartbeat`: see `RestartContext`.
    pub fn service_restart(
        &self,
        heartbeat: Option<&std::sync::atomic::AtomicU64>,
    ) -> Option<crate::plugin_gui::RestartReport> {
        let report = self.host.service_restart(&self.processor, heartbeat);
        // A VST3 `kParamTitlesChanged` (no cycle) may have re-read the flags.
        self.refresh_own_bypass();
        self.follow_restart(report?)
    }

    /// Main thread, Export: puts the plugin in its offline render mode or
    /// back (`NativeGui::set_render_offline`), following the restart cycle
    /// that took. Returns whether the plugin can only run in real time.
    pub fn set_render_offline(
        &self,
        offline: bool,
        heartbeat: Option<&std::sync::atomic::AtomicU64>,
    ) -> bool {
        let Some(switch) = self
            .host
            .set_render_offline(&self.processor, offline, heartbeat)
        else {
            return false;
        };
        if let Some(report) = switch.restart {
            self.follow_restart(report);
        }
        switch.hard_realtime
    }

    /// Stores a finished restart's latency (delay compensation picks that
    /// up at the next block) and whether the plugin now has a sidechain
    /// input. The slot's sidechain source is kept either way: it feeds the
    /// port again if the plugin brings it back.
    fn follow_restart(
        &self,
        report: crate::plugin_gui::RestartReport,
    ) -> Option<crate::plugin_gui::RestartReport> {
        if report != crate::plugin_gui::RestartReport::GaveUp {
            self.restarts.fetch_add(1, Ordering::Relaxed);
        }
        let Some((latency, has_sidechain)) = crate::plugin_host::settled(report) else {
            return Some(report);
        };
        self.store_latency(crate::audio::clamp_plugin_latency(
            latency,
            &self.display_name,
        ));
        self.has_sidechain_port
            .store(has_sidechain, Ordering::Relaxed);
        if let Some(has_notes) = self.with_native_gui_mut(|gui| gui.has_note_input()) {
            self.has_note_port.store(has_notes, Ordering::Relaxed);
        }
        Some(report)
    }

    /// Runs `f` on the slot's main-thread half, if it has one.
    pub fn with_native_gui_mut<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        self.host.with_native_gui_mut(f)
    }

    /// Runs `f` on a CLAP slot's main-thread half. Never touches
    /// `processor`.
    pub fn with_clap_main_thread<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapMainThread) -> R,
    ) -> Option<R> {
        self.host.with_clap_main_thread(f)
    }

    /// The plugin's whole saved state for a project save or an undo step,
    /// with every host-side param change delivered first: by the callback
    /// while the stream runs (`heartbeat` is its counter), else directly.
    /// `None` for a plugin that keeps no state (LADSPA) or declined to give
    /// it. Read on the main-thread half; a busy processor (something
    /// renders it after all) doesn't stop the save.
    pub fn save_state(
        &self,
        heartbeat: Option<&AtomicU64>,
    ) -> Option<crate::plugin_source::SavedPluginState> {
        self.host.save_state(&self.processor, heartbeat, |effect| {
            effect.flush_params_offline()
        })
    }

    /// Why the plugin's own process stopped (`NativeGui::failure`): the slot passes its input
    /// until it is restarted. `None` while it runs, and for a plugin in the app's process.
    pub fn failure(&self) -> Option<crate::plugin_gui::PluginFailure> {
        self.host.failure()
    }

    /// Whether the plugin's own process left a request unanswered (`NativeGui::
    /// not_responding`): the slot plays on, the wrapper bar says so.
    pub fn not_responding(&self) -> bool {
        self.host.not_responding()
    }

    /// Whether the plugin runs in a host child.
    pub fn sandboxed(&self) -> bool {
        self.host.sandboxed()
    }

    /// Main thread, once per frame: see `PluginHost::tick`.
    pub fn refresh_latency(&self) {
        if let Some(latency) = self.host.tick() {
            self.store_latency(crate::audio::clamp_plugin_latency(
                latency,
                &self.display_name,
            ));
        }
    }

    /// Main thread: the plugin's latency, with a delay line of that length when it changed
    /// (allocated here, never on the audio thread; the old one is freed here too).
    pub(crate) fn store_latency(&self, latency: u32) {
        if self.latency.swap(latency, Ordering::Relaxed) != latency {
            self.rebuild_latency_line();
        }
    }

    /// Tests: whether the slot keeps a latency line.
    #[cfg(test)]
    pub(crate) fn has_latency_line(&self) -> bool {
        self.latency_line.lock_ignore_poison().is_some()
    }

    /// Tests: holds the line's lock the way a busy audio thread would.
    #[cfg(test)]
    pub(crate) fn hold_latency_line_for_test(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<LatencyLine>> {
        self.latency_line.lock_ignore_poison()
    }

    /// Main thread: replaces the line by one for the current latency that carries the old
    /// line's newest frames and phase over, so a slot that is dry meanwhile plays on. None for
    /// a slot that never plays dry (its plugin bypasses itself) or sits in a MIDI chain.
    fn rebuild_latency_line(&self) {
        let latency = self.latency.load(Ordering::Relaxed);
        let wants_line = self.own_bypass().is_none() && !self.in_midi_chain.load(Ordering::Relaxed);
        let mut line = self.latency_line.lock_ignore_poison();
        let fresh = wants_line
            .then(|| LatencyLine::succeeding(line.as_ref(), latency, self.passes_dry()))
            .flatten();
        let old = std::mem::replace(&mut *line, fresh);
        drop(line);
        drop(old);
    }

    /// Audio thread, for a slot `process` skips this block; a busy
    /// processor just retries next block.
    fn deliver_pending_params(&self) {
        if let Ok(mut processor) = self.processor.try_lock_audio() {
            processor.deliver_pending_params();
        }
    }

    /// The plugin's own bypass parameter (CLAP `IS_BYPASS`, VST3
    /// `kIsBypass`), if it has one the host may set. The slot's Bypass then
    /// drives it (Bram, 2026-10-13): the plugin keeps being processed and
    /// bypasses itself, latency-correct, its tails ringing out, and its own
    /// GUI or automation moving the param moves the slot's Bypass too.
    /// Without one the slot bypasses dry: the plugin isn't called.
    pub fn own_bypass(&self) -> Option<&EffectControl> {
        self.controls.get(self.own_bypass.load(Ordering::Relaxed))
    }

    /// Main thread, after the plugin re-described its params (a CLAP
    /// `RESCAN_INFO`, a VST3 `kParamTitlesChanged`): finds its bypass param
    /// again. A slot that gains or loses one keeps whether it is bypassed.
    pub fn refresh_own_bypass(&self) {
        let found = find_own_bypass(&self.controls);
        if found == self.own_bypass.load(Ordering::Relaxed) {
            return;
        }
        let bypassed = self.is_bypassed();
        self.own_bypass.store(found, Ordering::Relaxed);
        self.set_bypassed(bypassed);
        self.rebuild_latency_line();
    }

    /// Whether the slot is bypassed: its plugin's own bypass param when it
    /// has one (`own_bypass`), else the slot's dry bypass. Lock-free.
    pub fn is_bypassed(&self) -> bool {
        match self.own_bypass() {
            Some(control) => control.is_on(),
            None => self.bypassed.load(Ordering::Relaxed),
        }
    }

    /// `is_bypassed` as block `serial` hears it, for the render call sites: the
    /// plugin's own bypass parameter may be under an adjustment lane.
    pub fn is_bypassed_at(&self, serial: u64) -> bool {
        match self.own_bypass() {
            Some(control) => control.delivered_is_on(serial),
            None => self.bypassed.load(Ordering::Relaxed),
        }
    }

    /// Sets the bypass as saved state (a project load, a test), with no
    /// user touch. Main thread.
    pub fn set_bypassed(&self, bypassed: bool) {
        match self.own_bypass() {
            Some(control) => control.value.set(control.on_value(bypassed)),
            None => self.bypassed.store(bypassed, Ordering::Relaxed),
        }
    }

    /// The user clicked the slot's Bypass. On the plugin's own bypass param
    /// that is a user edit like a knob's (`parameters::apply_user_edit`:
    /// automation leaves it alone for the rest of the pass). Main thread.
    pub fn toggle_bypass_by_user(&self) {
        match self.own_bypass() {
            Some(control) => {
                // The click is its own app undo step (`EffectStep::Bypass`), not a parameter's.
                let _own_step = crate::param_undo::EditScope::enter();
                crate::parameters::apply_user_edit(control, control.on_value(!control.is_on()))
            }
            None => {
                self.bypassed.fetch_xor(true, Ordering::Relaxed);
            }
        }
    }

    /// Audio thread: whether the chain passes this slot dry, without calling
    /// the plugin (the dry bypass of a plugin without its own).
    pub fn passes_dry(&self) -> bool {
        self.own_bypass().is_none() && self.bypassed.load(Ordering::Relaxed)
    }

    /// The sidechain source in effect.
    pub fn sidechain_source(&self) -> Option<u64> {
        self.sidechain.get()
    }

    /// The sidechain pick the routing resolves: a following Bridge's followed reference,
    /// else the user's choice.
    pub fn sidechain_pick(&self) -> Option<u64> {
        match &self.bridge {
            Some(bridge) if bridge.follows() => bridge.followed(),
            _ => self.chosen(SlotInput::Sidechain),
        }
    }

    /// A Bridge's saved flag (`None` on any other slot).
    pub fn follows_reference(&self) -> Option<bool> {
        self.bridge.as_ref().map(|b| b.follows())
    }

    /// Sets a Bridge's flag; the saved form, an undo or a copy of a slot hands it back here.
    pub fn set_follows_reference(&self, follows: Option<bool>) {
        if let (Some(bridge), Some(follows)) = (&self.bridge, follows) {
            bridge.set_follows(follows);
        }
    }

    /// The source of the input `kind`.
    pub fn input(&self, kind: SlotInput) -> &SlotSource {
        match kind {
            SlotInput::Sidechain => &self.sidechain,
            SlotInput::Midi => &self.midi,
        }
    }

    /// Records the user's pick for `kind`. It reaches the audio thread only through the
    /// next `publish_sources`, when the resolved routing accepts it.
    pub fn set_source(&self, kind: SlotInput, id: Option<u64>) {
        self.input(kind).choose(id);
    }

    /// The source the user chose for `kind`.
    pub fn chosen(&self, kind: SlotInput) -> Option<u64> {
        self.input(kind).chosen()
    }

    /// Whether the plugin has a port the input of `kind` feeds.
    pub fn has_input(&self, kind: SlotInput) -> bool {
        match kind {
            SlotInput::Sidechain => self.has_sidechain_port(),
            SlotInput::Midi => self.has_note_port(),
        }
    }

    /// Tests: the notes source in effect (the audio thread reads `midi` itself).
    #[cfg(test)]
    pub fn midi_source(&self) -> Option<u64> {
        self.midi.get()
    }

    /// The one writer of the sources in effect: makes them `sidechain` and `midi`, the
    /// resolved routing's answer. A source that is already in effect is left alone, because
    /// setting one restarts the sidechain delay and the MIDI input.
    pub fn publish_sources(&self, sidechain: Option<u64>, midi: Option<u64>) {
        if self.sidechain.get() != sidechain {
            self.apply_sidechain_source(sidechain);
        }
        if self.midi.get() != midi {
            self.apply_midi_source(midi);
        }
    }

    fn apply_midi_source(&self, id: Option<u64>) {
        self.midi.set_in_effect(id);
        self.midi_epoch.fetch_add(1, Ordering::Relaxed);
        if id.is_some() {
            let mut input = self.note_input.lock_ignore_poison();
            if input.is_none() {
                *input = Some(Box::new(crate::note_input::NoteInput::new()));
            }
        }
    }

    fn apply_sidechain_source(&self, id: Option<u64>) {
        if id.is_some() {
            let fresh = crate::audio::stereo_delay::StereoDelay::new();
            *self.sidechain_delay.lock_ignore_poison() = Some(fresh);
        }
        self.sidechain.set_in_effect(id);
        self.follow_sidechain(id.is_some());
    }

    /// Makes a plugin that follows the sidechain choice agree
    /// ([`SIDECHAIN_FOLLOWS_SOURCE_PARAM`]).
    pub fn follow_sidechain(&self, on: bool) {
        if let Some(control) = self
            .controls
            .iter()
            .find(|c| c.has_name(SIDECHAIN_FOLLOWS_SOURCE_PARAM) && c.flags().hidden())
        {
            control.value.set(if on { 1.0 } else { 0.0 });
        }
    }

    /// Tests: a pick that is chosen and already in effect, as the audio thread tests need.
    #[cfg(test)]
    pub fn set_live(&self, kind: SlotInput, id: Option<u64>) {
        self.set_source(kind, id);
        match kind {
            SlotInput::Sidechain => self.apply_sidechain_source(id),
            SlotInput::Midi => self.apply_midi_source(id),
        }
    }

    /// Tests only: runs `f` on the CLAP effect, holding its lock.
    #[cfg(test)]
    pub fn with_clap_effect_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapEffect) -> R,
    ) -> Option<R> {
        let mut guard = self.processor.lock_for_test();
        let clap_effect = guard
            .as_any_mut()
            .downcast_mut::<crate::clap_host::ClapEffect>()?;
        Some(f(clap_effect))
    }

    /// Destroys the native GUI and closes the window (slot removal, exit, a
    /// GUI hidden too long); the caller updates the app-level recreate
    /// cooldown. Mirrors `Track::close_editor`.
    pub fn close_editor(&self) {
        self.host.with_native_gui_mut(|gui| gui.destroy());
        *self.embedded_gui.lock_ignore_poison() = None;
        *self.gui_hidden_since.lock_ignore_poison() = None;
        self.show_editor.store(false, Ordering::Relaxed);
    }

    /// Closes the editor window without destroying the native GUI; `now`
    /// starts the hidden clock (mirrors `Track::hide_editor`).
    pub fn hide_editor(&self, now: f64) {
        if let Some(win) = self.embedded_gui.lock_ignore_poison().as_mut() {
            win.hide();
            self.gui_hidden_since
                .lock_ignore_poison()
                .get_or_insert(now);
        }
        self.with_native_gui_mut(|gui| gui.hide());
        self.show_editor.store(false, Ordering::Relaxed);
    }
}

/// Mono samples of history `SpectrumRing` keeps — well over the
/// analyzer's STFT window and the Compressor's overlay window plus its
/// latency (about 2.7 s at 48 kHz).
pub const SPECTRUM_RING_CAPACITY: usize = 1 << 17;

/// How many lanes a tap's frame holds and what each one is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TapLayout {
    /// pre, post (a mono downmix of the buffer).
    Mono,
    /// pre, post, sidechain: a mono tap that also carries the slot's sidechain signal.
    Sidechain,
    /// pre L, pre R, post L, post R.
    Stereo,
    /// main L, main R, second L, second R: the slot's main input and the aligned second input
    /// it was handed (the Meter Bridge's "Compare with"). A pass-through's post is its main
    /// input, so `post` reads the main lanes again. Fed only while the transport plays (`is_fed`).
    StereoPair,
}

/// The lanes one signal of a tap occupies: a single lane or a left and right pair.
#[derive(Clone, Copy)]
enum Signal {
    One(usize),
    Pair(usize, usize),
}

impl TapLayout {
    /// Values per frame.
    pub fn lanes(self) -> usize {
        match self {
            Self::Mono => 2,
            Self::Sidechain => 3,
            Self::Stereo | Self::StereoPair => 4,
        }
    }

    /// Whether this block reaches the tap. A pair tap measures the song as it plays: offline
    /// renders cost it nothing, and a stop is not a gap (the stamp stands still, so the reader
    /// sees no new frames and flags nothing). The other layouts always take the block.
    fn is_fed(self, playing: bool, rendering: bool) -> bool {
        self != Self::StereoPair || (playing && !rendering)
    }

    /// Frames the transfer ring holds. A pair tap must cover an idle GUI's 100 ms between
    /// drains at 192 kHz (19,200 frames) with room: 32,768. The others take a few GUI frames.
    fn transfer_frames(self) -> usize {
        if self == Self::StereoPair {
            32_768
        } else {
            SPECTRUM_TRANSFER_PAIRS
        }
    }

    /// The lanes the input is captured into: one (a downmix) or a left and right pair.
    fn pre(self) -> Signal {
        if matches!(self, Self::Stereo | Self::StereoPair) {
            Signal::Pair(0, 1)
        } else {
            Signal::One(0)
        }
    }

    fn post(self) -> Signal {
        if self == Self::StereoPair {
            Signal::Pair(0, 1)
        } else if self == Self::Stereo {
            Signal::Pair(2, 3)
        } else {
            Signal::One(1)
        }
    }

    fn sidechain(self) -> Option<usize> {
        (self == Self::Sidechain).then_some(2)
    }

    /// Where the slot's second input goes: the sidechain lane, or the second pair.
    fn second(self) -> Option<Signal> {
        match self {
            Self::Sidechain => Some(Signal::One(2)),
            Self::StereoPair => Some(Signal::Pair(2, 3)),
            Self::Mono | Self::Stereo => None,
        }
    }
}

/// A fixed-capacity ring of frames in a tap's layout: the GUI's own
/// history (`SpectrumTap::history`). A frame's lanes always travel
/// together, so the channels cover the identical span of time: separate
/// rings drift against each other, and an unfiltered signal then analyzes
/// differently on the two -- most visibly in the treble, where content
/// changes fastest.
pub struct SpectrumRing {
    layout: TapLayout,
    /// One ring per lane.
    lanes: Vec<Vec<f32>>,
    write_pos: usize,
    filled: usize,
    /// Frames drained so far, plus the frames the audio thread offered
    /// but the transfer ring refused before them: the stamp of the newest
    /// frame (`SpectrumTap::frames_pushed` counts the same way).
    newest_stamp: u64,
    /// How many of the newest frames follow one another with no refused
    /// block in between; older ones sit across a gap and have no exact
    /// stamp.
    contiguous: usize,
    /// Refused frames already folded into `newest_stamp`.
    dropped_seen: u64,
}

impl SpectrumRing {
    fn new(layout: TapLayout) -> Self {
        Self {
            layout,
            lanes: vec![vec![0.0; SPECTRUM_RING_CAPACITY]; layout.lanes()],
            write_pos: 0,
            filled: 0,
            newest_stamp: 0,
            contiguous: 0,
            dropped_seen: 0,
        }
    }

    fn push_frame(&mut self, frame: &[f32]) {
        for (lane, &value) in self.lanes.iter_mut().zip(frame) {
            lane[self.write_pos] = value;
        }
        self.write_pos = (self.write_pos + 1) % SPECTRUM_RING_CAPACITY;
        self.filled = (self.filled + 1).min(SPECTRUM_RING_CAPACITY);
        self.newest_stamp += 1;
        self.contiguous = (self.contiguous + 1).min(SPECTRUM_RING_CAPACITY);
    }

    /// The audio thread refused `dropped` frames in total by now. They
    /// sat somewhere among the frames drained since the last call, so
    /// those no longer have an exact stamp: the contiguous run restarts
    /// and the stamp counts the refused frames too.
    fn note_dropped(&mut self, dropped: u64) {
        if dropped != self.dropped_seen {
            self.newest_stamp += dropped - self.dropped_seen;
            self.dropped_seen = dropped;
            self.contiguous = 0;
        }
    }

    /// The one mono accessor: the latest `n` values of the signal on
    /// `signal`, oldest first. One lane is read as stored (bit for bit what
    /// a mono tap always gave); a pair is `(L + R) / 2`, which for a
    /// stereo buffer is the same f32 operations the old downmix did.
    fn copy_signal(&self, signal: Signal, out: &mut [f32], n: usize) {
        let start = (self.write_pos + SPECTRUM_RING_CAPACITY - n) % SPECTRUM_RING_CAPACITY;
        for (i, out_i) in out.iter_mut().enumerate().take(n) {
            let at = (start + i) % SPECTRUM_RING_CAPACITY;
            *out_i = match signal {
                Signal::Pair(l, r) => (self.lanes[l][at] + self.lanes[r][at]) / 2.0,
                Signal::One(l) => self.lanes[l][at],
            };
        }
    }

    /// The latest `n` values of `(L - R) / 2` of the lane pair, oldest first: the side
    /// signal beside `copy_signal`'s `(L + R) / 2` mid.
    fn copy_side(&self, (l, r): (usize, usize), out: &mut [f32], n: usize) {
        let start = (self.write_pos + SPECTRUM_RING_CAPACITY - n) % SPECTRUM_RING_CAPACITY;
        for (i, out_i) in out.iter_mut().enumerate().take(n) {
            let at = (start + i) % SPECTRUM_RING_CAPACITY;
            *out_i = (self.lanes[l][at] - self.lanes[r][at]) / 2.0;
        }
    }

    /// Copies the latest `n` frames, oldest first, into whichever outputs
    /// are given (`n` is the shortest output's length) as mono signals;
    /// returns how many were available. A sidechain output on a layout
    /// without one is zero-filled.
    fn copy_latest(
        &self,
        pre_out: Option<&mut [f32]>,
        post_out: Option<&mut [f32]>,
        sidechain_out: Option<&mut [f32]>,
    ) -> usize {
        let want = [
            pre_out.as_ref().map(|o| o.len()),
            post_out.as_ref().map(|o| o.len()),
            sidechain_out.as_ref().map(|o| o.len()),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(0);
        let n = want.min(self.filled);
        if let Some(out) = pre_out {
            self.copy_signal(self.layout.pre(), out, n);
        }
        if let Some(out) = post_out {
            self.copy_signal(self.layout.post(), out, n);
        }
        if let Some(out) = sidechain_out {
            match self.layout.sidechain() {
                Some(lane) => self.copy_signal(Signal::One(lane), out, n),
                None => out[..n].fill(0.0),
            }
        }
        n
    }
}

/// Frames the audio thread can hand over before the GUI drains them: a
/// few GUI frames' worth. While nothing reads (the panel is closed) the
/// ring fills and further blocks are dropped; the history the GUI shows
/// catches up within a frame of reopening.
const SPECTRUM_TRANSFER_PAIRS: usize = 8192;

/// Pre/post audio history for one slot's analyzer or meter (the
/// Parametric EQ, Limiter and dynamics panels) in a `TapLayout`: mono, mono
/// plus the sidechain signal the slot was handed (the Wummsgeber), or stereo. The audio
/// thread calls `capture_pre` (not for a `StereoPair`, whose post is its pre) and
/// `capture_sidechain` before the slot processes a block and `push_post` after, handing the
/// block's frames over through a wait-free `SpscRing`; the GUI drains
/// that into its own `history`, so neither side ever waits on or blocks
/// the other.
pub struct SpectrumTap {
    layout: TapLayout,
    /// Interleaved frames. The capacity is one more than a whole number
    /// of frames, so its usable size (one slot always stays empty) holds
    /// whole frames only: every push and pop is whole frames, so a frame
    /// never splits.
    transfer: rt_handoff::SpscRing,
    /// Audio thread only: the block's frames being assembled, one value per
    /// lane of the layout (`capture_pre`, `push_post`, `capture_sidechain`).
    frames_scratch: Mutex<Vec<f32>>,
    /// Whether the latest block was handed a sidechain signal.
    sidechain_connected: AtomicBool,
    /// Channels of the latest block (a Stereo tap's lanes hold the first
    /// pair; a one-channel buffer fills both): what a loudness reading sums.
    block_channels: AtomicUsize,
    /// Frames `push_post` was handed, whether or not the transfer ring
    /// had room: the audio thread's own running count, which a panel
    /// pairs with a plugin readout taken in the same block.
    frames_pushed: AtomicU64,
    /// Of those, the frames the full transfer ring refused.
    frames_dropped: AtomicU64,
    /// GUI only: the history the panels read.
    history: Mutex<SpectrumRing>,
}

/// The newest audio of a tap with the stamp of its last frame: frame `j`
/// of `len` has stamp `newest_stamp - (len - 1 - j)`, the tap's
/// `frames_pushed` once that frame was handed over.
#[derive(Default, Debug)]
pub struct SpectrumSlice {
    pub pre: Vec<f32>,
    pub post: Vec<f32>,
    pub sidechain: Vec<f32>,
    /// The post channels themselves, for a `Stereo` tap only.
    pub stereo: Option<StereoPost>,
    pub newest_stamp: u64,
}

/// The newest frames of a `StereoPair` tap, one `Vec` per lane, reused from call to call
/// (`SpectrumTap::read_pair_since`).
#[derive(Default, Debug)]
pub struct PairSlice {
    pub main_left: Vec<f32>,
    pub main_right: Vec<f32>,
    /// The aligned second input: silence while the slot has no pick.
    pub second_left: Vec<f32>,
    pub second_right: Vec<f32>,
    /// The tap's stamp of the last frame (`SpectrumSlice::newest_stamp`).
    pub newest_stamp: u64,
}

/// A `Stereo` tap's post audio per channel, over the span of `SpectrumSlice::post`.
#[derive(Default, Debug)]
pub struct StereoPost {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// The latest block had one channel: both lanes hold it, and a loudness
    /// reading counts it once.
    pub mono_source: bool,
}

impl SpectrumTap {
    pub fn new(layout: TapLayout) -> Arc<Self> {
        let lanes = layout.lanes();
        Arc::new(Self {
            layout,
            transfer: rt_handoff::SpscRing::new(layout.transfer_frames() * lanes + 1),
            frames_scratch: Mutex::new(vec![0.0; MAX_BLOCK_FRAMES * lanes]),
            sidechain_connected: AtomicBool::new(false),
            block_channels: AtomicUsize::new(2),
            frames_pushed: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
            history: Mutex::new(SpectrumRing::new(layout)),
        })
    }

    /// Writes `buffer` into the scratch lanes of `signal`: one lane takes the
    /// per-frame mean of the channels, two take the first channel pair (a
    /// one-channel buffer fills both); returns how many frames it wrote.
    fn capture_lanes(&self, signal: Signal, buffer: &[f32], channels: usize) -> Option<usize> {
        if channels == 0 {
            return None;
        }
        let mut scratch = self.frames_scratch.try_lock_ignore_poison().ok()?;
        let mut frames = 0;
        for (frame, slot) in buffer
            .chunks_exact(channels)
            .zip(scratch.chunks_exact_mut(self.layout.lanes()))
        {
            match signal {
                Signal::One(lane) => slot[lane] = frame.iter().sum::<f32>() / channels as f32,
                Signal::Pair(left, right) => {
                    slot[left] = frame[0];
                    slot[right] = frame[channels.min(2) - 1];
                }
            }
            frames += 1;
        }
        Some(frames)
    }

    /// Audio thread, before the slot processes `buffer`.
    pub fn capture_pre(&self, buffer: &[f32], channels: usize) {
        self.capture_lanes(self.layout.pre(), buffer, channels);
    }

    /// Audio thread, before the slot processes a block of `frames`: the
    /// sidechain signal handed to it (interleaved like the main buffer),
    /// or `None` when none is connected this block, which zeroes the
    /// lane (or pair). A no-op on a layout with no second input.
    pub fn capture_sidechain(&self, sidechain: Option<&[f32]>, frames: usize, channels: usize) {
        let Some(second) = self.layout.second() else {
            return;
        };
        self.sidechain_connected
            .store(sidechain.is_some(), Ordering::Relaxed);
        match sidechain {
            Some(signal) => {
                self.capture_lanes(second, signal, channels);
            }
            None => {
                if let Ok(mut scratch) = self.frames_scratch.try_lock_ignore_poison() {
                    for slot in scratch.chunks_exact_mut(self.layout.lanes()).take(frames) {
                        match second {
                            Signal::One(lane) => slot[lane] = 0.0,
                            Signal::Pair(left, right) => {
                                slot[left] = 0.0;
                                slot[right] = 0.0;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Audio thread, after the slot processed `buffer` in place: adds the
    /// post downmix to the captured frames and hands the block over (as
    /// much of it as fits; see `TapLayout::transfer_frames`).
    pub fn push_post(&self, buffer: &[f32], channels: usize) {
        let Some(frames) = self.capture_lanes(self.layout.post(), buffer, channels) else {
            return;
        };
        self.block_channels.store(channels, Ordering::Relaxed);
        let Ok(scratch) = self.frames_scratch.try_lock_ignore_poison() else {
            return;
        };
        let lanes = self.layout.lanes();
        let offered = frames * lanes;
        let took = self.transfer.push(&scratch[..offered]);
        if took < offered {
            self.frames_dropped
                .fetch_add(((offered - took) / lanes) as u64, Ordering::Release);
        }
        self.frames_pushed
            .fetch_add(frames as u64, Ordering::Release);
    }

    /// Audio thread, right after `push_post`: the frames handed over so
    /// far, refused ones included, so it counts the plugin's own frames
    /// when every block goes through `push_post`.
    pub fn frames_pushed(&self) -> u64 {
        self.frames_pushed.load(Ordering::Acquire)
    }

    /// GUI: whether the slot was handed a sidechain signal in the latest
    /// block (always `false` for a tap without a sidechain lane).
    pub fn sidechain_connected(&self) -> bool {
        self.sidechain_connected.load(Ordering::Relaxed)
    }

    /// GUI: moves every frame the audio thread handed over into
    /// `history`.
    fn drain(&self, history: &mut SpectrumRing) {
        let lanes = self.layout.lanes();
        let mut chunk = [0.0f32; 1026];
        let whole = chunk.len() / lanes * lanes;
        loop {
            let dropped = self.frames_dropped.load(Ordering::Acquire);
            loop {
                let n = self.transfer.pop(&mut chunk[..whole]);
                for frame in chunk[..n].chunks_exact(lanes) {
                    history.push_frame(frame);
                }
                if n < whole {
                    break;
                }
            }
            // A block refused during the pass leaves its place among the
            // drained frames unknown: go again until none was.
            let after = self.frames_dropped.load(Ordering::Acquire);
            history.note_dropped(after);
            if after == dropped {
                break;
            }
        }
    }

    /// GUI: the frames after stamp `since` (at most `max`, and only those
    /// that follow one another exactly), oldest first, with the stamp of
    /// the newest. Fewer come back when the ring no longer holds them.
    pub fn read_since(&self, since: u64, max: usize) -> SpectrumSlice {
        let mut history = self.history.lock_ignore_poison();
        self.drain(&mut history);
        let newest = history.newest_stamp;
        let wanted = (newest.saturating_sub(since) as usize)
            .min(max)
            .min(history.contiguous);
        let mut slice = SpectrumSlice {
            pre: vec![0.0; wanted],
            post: vec![0.0; wanted],
            sidechain: vec![0.0; wanted],
            stereo: None,
            newest_stamp: newest,
        };
        history.copy_latest(
            Some(&mut slice.pre),
            Some(&mut slice.post),
            Some(&mut slice.sidechain),
        );
        if self.layout == TapLayout::Stereo {
            let mut stereo = StereoPost {
                left: vec![0.0; wanted],
                right: vec![0.0; wanted],
                mono_source: self.block_channels.load(Ordering::Relaxed) == 1,
            };
            history.copy_signal(Signal::One(2), &mut stereo.left, wanted);
            history.copy_signal(Signal::One(3), &mut stereo.right, wanted);
            slice.stereo = Some(stereo);
        }
        slice
    }

    /// GUI: the frames of a `StereoPair` tap after stamp `since` (at most the history's
    /// capacity, and only those that follow one another exactly), oldest first, into `out`;
    /// `out.newest_stamp` is the stamp to ask from next. Empty on any other layout.
    pub fn read_pair_since(&self, since: u64, out: &mut PairSlice) {
        let mut history = self.history.lock_ignore_poison();
        self.drain(&mut history);
        out.newest_stamp = history.newest_stamp;
        let wanted = if self.layout == TapLayout::StereoPair {
            (history.newest_stamp.saturating_sub(since) as usize).min(history.contiguous)
        } else {
            0
        };
        let lanes = [
            &mut out.main_left,
            &mut out.main_right,
            &mut out.second_left,
            &mut out.second_right,
        ];
        for (lane, out) in lanes.into_iter().enumerate() {
            out.clear();
            out.resize(wanted, 0.0);
            history.copy_signal(Signal::One(lane), out, wanted);
        }
    }

    /// GUI: the latest pairs, oldest first, both channels over one and
    /// the same span of time; returns how many were available.
    #[cfg(test)]
    pub fn copy_latest(&self, pre_out: &mut [f32], post_out: &mut [f32]) -> usize {
        let mut history = self.history.lock_ignore_poison();
        self.drain(&mut history);
        history.copy_latest(Some(pre_out), Some(post_out), None)
    }

    /// GUI: `copy_latest` plus the side signals, `(L - R) / 2` of pre and of post, over the
    /// same span (the first two outputs are the mono ones, `(L + R) / 2`). An output left
    /// `None` is not read; the count is the shortest given (a side output needs its mono
    /// partner to set the span). Only a `Stereo` tap has two channels to difference: any other
    /// layout gives zeros.
    pub fn copy_latest_mid_side(
        &self,
        pre_out: Option<&mut [f32]>,
        post_out: Option<&mut [f32]>,
        pre_side_out: Option<&mut [f32]>,
        post_side_out: Option<&mut [f32]>,
    ) -> usize {
        let mut history = self.history.lock_ignore_poison();
        self.drain(&mut history);
        let mut n = history.copy_latest(pre_out, post_out, None);
        for out in [&pre_side_out, &post_side_out].into_iter().flatten() {
            n = n.min(out.len());
        }
        for (pair, out) in [((0, 1), pre_side_out), ((2, 3), post_side_out)] {
            let Some(out) = out else { continue };
            if self.layout == TapLayout::Stereo {
                history.copy_side(pair, out, n);
            } else {
                out[..n].fill(0.0);
            }
        }
        n
    }

    /// GUI: `copy_latest` plus the sidechain over the same span (zeros on
    /// a tap without a sidechain lane).
    #[cfg(test)]
    pub fn copy_latest_with_sidechain(
        &self,
        pre_out: &mut [f32],
        post_out: &mut [f32],
        sidechain_out: &mut [f32],
    ) -> usize {
        let mut history = self.history.lock_ignore_poison();
        self.drain(&mut history);
        history.copy_latest(Some(pre_out), Some(post_out), Some(sidechain_out))
    }
}

#[cfg(test)]
mod spectrum_tap_tests {
    use super::*;

    /// A block's pre and post samples land as pairs and read back over
    /// the same span, however many blocks came before.
    #[test]
    fn pre_and_post_read_back_aligned() {
        let tap = SpectrumTap::new(TapLayout::Mono);
        for block in 0..3u32 {
            let pre: Vec<f32> = (0..8).map(|i| (block * 8 + i) as f32).collect();
            let post: Vec<f32> = pre.iter().map(|v| v + 1000.0).collect();
            tap.capture_pre(&pre, 1);
            tap.push_post(&post, 1);
        }
        let mut pre = [0.0f32; 12];
        let mut post = [0.0f32; 12];
        assert_eq!(tap.copy_latest(&mut pre, &mut post), 12);
        for i in 0..12 {
            assert_eq!(pre[i], (12 + i) as f32, "pre[{i}]");
            assert_eq!(post[i], pre[i] + 1000.0, "post[{i}] pairs with pre[{i}]");
        }
    }

    fn interleaved(
        frames: usize,
        channels: usize,
        value: impl Fn(usize, usize) -> f32,
    ) -> Vec<f32> {
        (0..frames)
            .flat_map(|f| (0..channels).map(move |c| (f, c)))
            .map(|(f, c)| value(f, c))
            .collect()
    }

    /// A Stereo tap has four lanes, so the old "three or more lanes" rule
    /// would have written its post R lane with the sidechain.
    #[test]
    fn capture_sidechain_writes_only_a_sidechain_tap() {
        let tap = SpectrumTap::new(TapLayout::Stereo);
        let block = interleaved(8, 2, |f, c| (f * 2 + c) as f32 + 1.0);
        tap.capture_pre(&block, 2);
        tap.capture_sidechain(Some(&[99.0; 16]), 8, 2);
        tap.push_post(&block, 2);
        assert!(!tap.sidechain_connected());
        let slice = tap.read_since(0, 8);
        let stereo = slice.stereo.unwrap();
        assert_eq!(
            stereo.right,
            (0..8).map(|f| (f * 2 + 2) as f32).collect::<Vec<_>>()
        );
    }

    /// Mono and Sidechain taps give the mean of all channels as before; a
    /// Stereo tap's accessor is `(L + R) / 2`, the same f32 operations on
    /// a stereo buffer, and a one-channel buffer reads as itself.
    #[test]
    fn every_mono_reader_sees_todays_values() {
        let (frames, channels) = (64, 2);
        let block = interleaved(frames, channels, |f, c| {
            (f as f32 * 0.37 + c as f32 * 1.1).sin() * 0.3 + 1e-4
        });
        let old: Vec<f32> = block
            .chunks_exact(channels)
            .map(|fr| fr.iter().sum::<f32>() / channels as f32)
            .collect();
        for layout in [TapLayout::Mono, TapLayout::Sidechain, TapLayout::Stereo] {
            let tap = SpectrumTap::new(layout);
            tap.capture_pre(&block, channels);
            tap.push_post(&block, channels);
            let slice = tap.read_since(0, frames);
            let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&slice.pre), bits(&old), "{layout:?} pre");
            assert_eq!(bits(&slice.post), bits(&old), "{layout:?} post");
        }
        let one: Vec<f32> = (0..frames).map(|f| (f as f32 * 0.21).sin() * 0.7).collect();
        let tap = SpectrumTap::new(TapLayout::Stereo);
        tap.capture_pre(&one, 1);
        tap.push_post(&one, 1);
        let slice = tap.read_since(0, frames);
        assert_eq!(slice.post, one, "a mono buffer fills both lanes");
        assert!(slice.stereo.unwrap().mono_source);
    }

    /// The mid/side reader gives `(L + R) / 2` and `(L - R) / 2` of what was captured, the
    /// mono pair exactly as `copy_latest`, and a mono buffer has no side.
    #[test]
    fn the_mid_side_reader_matches_the_captured_channels_and_the_mono_reader() {
        let (frames, channels) = (64, 2);
        let pre = interleaved(frames, channels, |f, c| (f as f32 * 0.37 + c as f32).sin());
        let post = interleaved(frames, channels, |f, c| (f as f32 * 0.11 - c as f32).cos());
        let tap = SpectrumTap::new(TapLayout::Stereo);
        tap.capture_pre(&pre, channels);
        tap.push_post(&post, channels);
        let [mut mid_pre, mut mid_post, mut side_pre, mut side_post] = [[0.0f32; 48]; 4];
        let allocs = alloc_counter::thread_alloc_count();
        let n = tap.copy_latest_mid_side(
            Some(&mut mid_pre),
            Some(&mut mid_post),
            Some(&mut side_pre),
            Some(&mut side_post),
        );
        assert_eq!(
            alloc_counter::thread_alloc_count(),
            allocs,
            "a read allocates nothing"
        );
        assert_eq!(n, 48);
        let (mut mono_pre, mut mono_post) = ([0.0f32; 48], [0.0f32; 48]);
        tap.copy_latest(&mut mono_pre, &mut mono_post);
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&mid_pre), bits(&mono_pre), "copy_latest is unchanged");
        assert_eq!(bits(&mid_post), bits(&mono_post));
        for i in 0..48 {
            let at = (frames - 48 + i) * channels;
            assert_eq!(side_pre[i], (pre[at] - pre[at + 1]) / 2.0, "pre side {i}");
            assert_eq!(
                side_post[i],
                (post[at] - post[at + 1]) / 2.0,
                "post side {i}"
            );
        }
        let tap = SpectrumTap::new(TapLayout::Stereo);
        let one: Vec<f32> = (0..frames).map(|f| (f as f32 * 0.21).sin()).collect();
        tap.capture_pre(&one, 1);
        tap.push_post(&one, 1);
        tap.copy_latest_mid_side(
            Some(&mut mid_pre),
            Some(&mut mid_post),
            Some(&mut side_pre),
            Some(&mut side_post),
        );
        assert!(side_pre.iter().chain(&side_post).all(|&v| v == 0.0));
    }

    /// An output left `None` is not read: the others still come back whole.
    #[test]
    fn the_mid_side_reader_skips_outputs_it_is_not_given() {
        let tap = SpectrumTap::new(TapLayout::Stereo);
        let block = interleaved(64, 2, |f, c| (f as f32 * 0.3 + c as f32).sin());
        tap.capture_pre(&block, 2);
        tap.push_post(&block, 2);
        let mut post = [0.0f32; 16];
        assert_eq!(
            tap.copy_latest_mid_side(None, Some(&mut post), None, None),
            16
        );
        assert!(post.iter().any(|&v| v != 0.0));
        let mut side = [0.0f32; 16];
        assert_eq!(
            tap.copy_latest_mid_side(None, Some(&mut post), None, Some(&mut side)),
            16
        );
        assert!(side.iter().any(|&v| v != 0.0));
    }

    /// The capture loop and the transfer allocate nothing on the audio side.
    #[test]
    fn a_stereo_capture_allocates_nothing() {
        let tap = SpectrumTap::new(TapLayout::Stereo);
        let block = vec![0.25f32; 512 * 2];
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..4 {
            tap.capture_pre(&block, 2);
            tap.capture_sidechain(None, 512, 2);
            tap.push_post(&block, 2);
        }
        assert_eq!(alloc_counter::thread_alloc_count(), before);
    }

    /// Cost of the audio-side capture per 512-frame block, panel closed (the
    /// transfer ring full: nothing drains it) and open (drained every block).
    /// `cargo test --release spectrum_tap_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn spectrum_tap_bench_four_lanes() {
        let block = vec![0.25f32; 512 * 2];
        for (name, open) in [("closed", false), ("open", true)] {
            let tap = SpectrumTap::new(TapLayout::Stereo);
            let start = std::time::Instant::now();
            let n = 20_000;
            for _ in 0..n {
                tap.capture_pre(&block, 2);
                tap.push_post(&block, 2);
                if open {
                    tap.read_since(0, 0);
                }
            }
            println!(
                "stereo tap, panel {name}: {:.0} ns per block",
                start.elapsed().as_nanos() as f64 / n as f64
            );
        }
    }

    /// `read_since` stamps the newest frame with the audio side's own
    /// `frames_pushed`, and returns only the frames after `since`.
    #[test]
    fn frames_carry_the_audio_threads_stamp() {
        let tap = SpectrumTap::new(TapLayout::Sidechain);
        let block: Vec<f32> = (0..64).map(|i| i as f32).collect();
        tap.capture_pre(&block, 1);
        tap.push_post(&block, 1);
        assert_eq!(tap.frames_pushed(), 64);
        tap.capture_pre(&block, 1);
        tap.push_post(&block, 1);
        assert_eq!(tap.frames_pushed(), 128);
        let all = tap.read_since(0, 1000);
        assert_eq!((all.pre.len(), all.newest_stamp), (128, 128));
        let newest = tap.read_since(100, 1000);
        assert_eq!((newest.post.len(), newest.newest_stamp), (28, 128));
        assert_eq!(newest.post[0], 36.0, "frame 101 is block 2's 37th");
        assert!(tap.read_since(128, 1000).pre.is_empty());
    }

    /// Blocks the full transfer ring refuses still count in the stamp, so
    /// the frames after the gap keep their true stamps, and the frames
    /// before it are not offered as one run with them.
    #[test]
    fn a_refused_block_shows_as_a_gap_in_the_stamps() {
        let tap = SpectrumTap::new(TapLayout::Mono);
        let block = vec![1.0f32; 512];
        let blocks = SPECTRUM_TRANSFER_PAIRS / 512 + 3;
        for _ in 0..blocks {
            tap.capture_pre(&block, 1);
            tap.push_post(&block, 1);
        }
        assert_eq!(tap.frames_pushed(), (blocks * 512) as u64);
        let slice = tap.read_since(0, 100_000);
        assert_eq!(slice.newest_stamp, (blocks * 512) as u64);
        assert!(
            slice.pre.is_empty(),
            "the run across the gap is not offered"
        );
        let after = vec![2.0f32; 100];
        tap.capture_pre(&after, 1);
        tap.push_post(&after, 1);
        let slice = tap.read_since(0, 100_000);
        assert_eq!(slice.newest_stamp, (blocks * 512 + 100) as u64);
        assert_eq!(slice.post, after);
    }
}

/// An ordered list of effect slots, kept twice:
/// - `slots`, what the audio thread renders. `process` and friends only
///   `try_lock` it; the GUI locks it only inside `edit`, for a `Vec` swap.
/// - `gui_slots`, the GUI's own copy, never touched by the audio thread.
///   Every GUI read goes through `snapshot`, so no GUI read, and no
///   plugin instantiation or teardown, ever holds the audio thread's lock.
pub struct EffectChain {
    /// What its slots are loaded as.
    role: EffectRole,
    slots: AudioMutex<Vec<Arc<EffectSlot>>>,
    gui_slots: Mutex<Vec<Arc<EffectSlot>>>,
    /// The last sum `total_latency_samples` computed, for a block in which
    /// `slots` is busy.
    last_total_latency: AtomicU32,
    /// The last `AudioEngine::panic` generation `apply_panic` reset the
    /// whole chain for; audio thread.
    panic_applied: AtomicU64,
    /// How many slots `slots` holds, kept by `edit`: whether a track's MIDI
    /// effects stage runs is read from it, with no lock.
    slot_count: AtomicUsize,
    /// The whole chain's power switch: off, every slot is passed dry.
    enabled: AtomicBool,
    /// Set when the chain is turned on; the audio thread resets every slot
    /// before its next `process`, so no stale delay or reverb tail plays.
    reset_pending: AtomicBool,
    /// With `reset_pending`: the slots' latency lines are emptied too (after a frozen stretch).
    clear_lines_pending: AtomicBool,
    /// Blocks in which a slot's sidechain source was later than the slot's
    /// own audio (or than `MAX_ALIGN_FRAMES` could hold), so the tap could
    /// not be lined up and the slot took it as it was; likewise its MIDI
    /// source's notes (`note_input`).
    pub sidechain_misaligned_blocks: AtomicU64,
}

/// How late a chain's input is against the song, for `EffectChain::process`.
#[derive(Clone, Copy)]
pub struct InputLateness {
    /// The input's latency in samples: the instrument, the paths routed in.
    pub frames: u32,
    /// Frames since the loop last wrapped, `u64::MAX` if it has not since
    /// the last seek or start (see `TransportInfo::delayed`).
    pub frames_since_wrap: u64,
}

/// What a chain needs besides its audio (`EffectChain::process_with_notes`): the notes of
/// another track for its slots, and the counters it adds to.
pub struct ChainTaps<'a> {
    /// Fills the scratch with the block's notes of the track with that id
    /// and returns how late they are against the song (the MIDI chains they
    /// went through, `TrackHandle::copy_note_log`), as `sidechain_lookup`
    /// returns a tap's; `None` when the track is gone, muted, not routed to
    /// the chain's owner or its log was busy.
    pub lookup: &'a mut dyn FnMut(u64, &mut Vec<crate::note_log::TapEvent>) -> Option<u32>,
    /// `DropoutCounters::midi_events_dropped`.
    pub dropped: &'a AtomicU64,
    /// `DropoutCounters::plugin_bad_audio`.
    pub bad_audio: &'a AtomicU64,
    /// Changes on a Stop or a panic (`reset_generation + panic_generation`).
    pub epoch: u64,
    /// A seek was applied at the start of this block.
    pub seeked: bool,
    /// The block is rendered offline (Export, Freeze): a `StereoPair` tap is not fed.
    pub rendering: bool,
}

/// One block as a chain's slots see it (`EffectChain::walk_slots`).
#[derive(Clone, Copy)]
pub struct ChainBlock<'a> {
    /// Frames in the block; 0 gives no CPU-load reading.
    pub frames: usize,
    pub sample_rate: u32,
    pub map: &'a crate::tempo_map::TempoMap,
    pub transport: &'a crate::instrument::TransportInfo,
    pub playhead_samples: u64,
    pub lateness: InputLateness,
}

/// A slot `walk_slots` reached. The slot's `LatencyLine`, if it has one, goes along in every
/// variant: the runner feeds it and plays it back.
enum SlotVisit<'a> {
    /// Its lock taken and its transport set: the runner calls the plugin.
    Run(SlotRun<'a>),
    /// Its lock missed (counted): the runner passes its input through, or plays the line.
    Missed(&'a EffectSlot, Option<&'a mut LatencyLine>),
    /// Passed dry, the plugin not called; only a slot with a line is visited.
    Skipped(&'a EffectSlot, Option<&'a mut LatencyLine>),
}

impl<'a> SlotVisit<'a> {
    fn slot(&self) -> &'a EffectSlot {
        match self {
            Self::Run(run) => run.slot,
            Self::Missed(slot, _) | Self::Skipped(slot, _) => slot,
        }
    }

    fn take_line(&mut self) -> Option<&'a mut LatencyLine> {
        match self {
            Self::Run(run) => run.line.take(),
            Self::Missed(_, line) | Self::Skipped(_, line) => line.take(),
        }
    }
}

/// A slot whose plugin is locked for this block's call.
struct SlotRun<'a> {
    slot: &'a EffectSlot,
    processor: &'a mut dyn Effect,
    /// How late the audio at this slot's input is.
    slot_late: u32,
    budget_secs: f64,
    line: Option<&'a mut LatencyLine>,
}

impl SlotRun<'_> {
    /// `call` on the plugin, timed into the slot's CPU-load reading.
    fn timed(&mut self, call: impl FnOnce(&mut dyn Effect)) {
        let call_start = std::time::Instant::now();
        call(&mut *self.processor);
        if self.budget_secs > 0.0 {
            self.slot
                .cpu_load
                .fetch_max((call_start.elapsed().as_secs_f64() / self.budget_secs * 100.0) as f32);
        }
    }
}

/// Counts drops nobody reads (a chain processed without notes).
#[cfg(test)]
static UNCOUNTED_DROPS: AtomicU64 = AtomicU64::new(0);

impl InputLateness {
    /// An input that is on time (tests).
    #[cfg(test)]
    pub const NONE: Self = Self {
        frames: 0,
        frames_since_wrap: u64::MAX,
    };
}

impl EffectChain {
    /// An audio effect chain.
    pub fn new() -> Self {
        Self::with_role(EffectRole::Audio)
    }

    pub fn with_role(role: EffectRole) -> Self {
        Self {
            role,
            slots: AudioMutex::new(Vec::new()),
            gui_slots: Mutex::new(Vec::new()),
            last_total_latency: AtomicU32::new(0),
            panic_applied: AtomicU64::new(0),
            slot_count: AtomicUsize::new(0),
            enabled: AtomicBool::new(true),
            reset_pending: AtomicBool::new(false),
            clear_lines_pending: AtomicBool::new(false),
            sidechain_misaligned_blocks: AtomicU64::new(0),
        }
    }

    /// What this chain's slots are loaded as.
    pub fn role(&self) -> EffectRole {
        self.role
    }

    /// The slot `slot_id`, as the GUI last edited the chain.
    pub fn find(&self, slot_id: u64) -> Option<Arc<EffectSlot>> {
        self.with_slots(|slots| slots.iter().find(|s| s.id == slot_id).cloned())
    }

    /// Audio thread: `f` on the slot `slot_id` if the chain has it and is
    /// not busy (`try_lock`); borrows, never clones an `Arc`.
    pub fn with_audio_slot<R>(&self, slot_id: u64, f: impl FnOnce(&EffectSlot) -> R) -> Option<R> {
        let slots = self.slots.try_lock_audio().ok()?;
        slots.iter().find(|s| s.id == slot_id).map(|slot| f(slot))
    }

    /// GUI: turns the whole chain on or off; turning it on makes the audio
    /// thread reset every slot first.
    pub fn set_enabled(&self, on: bool) {
        if on && !self.enabled.load(Ordering::Relaxed) {
            self.reset_pending.store(true, Ordering::Relaxed);
        }
        // Release: the audio thread that sees the chain on also sees the reset.
        self.enabled.store(on, Ordering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Audio thread: whether the chain holds a slot, from the count `edit`
    /// keeps: one relaxed load, no lock. A block that races an edit sees
    /// the old count, so at worst one block runs an empty chain or skips a
    /// new one.
    pub fn has_slots(&self) -> bool {
        self.slot_count.load(Ordering::Relaxed) != 0
    }

    /// Whether the chain as a whole is skipped this block. A later unit
    /// (freeze) reuses the same skip path.
    pub fn skip_block(&self) -> bool {
        !self.is_enabled()
    }

    /// Audio thread, for a block in which the chain does not run because its
    /// track plays a frozen wet file: the slots are skipped as when the
    /// chain is off, and reset before they next process, so no stale tail
    /// plays after the unfreeze.
    pub fn skip_frozen_block(&self) {
        self.reset_pending.store(true, Ordering::Relaxed);
        // The lines were not fed meanwhile: what they hold would play from a bypassed slot.
        self.clear_lines_pending.store(true, Ordering::Relaxed);
        if let Ok(slots) = self.slots.try_lock_audio() {
            for slot in slots.iter() {
                slot.deliver_pending_params();
                slot.suspend_notes();
                slot.readouts.set_zuiver(None);
            }
        }
    }

    /// Makes the audio thread reset every slot before its next `process`: a
    /// track's MIDI effects at a Stop, whose input notes end without reaching
    /// them, so a plugin holding keys (an arpeggiator) lets go.
    pub fn reset_before_next_process(&self) {
        self.reset_pending.store(true, Ordering::Relaxed);
    }

    /// Audio thread: a digest of what the chain's slots do with notes in block
    /// `serial`: which slots, in which order, which are skipped or bypass
    /// themselves, and how many restarts each went through. A MIDI effects
    /// stage force-ends its held keys when it changes (`HeldNotes`). `None`
    /// when `slots` is busy (an edit swapping it). Allocates nothing.
    pub fn note_shape(&self, serial: u64) -> Option<u64> {
        let slots = self.slots.try_lock_audio().ok()?;
        // FNV-1a over the words: order-sensitive and cheap.
        let mix = |hash: u64, word: u64| (hash ^ word).wrapping_mul(0x0000_0100_0000_01b3);
        let mut hash = 0xcbf2_9ce4_8422_2325;
        for slot in slots.iter() {
            let state = u64::from(self.skips(slot)) | u64::from(slot.is_bypassed_at(serial)) << 1;
            hash = mix(hash, Arc::as_ptr(slot) as usize as u64);
            hash = mix(hash, state);
            hash = mix(hash, u64::from(slot.restarts.load(Ordering::Relaxed)));
        }
        Some(hash)
    }

    /// Whether the chain passes `slot` dry: the chain is skipped or the
    /// slot is bypassed.
    fn skips(&self, slot: &EffectSlot) -> bool {
        self.skip_block() || slot.passes_dry()
    }

    /// Whether `slot`'s latency counts in the sums. In an audio chain always: a dry slot
    /// plays its input through its `LatencyLine`, as late as the plugin, so the delay
    /// compensation never moves with a bypass. A MIDI chain's bypassed notes pass
    /// undelayed, so a skipped slot there adds none.
    fn counts_latency(&self, slot: &EffectSlot) -> bool {
        self.role == EffectRole::Audio || !self.skips(slot)
    }

    /// Audio thread: how late the audio is at the input of the slot `slot_id`
    /// (`input_frames` for the chain plus every slot before it); `None` if the slot is not in the chain or the chain is
    /// busy.
    pub fn latency_before_slot(&self, slot_id: u64, input_frames: u32) -> Option<u32> {
        let slots = self.slots.try_lock_audio().ok()?;
        let mut late = input_frames;
        for slot in slots.iter() {
            if slot.id == slot_id {
                return Some(late);
            }
            if self.counts_latency(slot) {
                late = late.saturating_add(slot.latency.load(Ordering::Relaxed));
            }
        }
        None
    }

    /// Audio thread: how many samples the chain's input has to wait so the
    /// sidechain of every slot arrives no later than its own audio: the
    /// largest amount by which a source's latency (`source_latency(id)`)
    /// exceeds the audio's at that slot. 0 when no slot needs it.
    pub fn sidechain_wait(
        &self,
        input_frames: u32,
        source_latency: impl Fn(u64) -> Option<u32>,
    ) -> u32 {
        let Ok(slots) = self.slots.try_lock_audio() else {
            return 0;
        };
        let mut late = input_frames;
        let mut wait = 0;
        for slot in slots.iter().filter(|slot| self.counts_latency(slot)) {
            if let Some(source_late) = slot.sidechain_source().and_then(&source_latency) {
                wait = wait.max(source_late.saturating_sub(late));
            }
            late = late.saturating_add(slot.latency.load(Ordering::Relaxed));
        }
        wait
    }

    /// The chain as the GUI last edited it (a clone of the `Arc`s). GUI
    /// thread; never locks `slots`.
    pub fn snapshot(&self) -> Vec<Arc<EffectSlot>> {
        self.gui_slots.lock_ignore_poison().clone()
    }

    /// Runs `f` on the chain as the GUI last edited it, without cloning.
    /// GUI thread; never locks `slots`.
    pub fn with_slots<R>(&self, f: impl FnOnce(&[Arc<EffectSlot>]) -> R) -> R {
        f(&self.gui_slots.lock_ignore_poison())
    }

    /// See `audio::AudioEngine::reactivate_plugins`: re-activates every
    /// slot at `rate`, standing in for the audio thread (no stream runs),
    /// and re-queries its latency. Returns how many refused.
    pub fn reactivate_all(&self, rate: u32) -> usize {
        let mut refused = 0;
        for slot in self.snapshot() {
            let ok = crate::lock::as_audio_thread(|| match slot.processor.try_lock_audio() {
                Ok(mut processor) => processor.reactivate(rate),
                Err(_) => false,
            });
            refused += usize::from(!ok);
            slot.restarts.fetch_add(1, Ordering::Relaxed);
            if let Some(latency) = slot.with_native_gui_mut(|gui| gui.query_latency()) {
                slot.store_latency(crate::audio::clamp_plugin_latency(
                    latency,
                    &slot.display_name,
                ));
            }
        }
        refused
    }

    /// Changes the chain: `f` edits the GUI mirror, then a clone of the
    /// result replaces what the audio thread renders, under `slots`' lock
    /// held only for that swap. The swap happens while the mirror is still
    /// locked, so two concurrent edits can't publish out of order and leave
    /// the audio list behind the mirror; the audio thread never takes the
    /// mirror lock, so that costs it nothing. The previous list (and any
    /// slot `f` removed that nothing else holds) is dropped after both
    /// locks are released, so a plugin's teardown never runs under either.
    /// Instantiate plugins before calling this, never inside `f`.
    pub fn edit<R>(&self, f: impl FnOnce(&mut Vec<Arc<EffectSlot>>) -> R) -> R {
        let mut gui = self.gui_slots.lock_ignore_poison();
        let result = f(&mut gui);
        if self.role == EffectRole::Midi {
            for slot in gui.iter() {
                if !slot.in_midi_chain.swap(true, Ordering::Relaxed) {
                    slot.rebuild_latency_line();
                }
            }
        }
        let previous = std::mem::replace(&mut *self.slots.lock_structural(), gui.clone());
        self.slot_count.store(gui.len(), Ordering::Relaxed);
        drop(gui);
        drop(previous);
        result
    }

    /// The audio thread's view, `try_lock`ed; a miss means an `edit` is
    /// swapping right now.
    /// Tests only: the chain's `slots` lock, for holding it the way a busy
    /// audio thread would.
    #[cfg(test)]
    pub fn slots_mutex_for_test(&self) -> &AudioMutex<Vec<Arc<EffectSlot>>> {
        &self.slots
    }

    pub fn try_audio_slots(&self) -> Result<MutexGuard<'_, Vec<Arc<EffectSlot>>>, WouldBlock> {
        self.slots.try_lock_audio()
    }

    /// Sum of every slot's latency (`counts_latency`), from the slots' atomics.
    /// If `slots` is busy (an `edit` is swapping it), the previous sum:
    /// never 0, which would jump delay compensation on every other track.
    /// Audio thread.
    pub fn total_latency_samples(&self) -> u32 {
        let Ok(slots) = self.slots.try_lock_audio() else {
            return self.last_total_latency.load(Ordering::Relaxed);
        };
        let total = slots
            .iter()
            .filter(|slot| self.counts_latency(slot))
            .map(|slot| slot.latency.load(Ordering::Relaxed))
            .fold(0, u32::saturating_add);
        self.last_total_latency.store(total, Ordering::Relaxed);
        total
    }

    /// `total_latency_samples` for the GUI: the same rule, read from the GUI's copy of the
    /// chain, so it takes no audio lock and writes no cache.
    pub fn gui_latency_samples(&self) -> u32 {
        self.with_slots(|slots| {
            slots
                .iter()
                .filter(|slot| self.counts_latency(slot))
                .map(|slot| slot.latency.load(Ordering::Relaxed))
                .fold(0, u32::saturating_add)
        })
    }

    /// Audio thread, once per block: resets every effect in the chain,
    /// bypassed ones included, the first block after `AudioEngine::panic`
    /// raised `generation`. A busy chain or slot is tried again next block
    /// (the whole chain: a second reset is harmless).
    pub fn apply_panic(&self, generation: u64) {
        if self.panic_applied.load(Ordering::Relaxed) == generation {
            return;
        }
        let Ok(slots) = self.slots.try_lock_audio() else {
            return;
        };
        let mut all = true;
        for slot in slots.iter() {
            match slot.processor.try_lock_audio() {
                Ok(mut processor) => processor.reset(),
                Err(_) => all = false,
            }
        }
        if all {
            self.panic_applied.store(generation, Ordering::Relaxed);
        }
    }

    /// Audio thread, for a chain that isn't processed this block (its
    /// track is muted): see `Effect::deliver_pending_params`.
    pub fn deliver_pending_params(&self) {
        if let Ok(slots) = self.slots.try_lock_audio() {
            for slot in slots.iter() {
                slot.deliver_pending_params();
            }
        }
    }

    /// Main thread, while no stream runs (before a render): empties every slot's latency line,
    /// so audio from before does not come out of it.
    pub(crate) fn clear_latency_lines(&self) {
        self.with_slots(|slots| {
            for slot in slots {
                let dry = self.skips(slot);
                if let Some(line) = slot.latency_line.lock_ignore_poison().as_mut() {
                    line.clear(dry);
                }
            }
        });
    }

    /// Audio thread, once per block, for a chain no stage processes (a
    /// track's MIDI effects chain in a block without its note stage: muted,
    /// empty, off or with nothing to feed): a pending
    /// panic resets its slots and their pending parameter values go out,
    /// which also acknowledges a restart's suspend request, so a slot there
    /// follows edits and restarts. `try_lock` only, allocates nothing.
    pub fn idle_block(&self, panic_generation: u64) {
        self.apply_panic(panic_generation);
        self.deliver_pending_params();
    }

    /// Calls `f` with every track id some slot uses as its sidechain
    /// source (audio thread, `try_lock`).
    pub fn for_each_sidechain_source(&self, mut f: impl FnMut(u64)) {
        let Ok(slots) = self.slots.try_lock_audio() else {
            return;
        };
        for id in slots.iter().filter_map(|slot| slot.sidechain_source()) {
            f(id);
        }
    }

    /// `process_with_notes` for a chain whose slots take no notes (tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &self,
        buffer: &mut [f32],
        channels: usize,
        sample_rate: u32,
        transport: &crate::instrument::TransportInfo,
        playhead_samples: u64,
        lateness: InputLateness,
        sidechain_scratch: &mut Vec<f32>,
        sidechain_lookup: &mut dyn FnMut(u64, &mut Vec<f32>) -> Option<u32>,
    ) -> u32 {
        self.process_with_notes(
            buffer,
            channels,
            sample_rate,
            &crate::tempo_map::TempoMap::flat(f64::from(transport.tempo_bpm)),
            transport,
            playhead_samples,
            lateness,
            sidechain_scratch,
            sidechain_lookup,
            &mut ChainTaps {
                lookup: &mut |_, _| None,
                dropped: &UNCOUNTED_DROPS,
                bad_audio: &UNCOUNTED_DROPS,
                epoch: 0,
                seeked: false,
                rendering: false,
            },
        )
    }

    /// `sidechain_lookup(source_track_id, scratch)` fills `scratch` with
    /// that track's latest block and returns how late that block is
    /// against the song (`None` if it could not fill it); `scratch` is
    /// caller-owned and reused so nothing allocates here.
    ///
    /// `lateness` is how late the chain's input is. Each slot gets the
    /// transport the audio it receives belongs to (`TransportInfo::delayed`
    /// by the input plus the slots before it), and its
    /// sidechain tap is delayed by the difference between the two, so the
    /// detector hears the source at the moment the slot's own audio does.
    /// A source later than the audio cannot be waited for here (the
    /// caller makes the input wait, `sidechain_wait`); if one still is, the
    /// tap is used as it is and `sidechain_misaligned_blocks` counts it.
    ///
    /// Returns how many `try_lock`s missed this block (the whole chain, or
    /// one slot, passed the signal through dry), for the caller to add to
    /// `DropoutCounters::lost_effect_lock`; the chain itself holds no
    /// shared counter.
    ///
    /// A slot with a MIDI source gets that track's notes (`ChainTaps`),
    /// delayed by its own `slot_late` less the notes' own lateness, as the
    /// sidechain is (`note_input`); a source later than the slot counts in
    /// `sidechain_misaligned_blocks` too.
    #[allow(clippy::too_many_arguments)]
    pub fn process_with_notes(
        &self,
        buffer: &mut [f32],
        channels: usize,
        sample_rate: u32,
        map: &crate::tempo_map::TempoMap,
        transport: &crate::instrument::TransportInfo,
        playhead_samples: u64,
        lateness: InputLateness,
        sidechain_scratch: &mut Vec<f32>,
        sidechain_lookup: &mut dyn FnMut(u64, &mut Vec<f32>) -> Option<u32>,
        taps: &mut ChainTaps,
    ) -> u32 {
        let block = ChainBlock {
            frames: buffer.len().checked_div(channels).unwrap_or(0),
            sample_rate,
            map,
            transport,
            playhead_samples,
            lateness,
        };
        self.walk_slots(&block, |mut visit| {
            let slot = visit.slot();
            let mut line = visit.take_line();
            if let Some(line) = &mut line {
                line.feed(buffer, channels);
            }
            if matches!(visit, SlotVisit::Skipped(..)) {
                if let Some(line) = line {
                    line.finish(buffer, channels, sample_rate);
                }
                return;
            }
            let tap = slot
                .spectrum_tap
                .as_ref()
                .filter(|t| t.layout.is_fed(transport.playing, taps.rendering));
            if let Some(tap) = tap {
                // A pair tap's post capture overwrites the same lanes.
                if tap.layout != TapLayout::StereoPair {
                    tap.capture_pre(buffer, channels);
                }
            }
            let processed = match visit {
                SlotVisit::Run(mut run) => {
                    let slot_late = run.slot_late;
                    if slot.midi.get().is_some() || slot.note_input_busy.load(Ordering::Relaxed) {
                        let block = crate::note_input::NoteBlock {
                            source: slot.midi.get(),
                            pick_epoch: slot.midi_epoch.load(Ordering::Relaxed),
                            slot_late,
                            frame_clock: transport.frame_clock,
                            frames: buffer.len() / channels.max(1),
                            playing: transport.playing,
                            epoch: taps.epoch,
                            seeked: taps.seeked,
                            bypassed: slot.is_bypassed_at(transport.block_serial),
                        };
                        slot.feed_notes(
                            run.processor,
                            &block,
                            taps,
                            &self.sidechain_misaligned_blocks,
                        );
                    }
                    let source_late = slot
                        .sidechain_source()
                        .and_then(|id| sidechain_lookup(id, sidechain_scratch));
                    let has_sidechain = source_late.is_some();
                    if let Some(source_late) = source_late {
                        self.align_sidechain(
                            slot,
                            sidechain_scratch,
                            channels,
                            slot_late,
                            source_late,
                        );
                    }
                    let sidechain = has_sidechain.then_some(sidechain_scratch.as_slice());
                    if let Some(tap) = tap {
                        tap.capture_sidechain(sidechain, buffer.len() / channels.max(1), channels);
                    }
                    run.timed(|processor| {
                        processor.process_with_sidechain(buffer, sidechain, channels, sample_rate)
                    });
                    if slot.audio_guard.screen(buffer, channels, taps.bad_audio) {
                        // The first bad block of an episode: the plugin's state may hold the
                        // NaN; the same reset a Stop gives.
                        run.processor.reset();
                    }
                    true
                }
                SlotVisit::Missed(..) | SlotVisit::Skipped(..) => {
                    if let Some(tap) = tap {
                        tap.capture_sidechain(None, buffer.len() / channels.max(1), channels);
                    }
                    false
                }
            };
            if let Some(line) = line {
                line.finish(buffer, channels, sample_rate);
            }
            if let Some(tap) = tap {
                tap.push_post(buffer, channels);
                // The phase the plugin just reported belongs to this
                // block's last frame, which is the tap's newest.
                if processed {
                    let frames = tap.frames_pushed();
                    slot.readouts.publish_envelope_stamp(frames);
                    // The meter value `publish_readouts` just read is
                    // this block's gain; the stamp places it on the
                    // tap's audio for a scrolling scope.
                    if let Some(gain_db) = slot.readouts.gain_reduction_db() {
                        slot.readouts.push_gain(frames, gain_db);
                    }
                }
            }
        })
    }

    /// Audio thread: a MIDI effects chain run on one block's notes. `notes`
    /// goes in (time order, offsets into the block) and holds the chain's
    /// output afterwards; `spare` is the second list the slots alternate
    /// with. Each slot gets the notes so far (`set_notes`), processes
    /// `silence` (cleared first, its audio discarded) and hands back what it
    /// sent (`take_notes`), which the next slot gets. A slot passes its
    /// input through unchanged when it is skipped (bypassed, the chain
    /// off), has no note output (a missing slot, a sandboxed one whose child died) or its
    /// lock is missed. Returns the missed `try_lock`s, for
    /// `DropoutCounters::lost_effect_lock`; the lists' drop counts are the
    /// caller's to read.
    pub fn process_notes(
        &self,
        notes: &mut crate::note_log::NoteList,
        spare: &mut crate::note_log::NoteList,
        silence: &mut [f32],
        channels: usize,
        block: &ChainBlock,
    ) -> u32 {
        self.walk_slots(block, |visit| {
            let SlotVisit::Run(mut run) = visit else {
                return;
            };
            if !run.processor.has_note_output() {
                // Nothing would come back: not called, as a skipped slot.
                run.processor.deliver_pending_params();
                return;
            }
            silence.fill(0.0);
            run.processor.set_notes(notes.events());
            spare.clear();
            run.timed(|processor| processor.process(silence, channels, block.sample_rate));
            run.processor.take_notes(spare);
            std::mem::swap(notes, spare);
        })
    }

    /// The per-slot walk both runners share: the chain's lock (a miss counts
    /// one), a reset pending since the chain was turned on, the skip rule
    /// (a skipped slot gets its pending params and its incoming notes
    /// suspended, nothing else), each slot's lock (a miss counts one) and
    /// its transport, delayed by the latency before it. `visit` does the
    /// slot's own work. Returns the missed `try_lock`s (a missed latency line included).
    fn walk_slots(&self, block: &ChainBlock, mut visit: impl FnMut(SlotVisit<'_>)) -> u32 {
        let mut missed = 0;
        let Ok(slots) = self.slots.try_lock_audio() else {
            return 1;
        };
        if self.is_enabled() && self.reset_pending.load(Ordering::Relaxed) {
            let mut all = true;
            let clear_lines = self.clear_lines_pending.load(Ordering::Relaxed);
            for slot in slots.iter() {
                match slot.processor.try_lock_audio() {
                    Ok(mut processor) => processor.reset(),
                    Err(_) => all = false,
                }
                if clear_lines {
                    match slot.latency_line.try_lock_ignore_poison() {
                        Ok(mut line) => {
                            if let Some(line) = line.as_mut() {
                                line.clear_at_next_block();
                            }
                        }
                        Err(_) => all = false,
                    }
                }
            }
            if all {
                self.clear_lines_pending.store(false, Ordering::Relaxed);
                self.reset_pending.store(false, Ordering::Relaxed);
            }
        }
        let ChainBlock {
            frames,
            sample_rate,
            map,
            transport,
            playhead_samples,
            lateness,
        } = *block;
        // The block's real-time budget, for each slot's CPU-load reading.
        let budget_secs = frames as f64 / sample_rate.max(1) as f64;
        let mut late = lateness.frames;
        for slot in slots.iter() {
            let dry = self.skips(slot);
            let slot_late = late;
            if self.counts_latency(slot) {
                late = late.saturating_add(slot.latency.load(Ordering::Relaxed));
            }
            // A MIDI chain's slots never use their lines: their notes are not audio.
            let mut guard = None;
            if self.role == EffectRole::Audio {
                match slot.latency_line.try_lock_ignore_poison() {
                    Ok(taken) => guard = Some(taken),
                    Err(_) => {
                        missed += 1;
                        if dry {
                            // No line to delay the bypassed input: as a missed processor.
                            visit(SlotVisit::Missed(slot, None));
                            continue;
                        }
                    }
                }
            }
            let mut line = guard.as_deref_mut().and_then(Option::as_mut);
            let runs = match line.as_deref_mut() {
                Some(line) => line.begin(dry),
                None => !dry,
            };
            if !runs {
                slot.deliver_pending_params();
                // The plugin is not called, so its notes end with the
                // next call.
                slot.suspend_notes();
                // Nothing refreshes its readout now: the panel must not show a stale pitch.
                slot.readouts.set_zuiver(None);
                if line.is_some() {
                    visit(SlotVisit::Skipped(slot, line));
                }
                continue;
            }
            let Ok(mut processor) = slot.processor.try_lock_audio() else {
                missed += 1;
                if let Some(line) = line.as_deref_mut() {
                    line.missed();
                }
                visit(SlotVisit::Missed(slot, line));
                continue;
            };
            if line.as_deref_mut().is_some_and(LatencyLine::take_reset) {
                processor.reset();
            }
            if slot_late == 0 {
                processor.set_transport(transport, playhead_samples);
            } else {
                let delayed =
                    transport.delayed(map, slot_late, sample_rate, lateness.frames_since_wrap);
                processor.set_transport(&delayed, delayed.playhead_samples);
            }
            visit(SlotVisit::Run(SlotRun {
                slot,
                processor: &mut **processor,
                slot_late,
                budget_secs,
                line,
            }));
        }
        missed
    }

    /// Delays the tap in `scratch` by how much later the slot's audio is
    /// than the tap (`slot_late - source_late`).
    fn align_sidechain(
        &self,
        slot: &EffectSlot,
        scratch: &mut [f32],
        channels: usize,
        slot_late: u32,
        source_late: u32,
    ) {
        use crate::audio::stereo_delay::MAX_ALIGN_FRAMES;
        let wanted = slot_late.saturating_sub(source_late) as usize;
        if source_late > slot_late || wanted > MAX_ALIGN_FRAMES {
            self.sidechain_misaligned_blocks
                .fetch_add(1, Ordering::Relaxed);
        }
        if let Ok(mut delay) = slot.sidechain_delay.try_lock_ignore_poison() {
            if let Some(delay) = delay.as_mut() {
                delay.process(scratch, channels, wanted);
            }
        }
    }
}

#[cfg(test)]
mod sidechain_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Records the sidechain slice it was handed (allocates; not for the
    /// allocation test).
    struct RecordingEffect {
        last_sidechain: Mutex<Option<Vec<f32>>>,
    }
    impl Effect for RecordingEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn process_with_sidechain(
            &mut self,
            _buffer: &mut [f32],
            sidechain: Option<&[f32]>,
            _channels: usize,
            _sample_rate: u32,
        ) {
            *self.last_sidechain.lock_ignore_poison() = sidechain.map(|s| s.to_vec());
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Alloc-free: records only the sidechain length.
    struct LenRecordingEffect {
        last_sidechain_len: AtomicUsize,
    }
    impl Effect for LenRecordingEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn process_with_sidechain(
            &mut self,
            _buffer: &mut [f32],
            sidechain: Option<&[f32]>,
            _channels: usize,
            _sample_rate: u32,
        ) {
            self.last_sidechain_len
                .store(sidechain.map(|s| s.len()).unwrap_or(0), Ordering::Relaxed);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn chain_with_sidechain_slot(processor: Box<dyn Effect>, sidechain_source: u64) -> EffectChain {
        let chain = EffectChain::new();
        let slot = EffectSlot::new(
            "Test".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            processor,
            None,
        );
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(sidechain_source));
        chain.edit(|slots| slots.push(slot));
        chain
    }

    #[test]
    fn process_reports_every_missed_lock() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 42);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let mut buffer = vec![0.0f32; 8];
        let mut scratch = Vec::new();
        let mut process = |chain: &EffectChain| {
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport,
                0,
                InputLateness::NONE,
                &mut scratch,
                &mut |_, _| None,
            )
        };
        assert_eq!(process(&chain), 0);

        let slot = chain.snapshot()[0].clone();
        {
            let _busy = slot.processor.lock_for_test();
            assert_eq!(process(&chain), 1, "a busy slot is one miss");
        }
        let _busy = chain.slots.lock_for_test();
        assert_eq!(process(&chain), 1, "a busy chain is one miss");
    }

    /// Latency never needs a slot's processor, and a busy chain reads the
    /// last sum, never 0.
    #[test]
    fn latency_sums_the_slot_atomics_and_survives_a_busy_chain() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 42);
        let slot = chain.snapshot()[0].clone();
        slot.store_latency(128);
        {
            let _busy = slot.processor.lock_for_test();
            assert_eq!(chain.total_latency_samples(), 128);
        }
        slot.set_bypassed(true);
        assert_eq!(
            chain.total_latency_samples(),
            128,
            "a bypassed slot keeps its latency"
        );
        slot.set_bypassed(false);
        assert_eq!(chain.total_latency_samples(), 128);
        let _busy = chain.slots.lock_for_test();
        assert_eq!(chain.total_latency_samples(), 128, "the last sum");
    }

    #[test]
    fn sidechain_slice_reaches_the_processor_with_the_right_values() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 42);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let mut buffer = vec![0.0f32; 8];
        let mut scratch = Vec::new();
        let source_signal = vec![0.5f32; 8];
        let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
            if id != 42 {
                return None;
            }
            scratch.clear();
            scratch.extend_from_slice(&source_signal);
            Some(0)
        };
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut lookup,
        );

        let slots = chain.snapshot();
        let captured = slots[0]
            .processor
            .lock_for_test()
            .as_any_mut()
            .downcast_mut::<RecordingEffect>()
            .unwrap()
            .last_sidechain
            .lock_ignore_poison()
            .clone();
        assert_eq!(
            captured,
            Some(vec![0.5f32; 8]),
            "expected the exact sidechain samples the lookup provided to reach the processor"
        );
    }

    #[test]
    fn no_sidechain_source_means_the_processor_sees_none() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = EffectChain::new();
        let slot = EffectSlot::new(
            "Test".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(effect),
            None,
        );
        // No `set_sidechain_source` call — this slot never asks for one.
        chain.edit(|slots| slots.push(slot));
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let mut buffer = vec![0.0f32; 8];
        let mut scratch = Vec::new();
        let mut lookup = |_id: u64, _scratch: &mut Vec<f32>| -> Option<u32> {
            panic!("the lookup must never be called for a slot with no sidechain_source")
        };
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut lookup,
        );
    }

    /// After the first call grows `sidechain_scratch`, later calls with
    /// the same block size must not allocate — proven with the counting
    /// allocator.
    #[test]
    fn sidechain_scratch_reuse_allocates_nothing_after_the_first_call() {
        let effect = LenRecordingEffect {
            last_sidechain_len: AtomicUsize::new(0),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 7);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let source_signal = vec![0.25f32; 1024];
        let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
            if id != 7 {
                return None;
            }
            if scratch.len() != source_signal.len() {
                scratch.resize(source_signal.len(), 0.0);
            }
            scratch.copy_from_slice(&source_signal);
            Some(0)
        };
        let mut scratch = Vec::new();

        // Warm-up: `scratch` grows once, deliberately excluded from the count.
        let mut buffer = vec![0.0f32; 1024];
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut lookup,
        );

        let before = alloc_counter::thread_alloc_count();
        for _ in 0..50 {
            // Reused, not reallocated, so the count measures only `process`.
            buffer.fill(0.0);
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport,
                0,
                InputLateness::NONE,
                &mut scratch,
                &mut lookup,
            );
        }
        let after = alloc_counter::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated calls with a stable block size — the reused sidechain_scratch buffer should never need to grow again after the first call");
    }

    /// A sidechain tap carries the exact sidechain signal the slot was
    /// handed (mono-downmixed), frame-aligned with pre and post, flags
    /// whether one was connected, and allocates nothing on the audio
    /// side.
    #[test]
    fn a_sidechain_tap_carries_the_sidechain_samples() {
        let tap = SpectrumTap::new(TapLayout::Sidechain);
        let chain = EffectChain::new();
        let slot = EffectSlot::new(
            "Test".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(LenRecordingEffect {
                last_sidechain_len: AtomicUsize::new(0),
            }),
            Some(tap.clone()),
        );
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(9));
        chain.edit(|slots| slots.push(slot));
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        const FRAMES: usize = 64;
        // Stereo sidechain: left `i`, right `i + 2`, so the downmix is
        // `i + 1`, told apart from the main signal (`0.5`).
        let source: Vec<f32> = (0..FRAMES)
            .flat_map(|i| [i as f32, i as f32 + 2.0])
            .collect();
        let connected = std::cell::Cell::new(true);
        let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
            if id != 9 || !connected.get() {
                return None;
            }
            if scratch.len() != source.len() {
                scratch.resize(source.len(), 0.0);
            }
            scratch.copy_from_slice(&source);
            Some(0)
        };
        let mut scratch = Vec::new();
        let mut buffer = vec![0.5f32; FRAMES * 2];
        let mut run = |lookup: &mut dyn FnMut(u64, &mut Vec<f32>) -> Option<u32>| {
            buffer.fill(0.5);
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport,
                0,
                InputLateness::NONE,
                &mut scratch,
                lookup,
            )
        };
        run(&mut lookup);
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..10 {
            run(&mut lookup);
        }
        assert_eq!(
            alloc_counter::thread_alloc_count(),
            before,
            "the tap allocates nothing on the audio side"
        );
        assert!(tap.sidechain_connected());

        let (mut pre, mut post, mut sc) = ([0.0f32; FRAMES], [0.0f32; FRAMES], [0.0f32; FRAMES]);
        assert_eq!(
            tap.copy_latest_with_sidechain(&mut pre, &mut post, &mut sc),
            FRAMES
        );
        for i in 0..FRAMES {
            assert_eq!(sc[i], i as f32 + 1.0, "sidechain[{i}]");
            assert_eq!((pre[i], post[i]), (0.5, 0.5), "pre/post[{i}]");
        }

        connected.set(false);
        run(&mut lookup);
        assert!(!tap.sidechain_connected());
        tap.copy_latest_with_sidechain(&mut pre, &mut post, &mut sc);
        assert_eq!(sc, [0.0; FRAMES], "no sidechain this block: zeros");
    }
}

#[cfg(test)]
mod automation_taper_tests {
    use super::*;

    fn frequency_control() -> EffectControl {
        EffectControl::new(
            "Cutoff".to_string(),
            Arc::new(AtomicF32::new(20.0)),
            20.0,
            20_000.0,
            20.0,
        )
    }

    /// Automation's 50 % is the knob's middle: on a log frequency knob
    /// that's the geometric mean of the range, as `ParamCell` (the
    /// instrument path) writes it too.
    #[test]
    fn half_way_on_a_log_knob_is_the_geometric_mean() {
        let control = frequency_control();
        control.range.set_taper(Taper::Log);
        let geometric_mean = (20.0f32 * 20_000.0).sqrt();
        control.apply_automated_percent(50.0);
        assert!((control.value.get() - geometric_mean).abs() < 0.1);
        control.value.set(20.0);
        control.cell().apply_automated_percent(50.0);
        assert!((control.value.get() - geometric_mean).abs() < 0.1);
        // Each tenth of the travel is one octave, as the knob turns.
        control.apply_automated_percent(10.0);
        assert!((control.value.get() / 40.0 - 1.0).abs() < 0.025);
    }

    /// Undeclared or linear: 50 % is the midpoint, as before.
    #[test]
    fn a_linear_or_undeclared_control_scales_linearly() {
        let control = frequency_control();
        assert_eq!(control.range.declared_taper(), None);
        control.apply_automated_percent(50.0);
        assert_eq!(control.value.get(), 10_010.0);
        control.range.set_taper(Taper::Linear);
        control.apply_automated_percent(25.0);
        assert_eq!(control.value.get(), 20.0 + 0.25 * 19_980.0);
    }

    /// Every clone shares the declared taper, as it shares the range.
    #[test]
    fn a_clone_sees_the_declared_taper() {
        let control = frequency_control();
        let clone = control.clone();
        control.range.set_taper(Taper::AdsrTime);
        assert_eq!(clone.range.taper(), Taper::AdsrTime);
    }
}

#[cfg(test)]
mod user_edit_tests {
    use super::*;

    fn control() -> EffectControl {
        EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        )
    }

    #[test]
    fn apply_user_edit_latches_writes_and_records_the_touch() {
        let control = control();
        let _ = crate::parameters::take_pending_touch();
        crate::parameters::apply_user_edit(&control, 0.8);
        assert_eq!(control.value.get(), 0.8);
        assert!(control.is_automation_overridden());
        assert!(crate::parameters::take_pending_touch().is_some());
    }

    #[test]
    fn latched_for_keeps_the_latch_only_when_the_write_lands() {
        let control = control();
        assert_eq!(control.latched_for(|| None::<()>), None);
        assert!(
            !control.is_automation_overridden(),
            "a declined write takes the latch back"
        );
        assert_eq!(
            control.latched_for(|| {
                assert!(
                    control.is_automation_overridden(),
                    "latched before the write"
                );
                Some(1)
            }),
            Some(1)
        );
        assert!(control.is_automation_overridden());
    }
}

#[cfg(test)]
mod bundled_effect_kind_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn every_kind_round_trips_through_its_own_plugin_id() {
        for kind in BundledEffectKind::ALL {
            assert_eq!(
                BundledEffectKind::from_plugin_id(kind.plugin_id()),
                Some(kind)
            );
        }
        assert_eq!(
            BundledEffectKind::from_plugin_id("com.example.not-ours"),
            None
        );
    }

    #[test]
    fn only_clap_sources_resolve_to_a_bundled_kind() {
        let clap = PluginSource::Clap {
            path: PathBuf::new(),
            plugin_id: crate::BUNDLED_GATE_ID.to_string(),
        };
        assert_eq!(clap.bundled_kind(), Some(BundledEffectKind::Gate));
        let ladspa = PluginSource::Ladspa {
            path: PathBuf::new(),
            index: 0,
        };
        assert_eq!(ladspa.bundled_kind(), None);
    }
}

#[cfg(test)]
mod chain_mirror_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    /// Does nothing; `id` tells slots apart.
    struct NullEffect;
    impl Effect for NullEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Records, when dropped, whether either of the chain's locks was held.
    struct DropProbe {
        chain: Arc<EffectChain>,
        locked_at_drop: Arc<AtomicBool>,
    }
    impl Effect for DropProbe {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    impl Drop for DropProbe {
        fn drop(&mut self) {
            let locked = self.chain.try_audio_slots().is_err()
                || self.chain.gui_slots.try_lock_ignore_poison().is_err();
            self.locked_at_drop.store(locked, Ordering::Relaxed);
        }
    }

    fn slot(processor: Box<dyn Effect>) -> Arc<EffectSlot> {
        EffectSlot::new(
            "Test".to_string(),
            PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            processor,
            None,
        )
    }

    fn ids(slots: &[Arc<EffectSlot>]) -> Vec<u64> {
        slots.iter().map(|s| s.id).collect()
    }

    fn assert_in_sync(chain: &EffectChain) {
        let audio = chain
            .try_audio_slots()
            .expect("nothing holds the audio lock");
        assert_eq!(ids(&chain.snapshot()), ids(&audio));
    }

    #[test]
    fn the_mirror_and_the_audio_list_agree_after_add_remove_and_reorder() {
        let chain = EffectChain::new();
        let (a, b, c) = (
            slot(Box::new(NullEffect)),
            slot(Box::new(NullEffect)),
            slot(Box::new(NullEffect)),
        );
        chain.edit(|s| s.extend([a.clone(), b.clone(), c.clone()]));
        assert_in_sync(&chain);
        assert_eq!(ids(&chain.snapshot()), vec![a.id, b.id, c.id]);

        chain.edit(|s| {
            let moved = s.remove(0);
            s.insert(2, moved);
        });
        assert_in_sync(&chain);
        assert_eq!(ids(&chain.snapshot()), vec![b.id, c.id, a.id]);

        let removed = chain.edit(|s| s.remove(1));
        assert_eq!(removed.id, c.id);
        assert_in_sync(&chain);
        assert_eq!(ids(&chain.snapshot()), vec![b.id, a.id]);
    }

    /// While an `edit` closure runs (standing in for slow work, which must
    /// never happen inside it anyway), the audio thread's `try_lock` keeps
    /// succeeding: `slots` is taken only for the swap afterwards.
    #[test]
    fn edit_never_holds_the_audio_lock_while_its_closure_runs() {
        let chain = Arc::new(EffectChain::new());
        let in_closure = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let misses_in_closure = Arc::new(AtomicUsize::new(0));
        let tries_in_closure = Arc::new(AtomicUsize::new(0));
        let audio = {
            let (chain, in_closure, done) = (chain.clone(), in_closure.clone(), done.clone());
            let (misses, tries) = (misses_in_closure.clone(), tries_in_closure.clone());
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let inside = in_closure.load(Ordering::Acquire);
                    let missed = chain.try_audio_slots().is_err();
                    // Only count a miss that began and ended inside the closure.
                    if inside && in_closure.load(Ordering::Acquire) {
                        tries.fetch_add(1, Ordering::Relaxed);
                        if missed {
                            misses.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            })
        };
        let new_slot = slot(Box::new(NullEffect));
        chain.edit(|s| {
            in_closure.store(true, Ordering::Release);
            std::thread::sleep(std::time::Duration::from_millis(50));
            s.push(new_slot);
            in_closure.store(false, Ordering::Release);
        });
        done.store(true, Ordering::Release);
        audio.join().unwrap();
        assert!(
            tries_in_closure.load(Ordering::Relaxed) > 0,
            "the audio side really tried"
        );
        assert_eq!(misses_in_closure.load(Ordering::Relaxed), 0);
        assert_eq!(chain.try_audio_slots().unwrap().len(), 1);
    }

    #[test]
    fn a_removed_slot_is_dropped_outside_every_chain_lock() {
        let chain = Arc::new(EffectChain::new());
        let locked_at_drop = Arc::new(AtomicBool::new(true));
        chain.edit(|s| {
            s.push(slot(Box::new(DropProbe {
                chain: chain.clone(),
                locked_at_drop: locked_at_drop.clone(),
            })))
        });
        let removed = chain.edit(|s| s.remove(0));
        drop(removed);
        assert!(!locked_at_drop.load(Ordering::Relaxed));

        // Even one discarded inside the closure: the audio list still holds
        // it until `edit` drops that list after releasing the lock.
        locked_at_drop.store(true, Ordering::Relaxed);
        chain.edit(|s| {
            s.push(slot(Box::new(DropProbe {
                chain: chain.clone(),
                locked_at_drop: locked_at_drop.clone(),
            })))
        });
        chain.edit(|s| {
            s.remove(0);
        });
        assert!(!locked_at_drop.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod control_flags_tests {
    use super::*;
    use clap_abi::*;

    #[test]
    fn clap_flags_map_one_to_one() {
        let f = ControlFlags::from_clap(
            CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM,
        );
        assert!(f.hidden() && f.stepped() && f.is_enum());
        assert!(!f.read_only() && !f.bypass() && !f.periodic() && !f.automatable());
        let f = ControlFlags::from_clap(
            CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_BYPASS | CLAP_PARAM_IS_PERIODIC,
        );
        assert!(f.read_only() && f.bypass() && f.periodic() && !f.hidden());
        assert!(ControlFlags::from_clap(CLAP_PARAM_IS_AUTOMATABLE).automatable());
        assert_eq!(ControlFlags::from_clap(0), ControlFlags(0));
    }

    #[test]
    fn vst3_flags_map_what_exists_and_a_new_control_is_automatable() {
        let f = ControlFlags::from_vst3(1 | 2 | 16 | (1 << 16), 0);
        assert!(f.automatable() && f.read_only() && f.hidden() && f.bypass());
        assert!(!f.stepped());
        let toggle = ControlFlags::from_vst3(1, 1);
        assert!(toggle.stepped() && !toggle.is_enum());
        let list = ControlFlags::from_vst3(vst3_abi::PARAM_IS_LIST, 3);
        assert!(list.stepped() && list.is_enum());
        assert!(ControlFlags::from_vst3(vst3_abi::PARAM_IS_PROGRAM_CHANGE, 9).hidden());
        let control = EffectControl::new(
            "x".into(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        );
        assert!(control.flags().automatable());
    }
}

#[cfg(test)]
mod chain_power_tests {
    use super::*;

    #[derive(Default)]
    struct Counts {
        process: AtomicUsize,
        deliver: AtomicUsize,
        reset: AtomicUsize,
    }

    /// Halves the signal and counts every call it gets.
    struct CountingEffect(Arc<Counts>);
    impl Effect for CountingEffect {
        fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            self.0.process.fetch_add(1, Ordering::Relaxed);
            buffer.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn deliver_pending_params(&mut self) {
            self.0.deliver.fetch_add(1, Ordering::Relaxed);
        }
        fn reset(&mut self) {
            self.0.reset.fetch_add(1, Ordering::Relaxed);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn chain_of(latencies: &[u32]) -> (EffectChain, Vec<Arc<Counts>>) {
        let chain = EffectChain::new();
        let mut counts = Vec::new();
        for latency in latencies {
            let c = Arc::new(Counts::default());
            let slot = EffectSlot::new(
                "Test".to_string(),
                PluginSource::Ladspa {
                    path: std::path::PathBuf::new(),
                    index: 0,
                },
                Vec::new(),
                Box::new(CountingEffect(c.clone())),
                None,
            );
            slot.store_latency(*latency);
            chain.edit(|slots| slots.push(slot));
            counts.push(c);
        }
        (chain, counts)
    }

    fn run(chain: &EffectChain, buffer: &mut [f32]) {
        let transport = crate::instrument::TransportInfo::default();
        let mut scratch = Vec::new();
        chain.process(
            buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut |_, _| None,
        );
    }

    #[test]
    fn a_chain_that_is_off_passes_the_buffer_untouched_and_calls_no_process() {
        // No latency: a latent slot would play its line (`bypass_latency_tests`).
        let (chain, counts) = chain_of(&[0, 0]);
        chain.set_enabled(false);
        let original = [0.25f32, -0.5, 0.75, 1.0];
        let mut buffer = original;
        run(&chain, &mut buffer);
        assert_eq!(buffer, original);
        for c in &counts {
            assert_eq!(c.process.load(Ordering::Relaxed), 0);
            assert_eq!(c.deliver.load(Ordering::Relaxed), 1, "params still arrive");
        }
        chain.set_enabled(true);
        run(&chain, &mut buffer);
        assert_eq!(buffer[0], 0.0625);
    }

    #[test]
    fn a_chain_that_is_off_still_counts_every_slots_latency() {
        let (chain, _) = chain_of(&[10, 20]);
        let second = chain.snapshot()[1].id;
        assert_eq!(chain.total_latency_samples(), 30);
        assert_eq!(chain.latency_before_slot(second, 5), Some(15));
        chain.set_enabled(false);
        assert_eq!(chain.total_latency_samples(), 30);
        assert_eq!(chain.latency_before_slot(second, 5), Some(15));
    }

    #[test]
    fn turning_a_chain_on_resets_each_slot_before_its_next_process() {
        let (chain, counts) = chain_of(&[0, 0]);
        let mut buffer = [1.0f32; 4];
        run(&chain, &mut buffer);
        assert!(counts.iter().all(|c| c.reset.load(Ordering::Relaxed) == 0));
        chain.set_enabled(false);
        run(&chain, &mut buffer);
        assert!(counts.iter().all(|c| c.reset.load(Ordering::Relaxed) == 0));
        chain.set_enabled(true);
        run(&chain, &mut buffer);
        run(&chain, &mut buffer);
        for c in &counts {
            assert_eq!(c.reset.load(Ordering::Relaxed), 1, "once, not every block");
            assert_eq!(c.process.load(Ordering::Relaxed), 3);
        }
    }

    #[test]
    fn a_slot_that_is_skipped_or_frozen_leaves_no_stale_zuiver_readout() {
        let (chain, _) = chain_of(&[0]);
        let slot = chain.snapshot()[0].clone();
        let fresh = || {
            slot.readouts.set_zuiver(Some(Default::default()));
            assert!(slot.readouts.zuiver().is_some());
        };
        let mut buffer = [1.0f32; 4];
        fresh();
        run(&chain, &mut buffer);
        assert!(slot.readouts.zuiver().is_some(), "a running slot keeps it");
        slot.set_bypassed(true);
        run(&chain, &mut buffer);
        assert!(slot.readouts.zuiver().is_none(), "a bypassed slot");
        slot.set_bypassed(false);
        fresh();
        chain.skip_frozen_block();
        assert!(slot.readouts.zuiver().is_none(), "a frozen track");
        fresh();
        chain.set_enabled(false);
        run(&chain, &mut buffer);
        assert!(slot.readouts.zuiver().is_none(), "a chain that is off");
    }

    #[test]
    fn apply_panic_resets_every_slot_while_the_chain_is_off() {
        let (chain, counts) = chain_of(&[0]);
        chain.set_enabled(false);
        chain.apply_panic(1);
        assert_eq!(counts[0].reset.load(Ordering::Relaxed), 1);
    }
}

#[cfg(test)]
mod rebased_tests {
    use super::*;

    fn control_at(base: f32) -> EffectControl {
        crate::ui::panel_probe::probe_controls_from([("X", 0.0, 20.0, base)]).remove(0)
    }

    #[test]
    fn a_drag_on_a_heard_picture_moves_the_base_by_what_it_moved_the_drawn_value() {
        // Base 10, heard 14, dragged to 16: the base moves by 2.
        assert_eq!(control_at(10.0).rebased(14.0, 16.0), 12.0);
    }

    #[test]
    fn with_nothing_heard_the_dragged_value_is_written_exactly() {
        assert_eq!(control_at(10.0).rebased(10.0, 13.37), 13.37);
    }

    #[test]
    fn a_rebased_value_stays_in_the_range() {
        assert_eq!(control_at(10.0).rebased(14.0, 40.0), 20.0);
        assert_eq!(control_at(10.0).rebased(14.0, -40.0), 0.0);
    }
}

#[cfg(test)]
mod stable_id_tests {
    use super::*;

    fn control(id: Option<u32>) -> EffectControl {
        EffectControl::new(
            "P".to_string(),
            Arc::new(AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        )
        .with_stable_id(id)
    }

    #[test]
    fn a_stable_id_finds_its_control_and_an_unknown_one_finds_none() {
        let controls = [control(Some(40)), control(None), control(Some(7))];
        assert_eq!(index_of_stable_id(&controls, 7), Some(2));
        assert_eq!(stable_id_at(&controls, 0), Some(40));
        assert_eq!(stable_id_at(&controls, 1), None);
        assert_eq!(stable_id_at(&controls, 9), None);
        assert_eq!(index_of_stable_id(&controls, 8), None);
    }

    #[test]
    fn two_controls_with_one_id_resolve_to_the_first() {
        let controls = [control(Some(5)), control(Some(5))];
        assert_eq!(index_of_stable_id(&controls, 5), Some(0));
    }
}
