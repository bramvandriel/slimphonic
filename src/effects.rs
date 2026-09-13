//! A generic, format-agnostic insert-effect chain: up to `MAX_CHAIN_LEN`
//! plugins in series, audio flowing left (first) to right (last). Each
//! channel and the master bus owns one. The chain itself doesn't know or
//! care whether a slot is backed by LADSPA, CLAP, or anything else — it
//! only calls `Effect::process` — so a future CLAP host (`clap_host.rs`)
//! plugs into the exact same `EffectSlot`/`EffectChain` shape LADSPA uses
//! today, no rework needed here.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::atomic_value::AtomicF32;

/// Where a loaded effect slot's plugin actually came from — enough to
/// both dispatch a bundled plugin to its own dedicated editor panel
/// (the `Clap` variant's `plugin_id`, the same role a bare
/// `plugin_id: Option<String>` field used to play here) and to
/// reconstruct the exact same plugin on a project reload
/// (`project::EffectSlotData`). Neither LADSPA's per-file `index` nor
/// a third-party CLAP plugin's own file path were retained anywhere
/// before this existed, so there was nothing for a project save to
/// persist even once the schema gained a field for it.
#[derive(Clone)]
pub enum EffectSource {
    Ladspa { path: PathBuf, index: u64 },
    Clap { path: PathBuf, plugin_id: String },
}

impl EffectSource {
    /// The CLAP plugin id, if this is a CLAP effect — `None` for
    /// LADSPA, which has no equivalent concept. Same role the old bare
    /// `Option<String>` field played for UI dispatch (matching a
    /// bundled plugin to its own dedicated editor panel).
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            EffectSource::Ladspa { .. } => None,
            EffectSource::Clap { plugin_id, .. } => Some(plugin_id),
        }
    }
}

pub const MAX_CHAIN_LEN: usize = 10;

/// Upper bound on how many frames a single audio-callback block can ever
/// contain — plugin scratch buffers are allocated once at this size (their
/// addresses must never move once connected), so this needs to comfortably
/// exceed whatever block size the audio backend actually settles on.
pub const MAX_BLOCK_FRAMES: usize = 8192;

/// One plugin instance's audio-thread side: processes an interleaved
/// buffer in place. Implementations own whatever native handle/library
/// they need; the chain only ever calls `set_transport` then `process`,
/// once each per block.
pub trait Effect: Send {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32);
    /// Called once per audio-callback block, immediately before
    /// `process`, with the engine's own transport state for that block
    /// and the absolute sample position `buffer` starts at. Default is a
    /// no-op — only an effect that genuinely needs transport sync (the
    /// bundled Recorder, arming itself to start capturing exactly when
    /// playback starts) overrides it; an ordinary LADSPA/CLAP effect
    /// with no notion of transport pays nothing for this existing.
    /// `ClapEffect` (`src/clap_host.rs`) is the one implementation that
    /// forwards this on as a real CLAP transport event, so any hosted
    /// CLAP effect — not just first-party ones — can use the standard
    /// `clap.process`'s own `transport` field for this, the same way
    /// `ClapInstrument::render` already does.
    fn set_transport(&mut self, _transport: &crate::instrument::TransportInfo, _playhead_samples: u64) {}
}

/// One editable parameter on a loaded effect, shared lock-free between the
/// GUI (which writes new values from a knob) and the plugin's own
/// processor (which reads the latest one every block) — same pattern as
/// every instrument module's params.
pub struct EffectControl {
    pub name: String,
    pub value: Arc<AtomicF32>,
    pub min: f32,
    pub max: f32,
    /// The plugin's own declared default for this param — what a knob
    /// bound to it resets to on double-click.
    pub default: f32,
}

/// A single loaded plugin sitting in a chain slot. Shared via `Arc`
/// between the GUI (which reads `display_name`/`controls` to draw the
/// chain and the parameter editor, and flips `bypassed`/`show_editor`) and
/// the audio thread (which `try_lock`s `processor` to run it) — never both
/// touching the same field in a way that could block either side.
pub struct EffectSlot {
    pub id: u64,
    pub display_name: String,
    /// Which plugin file (and, for LADSPA, which one inside it) this
    /// slot was loaded from — see `EffectSource`'s own doc comment.
    pub source: EffectSource,
    pub bypassed: AtomicBool,
    /// Whether this slot's parameter-editor OS window is currently open.
    pub show_editor: AtomicBool,
    pub controls: Vec<EffectControl>,
    pub processor: Mutex<Box<dyn Effect>>,
    /// `Some` for a slot whose dedicated GUI panel wants a pre/post
    /// spectrum analyzer (only the Parametric EQ, today) — see
    /// `SpectrumTap`.
    pub spectrum_tap: Option<Arc<SpectrumTap>>,
}

static NEXT_EFFECT_ID: AtomicU64 = AtomicU64::new(0);

