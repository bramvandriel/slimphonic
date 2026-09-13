//! The parameter abstraction automation (`plans/D.Automation.md`) will
//! eventually drive: one uniform way to *discover*, *address*, and
//! *read/write* every automatable value in the session, whether it's a
//! built-in mixer control or a value living inside a hosted CLAP plugin.
//! This module only covers phases 1-2 of that plan — the abstraction
//! itself, migrating the mixer's own volume/pan knobs onto it, and
//! exposing a hosted CLAP instrument's parameters through it. No
//! `AutomationTrack`/`AutomationClip`/automation UI exists yet; this is
//! purely the foundation those will sit on top of.
//!
//! Deliberate deviations from the plan document's own pseudocode, since
//! it was written assuming a `clack`-based CLAP host and a `vst3-host`
//! backend, neither of which this app actually uses (see `CLAUDE.md` and
//! `clap_host.rs`'s own doc comment — this project hand-rolls its own
//! CLAP host, and VST3 hosting doesn't exist yet):
//! - Values stay in each parameter's own native `min..=max` range rather
//!   than forced into `0.0..=1.0` — `clack`/`vst3-host` normalize for
//!   you; this app's hand-rolled host doesn't, and every existing knob
//!   (`ui::KnobFormat`) already expects a control's native range, so
//!   normalizing here would just mean de-normalizing again at every call
//!   site.
//! - `format` is `ui::KnobFormat` (this app's own existing "how to
//!   display a value" abstraction, already used by every knob) rather
//!   than the plan's bare `fn(f32) -> String` — same purpose, reusing
//!   what's already there instead of inventing a second one.
//! - `ParameterId`'s track ids are plain `u64`, matching `Track::id`'s
//!   own type exactly — this app has no separate `TrackId` newtype to
//!   reuse.
//! - `PluginParamId` only has a `Clap` variant so far (no VST3 host to
//!   need a second one yet), and addresses a parameter by its *index*
//!   into the owning instrument's own `controls` list rather than a
//!   persistence-stable id — stable for the lifetime of a loaded plugin
//!   instance (its parameter list never changes after load), but not yet
//!   safe to round-trip through save/load; that's phase 6's concern
//!   ("persistence"), not phase 1/2's.
//! - Only a track's own *instrument* slot's parameters are exposed so
//!   far, not its insert-effect chain's (`effects::EffectSlot`, of which
//!   a track can have several) — both already share the exact same
//!   `effects::EffectControl` representation, so extending
//!   `ParameterId::PluginParam` to address a specific effect slot (not
//!   just "the track's one instrument") is a small, natural follow-up
//!   once automation actually needs to target an effect, not a reason to
//!   build it speculatively now.

use std::sync::Arc;

use crate::{atomic_value, audio, ui, InstrumentSlot, Track};

/// Which hosting backend a `PluginParam` parameter's id space belongs to
/// — see this module's own doc comment for why only `Clap` exists so far.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PluginParamId {
    /// Index into the owning instrument's own `controls` list
    /// (`ClapInstrumentHandle::controls`).
    Clap(usize),
}

/// Uniquely identifies one automatable parameter anywhere in the current
/// session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ParameterId {
    TrackVolume(u64),
    TrackPan(u64),
    // Add other built-in per-track controls here as they exist in the
    // mixer (e.g. send levels), following the same pattern.
    PluginParam(u64, PluginParamId),
}

/// How a `Parameter`'s live value is actually read/written. Not always
/// an `Arc<AtomicF32>` of its own: a track's built-in volume/pan already
/// live in `audio::TrackHandle`'s own atomics (the very ones the audio
/// thread itself reads every block), while a plugin's own parameter is
/// already an `Arc<AtomicF32>` inside its `EffectControl` — this just
/// addresses whichever one a given `Parameter` actually is, uniformly,
/// rather than forcing every parameter to be copied into a second,
/// redundant cell of its own.
enum ParameterAccessor {
    TrackVolume(Arc<audio::TrackHandle>),
    TrackPan(Arc<audio::TrackHandle>),
    PluginParam(Arc<atomic_value::AtomicF32>),
}

impl ParameterAccessor {
    fn get(&self) -> f32 {
        match self {
            ParameterAccessor::TrackVolume(track) => track.output_gain(),
            ParameterAccessor::TrackPan(track) => track.pan(),
            ParameterAccessor::PluginParam(value) => value.get(),
        }
    }

    fn set(&self, value: f32) {
        match self {
            ParameterAccessor::TrackVolume(track) => track.set_output_gain(value),
            ParameterAccessor::TrackPan(track) => track.set_pan(value),
            ParameterAccessor::PluginParam(cell) => cell.set(value),
        }
    }
}

/// Metadata + live value for one automatable parameter. `get`/`set` are
/// the *only* way to touch its current value — see `ParameterAccessor`.
pub(crate) struct Parameter {
    pub id: ParameterId,
    pub display_name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub format: ui::KnobFormat,
    accessor: ParameterAccessor,
}

impl Parameter {
    pub fn get(&self) -> f32 {
        self.accessor.get()
    }

    /// Clamped into `min..=max` before being written — same guarantee a
    /// knob widget's own drag/scroll/type-in handling already gives every
    /// value, so a parameter can never be pushed out of range through
    /// this path either (relevant once automation starts writing here
    /// too, not just the GUI).
    pub fn set(&self, value: f32) {
        self.accessor.set(value.clamp(self.min, self.max));
    }
}

/// Lists every automatable parameter currently in the session: each
/// track's own built-in volume/pan, plus — if it hosts one — its
/// instrument's own CLAP parameters. This is the "discover every
/// automatable parameter" half of the plan's phase 1/2 (the "address"
/// and "read/write" halves are `ParameterId` and `Parameter::get`/`set`
/// above); nothing here is cached — it's meant to be called fresh
/// whenever something needs the current list (a target picker, later; the
/// temporary debug panel in `ui/top_bar.rs` today), the same way
/// `SlimphonyApp` already recomputes plenty of other per-frame derived
/// state rather than keeping a second copy in perpetual sync.
pub(crate) fn track_volume(track: &Track) -> Parameter {
    Parameter {
        id: ParameterId::TrackVolume(track.id),
        display_name: format!("{} — Volume", track.name),
        min: 0.0,
        max: crate::VOLUME_MAX,
        default: crate::DEFAULT_VOLUME,
        format: ui::HOST_PERCENT_FORMAT,
        accessor: ParameterAccessor::TrackVolume(track.track.clone()),
    }
}

pub(crate) fn track_pan(track: &Track) -> Parameter {
    Parameter {
        id: ParameterId::TrackPan(track.id),
        display_name: format!("{} — Pan", track.name),
        min: 0.0,
        max: 100.0,
        default: crate::DEFAULT_PAN,
        format: ui::HOST_PERCENT_FORMAT,
        accessor: ParameterAccessor::TrackPan(track.track.clone()),
    }
}

pub(crate) fn list_parameters(tracks: &[Track]) -> Vec<Parameter> {
    let mut params = Vec::new();
    for track in tracks {
        params.push(track_volume(track));
        params.push(track_pan(track));
        if let InstrumentSlot::Clap(handle) = &track.slot {
            for (index, ctl) in handle.controls.iter().enumerate() {
                params.push(Parameter {
                    id: ParameterId::PluginParam(track.id, PluginParamId::Clap(index)),
                    display_name: format!("{} — {}", track.name, ctl.name),
                    min: ctl.min,
                    max: ctl.max,
                    default: ctl.default,
                    format: ui::percent_of_control(ctl),
                    accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
                });
            }
        }
    }
    params
}