impl EffectSlot {
    pub fn new(display_name: String, source: EffectSource, controls: Vec<EffectControl>, processor: Box<dyn Effect>, spectrum_tap: Option<Arc<SpectrumTap>>) -> Arc<Self> {
        Arc::new(Self {
            id: NEXT_EFFECT_ID.fetch_add(1, Ordering::Relaxed),
            display_name,
            source,
            bypassed: AtomicBool::new(false),
            show_editor: AtomicBool::new(false),
            controls,
            processor: Mutex::new(processor),
            spectrum_tap,
        })
    }
}

/// How many mono samples of history `SpectrumRing` keeps — generous
/// next to `ui::parametric_eq_ui`'s STFT window (2048–4096 samples per
/// `plans/F.ParametricEq.md`), so the GUI thread always finds a full,
/// fresh window available no matter how the audio backend's own block
/// size happens to land.
pub const SPECTRUM_RING_CAPACITY: usize = 1 << 15;

/// A fixed-capacity ring buffer of mono audio samples. Written from the
/// audio thread (`try_lock`, appending one audio-callback block's worth
/// at a time) and read from the GUI thread (`lock`, once per redraw) —
/// see `SpectrumTap`.
pub struct SpectrumRing {
    data: Vec<f32>,
    write_pos: usize,
    filled: usize,
}

impl SpectrumRing {
    fn new() -> Self {
        Self { data: vec![0.0; SPECTRUM_RING_CAPACITY], write_pos: 0, filled: 0 }
    }

    fn push(&mut self, sample: f32) {
        self.data[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % SPECTRUM_RING_CAPACITY;
        self.filled = (self.filled + 1).min(SPECTRUM_RING_CAPACITY);
    }

    /// Copies the most recently pushed `out.len()` samples into `out`,
    /// oldest first, returning how many were actually available (fewer
    /// than `out.len()` only in the first fraction of a second after
    /// the tap is created, before the ring has ever filled that far).
    pub fn copy_latest(&self, out: &mut [f32]) -> usize {
        let n = out.len().min(self.filled);
        let start = (self.write_pos + SPECTRUM_RING_CAPACITY - n) % SPECTRUM_RING_CAPACITY;
        for (i, out_i) in out.iter_mut().enumerate().take(n) {
            *out_i = self.data[(start + i) % SPECTRUM_RING_CAPACITY];
        }
        n
    }
}

/// Mono-downmixed pre- and post-processing audio history for one effect
/// slot's spectrum analyzer (`plans/F.ParametricEq.md` phase 4) —
/// captured by `EffectChain::process`, around whichever single slot
/// opted in, and consumed by that slot's own dedicated GUI panel
/// (`ui::parametric_eq_ui::draw_panel`). Optional per slot: only the
/// bundled Parametric EQ enables one today (any future first-party
/// plugin's own dedicated panel could reuse the same mechanism), so an
/// ordinary LADSPA/CLAP slot with no dedicated GUI pays nothing for it.
pub struct SpectrumTap {
    pub pre: Mutex<SpectrumRing>,
    pub post: Mutex<SpectrumRing>,
}

impl SpectrumTap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { pre: Mutex::new(SpectrumRing::new()), post: Mutex::new(SpectrumRing::new()) })
    }
}

fn push_mono_downmix(ring: &Mutex<SpectrumRing>, buffer: &[f32], channels: usize) {
    if channels == 0 {
        return;
    }
    if let Ok(mut ring) = ring.try_lock() {
        for frame in buffer.chunks_exact(channels) {
            ring.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
}

/// An ordered list of up to `MAX_CHAIN_LEN` effect slots. `process` runs
/// every non-bypassed slot in order via `try_lock` — never blocks the
/// audio thread, same convention as everything else it touches.
pub struct EffectChain {
    pub slots: Mutex<Vec<Arc<EffectSlot>>>,
}

impl EffectChain {
    pub fn new() -> Self {
        Self { slots: Mutex::new(Vec::new()) }
    }

    pub fn process(&self, buffer: &mut [f32], channels: usize, sample_rate: u32, transport: &crate::instrument::TransportInfo, playhead_samples: u64) {
        if let Ok(slots) = self.slots.try_lock() {
            for slot in slots.iter() {
                if slot.bypassed.load(Ordering::Relaxed) {
                    continue;
                }
                if let Some(tap) = &slot.spectrum_tap {
                    push_mono_downmix(&tap.pre, buffer, channels);
                }
                if let Ok(mut processor) = slot.processor.try_lock() {
                    processor.set_transport(transport, playhead_samples);
                    processor.process(buffer, channels, sample_rate);
                }
                if let Some(tap) = &slot.spectrum_tap {
                    push_mono_downmix(&tap.post, buffer, channels);
                }
            }
        }
    }
}
