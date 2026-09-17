//! The parameter abstraction automation (`plans/D.Automation.md`) drives:
//! one uniform way to *discover*, *address*, and *read/write* every
//! automatable value in the session — this DAW's own built-in mixer
//! controls and a value living inside a hosted CLAP/VST3 plugin
//! (instrument or effect, on any track or Master) are all addressed the
//! same way, through `ParameterOwner` (`plans/
//! Y.DawNativeControlsAsClapPlugins.md` folded the two DAW-native
//! controls — a track's own Volume/Pan — onto the exact same `effects::
//! EffectControl` shape a hosted plugin's own parameter already uses,
//! rather than a pair of dedicated `ParameterId`/`ParameterAccessor`
//! variants pointing at dedicated `audio::TrackHandle` atomics, which is
//! how this used to work). `list_parameters` is the "discover" half,
//! consumed by an Automation track's own "connect" picker (`ui/
//! tracks.rs`); `audio::mix_callback`'s own automation-evaluation pass
//! is the real-time "write" half (see that pass's own doc comment for
//! how it reaches each of `ParameterOwner`'s four shapes differently,
//! and `effects::EffectControl::user_controlled` for how a manual edit
//! still wins over automation while it's in progress, uniformly for all
//! four now).
//!
//! Deliberate deviations from the plan document's own pseudocode, since
//! it was written assuming a `clack`-based CLAP host and a `vst3-host`
//! backend, neither of which this app actually uses (see `CLAUDE.md` and
//! `clap_host.rs`'s own doc comment — this project hand-rolls both its
//! CLAP and VST3 hosts):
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
//! - `ParameterOwner`'s track ids are plain `u64`, matching `Track::id`'s
//!   own type exactly — this app has no separate `TrackId` newtype to
//!   reuse.
//! - `PluginParam` addresses a parameter by its *index* into the owning
//!   `controls`-shaped list rather than a persistence-stable id — stable
//!   for the lifetime of a loaded plugin instance (its parameter list
//!   never changes after load), or, for `ParameterOwner::TrackStrip`, a
//!   fixed convention (`0` = Volume, `1` = Pan — see that variant's own
//!   doc comment). `project::AutomationTargetData` round-trips it by
//!   *position* instead (which channel, which effect-chain slot, which
//!   param index) — the same reasoning `track_index` already uses
//!   everywhere else in `project.rs`, since neither an `EffectSlot::id`
//!   nor a `TrackStrip`'s own "index" is ever persisted itself.
//! - `ParameterOwner` covers this DAW's own per-track Volume/Pan
//!   (`TrackStrip`), a track's own instrument slot (`Instrument` — CLAP
//!   or VST3, the format itself doesn't matter for addressing, since
//!   `EffectControl` is already the same shape either way), one of a
//!   track's own insert-effect-chain slots (`TrackEffect`), or one of
//!   Master's own (`MasterEffect`) — the last three added once "keep
//!   track of the last-tweaked parameter of any plugin" (a first step
//!   back toward this plan) actually needed to name one, `TrackStrip`
//!   added once folding the DAW's own native controls onto this same
//!   model actually needed to (`plans/
//!   Y.DawNativeControlsAsClapPlugins.md`) — neither spelled out
//!   speculatively ahead of that need.

use crate::lock::LockIgnorePoison;
use std::sync::{Arc, Weak};

use crate::{atomic_value, effects, ui, InstrumentSlot, Track};

/// Which specific plugin instance a `PluginParam` parameter lives on —
/// see this module's own doc comment. Doesn't encode CLAP vs. VST3
/// (or LADSPA): `effects::EffectControl` is already exactly the same
/// shape regardless of hosting format, so nothing here needs to care
/// which one backs a given control.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ParameterOwner {
    /// A track's own *built-in* Volume/Pan knobs, `effects::EffectControl`
    /// -shaped the same way a hosted plugin's own parameter already is
    /// (`plans/Y.DawNativeControlsAsClapPlugins.md`) — index `0` is
    /// always Volume, `1` is always Pan, a fixed convention (not derived
    /// from any actual list — `audio::TrackHandle` has exactly two named
    /// fields, `volume_control`/`pan_control`, not an indexable `Vec`)
    /// mirrored everywhere this owner is resolved: `audio::mix_callback`'s
    /// automation pass, `track_volume`/`track_pan` below, and
    /// `app_project_io.rs`'s save/load mapping (`project::
    /// ParameterOwnerData::TrackStrip`, the same on-disk shape every
    /// other owner kind here uses).
    TrackStrip(u64 /* track id */),
    /// A track's own instrument slot.
    Instrument(u64 /* track id */),
    /// One of a track's own insert-effect-chain slots, named by the
    /// slot's own stable `EffectSlot::id` (not position — reordering
    /// effects must not silently repoint an existing reference).
    TrackEffect(u64 /* track id */, u64 /* EffectSlot::id */),
    /// One of Master's own insert-effect-chain slots.
    MasterEffect(u64 /* EffectSlot::id */),
}

impl ParameterOwner {
    /// The track this owner lives on, if any — `None` for `MasterEffect`,
    /// which isn't track-scoped. Used wherever code needs to react to
    /// "does this parameter belong to track X" without caring whether
    /// it's the instrument or one of the effect slots (e.g. unbinding
    /// automation when its target track is deleted).
    pub(crate) fn track_id(&self) -> Option<u64> {
        match self {
            ParameterOwner::TrackStrip(id)
            | ParameterOwner::Instrument(id)
            | ParameterOwner::TrackEffect(id, _) => Some(*id),
            ParameterOwner::MasterEffect(_) => None,
        }
    }
}

/// Uniquely identifies one automatable parameter anywhere in the current
/// session. A single variant — every automatable value, whether it's this
/// DAW's own built-in Volume/Pan knob or a value living inside a hosted
/// CLAP/VST3 plugin, is addressed the same way, through `ParameterOwner`
/// (`plans/Y.DawNativeControlsAsClapPlugins.md` folded the two DAW-native
/// controls onto this same shape — `TrackVolume(u64)`/`TrackPan(u64)`
/// used to be their own dedicated variants here, each pointing at a
/// dedicated pair of `audio::TrackHandle` atomics; both are `ParameterOwner::
/// TrackStrip` now, pointing at an `effects::EffectControl` the same way
/// any other `PluginParam` target already does).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ParameterId {
    PluginParam(ParameterOwner, usize),
}

/// How a `Parameter`'s live value is actually read/written — always an
/// `Arc<AtomicF32>` now that `ParameterOwner::TrackStrip` folded the
/// DAW's own built-in Volume/Pan onto the same `effects::EffectControl`
/// shape a hosted plugin's own parameter already uses; a thin wrapper
/// (rather than reading `.get()`/`.set()` on the `Arc<AtomicF32>`
/// directly wherever `Parameter` is used) purely so `Parameter` itself
/// doesn't need to know that detail.
enum ParameterAccessor {
    PluginParam(Arc<atomic_value::AtomicF32>),
}

impl ParameterAccessor {
    fn get(&self) -> f32 {
        let ParameterAccessor::PluginParam(value) = self;
        value.get()
    }

    fn set(&self, value: f32) {
        let ParameterAccessor::PluginParam(cell) = self;
        cell.set(value);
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

/// This track's own built-in Volume knob, as a `Parameter` — reads/
/// writes straight through to `track.track.volume_control` (see
/// `ParameterOwner::TrackStrip`'s own doc comment).
pub(crate) fn track_volume(track: &Track) -> Parameter {
    let ctl = &track.track.volume_control;
    Parameter {
        id: ParameterId::PluginParam(ParameterOwner::TrackStrip(track.id), 0),
        display_name: format!("{} — Volume", track.name),
        min: ctl.min,
        max: ctl.max,
        default: ctl.default,
        format: ui::HOST_PERCENT_FORMAT,
        accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
    }
}

/// Same idea as `track_volume`, for the Pan knob.
pub(crate) fn track_pan(track: &Track) -> Parameter {
    let ctl = &track.track.pan_control;
    Parameter {
        id: ParameterId::PluginParam(ParameterOwner::TrackStrip(track.id), 1),
        display_name: format!("{} — Pan", track.name),
        min: ctl.min,
        max: ctl.max,
        default: ctl.default,
        format: ui::HOST_PERCENT_FORMAT,
        accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
    }
}

/// Every parameter one `ParameterOwner`'s own `controls` list holds,
/// pushed onto `params` — the one place `Parameter`'s own `PluginParam`
/// shape actually gets built, shared by every owner kind `list_
/// parameters` walks below (a track's instrument, a track's own effect-
/// chain slots, Master's own effect-chain slots) so the four call sites
/// can't drift out of sync with each other.
fn push_plugin_params(
    params: &mut Vec<Parameter>,
    owner: ParameterOwner,
    label_prefix: &str,
    controls: &[effects::EffectControl],
) {
    for (index, ctl) in controls.iter().enumerate() {
        params.push(Parameter {
            id: ParameterId::PluginParam(owner, index),
            display_name: format!("{label_prefix} — {}", ctl.name),
            min: ctl.min,
            max: ctl.max,
            default: ctl.default,
            format: ui::percent_of_control(ctl),
            accessor: ParameterAccessor::PluginParam(ctl.value.clone()),
        });
    }
}

/// Every automatable parameter currently reachable from the main window:
/// each track's own built-in volume/pan, its hosted instrument's own
/// parameters (CLAP or VST3 — `EffectControl` is already the same shape
/// either way), every slot in its own insert-effect chain, and — if an
/// audio engine is up to own one — Master's own insert-effect chain.
/// `master_effects` is `None` when there's no live audio engine to host
/// one (see this function's own callers): Master's own chain lives on
/// `audio::AudioEngine`, not anywhere reachable from `tracks` alone, so
/// there's nothing to list for it in that case — every other parameter
/// here is still listed regardless, since a `Track`'s own `TrackHandle`
/// and instrument/effect slots exist independent of whether the audio
/// engine itself came up.
pub(crate) fn list_parameters(
    tracks: &[Track],
    master_effects: Option<&effects::EffectChain>,
) -> Vec<Parameter> {
    let mut params = Vec::new();
    for track in tracks {
        params.push(track_volume(track));
        params.push(track_pan(track));
        let instrument_controls: Option<&[effects::EffectControl]> = match &track.slot {
            InstrumentSlot::Clap(handle) => Some(&handle.controls),
            InstrumentSlot::Vst3(handle) => Some(&handle.controls),
            InstrumentSlot::Empty => None,
        };
        if let Some(controls) = instrument_controls {
            push_plugin_params(
                &mut params,
                ParameterOwner::Instrument(track.id),
                &track.name,
                controls,
            );
        }
        {
            let slots = track.track.effects.slots.lock_ignore_poison();
            for slot in slots.iter() {
                push_plugin_params(
                    &mut params,
                    ParameterOwner::TrackEffect(track.id, slot.id),
                    &format!("{} — {}", track.name, slot.display_name),
                    &slot.controls,
                );
            }
        }
    }
    if let Some(master_effects) = master_effects {
        {
            let slots = master_effects.slots.lock_ignore_poison();
            for slot in slots.iter() {
                push_plugin_params(
                    &mut params,
                    ParameterOwner::MasterEffect(slot.id),
                    &format!("Master — {}", slot.display_name),
                    &slot.controls,
                );
            }
        }
    }
    params
}

/// `SlimphonyApp::last_touched_parameter`'s own value — everything
/// needed to show "you last touched: X" without re-resolving anything,
/// and (once something downstream wants it) to jump straight to `id`
/// as an automation target. `id` is `None` when resolution failed (see
/// `resolve_control_touch`'s own doc comment) — `display_name` is
/// still always meaningful even then.
///
/// `#[allow(dead_code)]`: `display_name` is shown live (`ui/top_bar.rs`'s
/// own "Last touched: ..." indicator, added specifically so this whole
/// mechanism can actually be exercised against every panel — dedicated
/// and the generic hosted-plugin fallback alike — while it's still
/// being verified), but `id`/`at` aren't read by anything real yet —
/// this is deliberately just the tracking half of "assign automation to
/// whatever I just touched," not that feature itself. Same "built ahead
/// of its own consumer" shape as `ClapEffect::tail_samples`'s own
/// `#[allow(dead_code)]`.
#[allow(dead_code)]
pub(crate) struct LastTouchedParameter {
    pub id: Option<ParameterId>,
    pub display_name: String,
    /// `ctx.input(|i| i.time)` as of the touch — `SlimphonyApp::ui_time`'s
    /// own clock, so a future "recently touched" UI can fade/expire this
    /// the same way other transient indicators in this app already do.
    pub at: f64,
}

// ============================================================
// Last-touched-parameter tracking — the first concrete step back
// toward automation (`plans/D.Automation.md`): before anything can
// offer "assign automation to whatever I just tweaked," the app needs
// to actually know what that was, for *any* automatable parameter —
// this DAW's own track volume/pan, or a value living inside a hosted
// CLAP/VST3 plugin, instrument or effect, on any track or Master.
//
// One thread-local (this app has exactly one GUI thread) mailbox,
// `PENDING_TOUCH`, drained once per frame by `SlimphonyApp::update` —
// the same "post a signal, resolve it centrally next frame" shape
// `ClapGuiHostState`'s own `pending_resize`/`gui_closed` already use
// for an unrelated reason. Two shapes go into it (`PendingTouch`):
// track volume/pan already resolve to a full `Parameter` (id + display
// name) right at the knob widget itself (`ui/mixer.rs`), so `record_
// resolved_touch` just carries that straight through. A plugin's own
// `EffectControl`, though, is edited from deep inside one of ~15
// different panel files (one per bundled plugin, plus the generic
// fallback for a hosted third-party plugin) that only ever see the
// bare `EffectControl` being edited — never which track/slot it's
// mounted in, and reworking every one of those call sites to thread
// that context down just for this would be a much bigger change than
// "track the last touch" should need. So `record_control_touch` only
// records the *minimal* signal the widget layer actually has, and
// `resolve_control_touch` does the once-per-frame walk that turns it
// into a real `ParameterId` by `Arc` identity.
// ============================================================

/// What `take_pending_touch` hands back — see this section's own doc
/// comment for why there are two shapes.
pub(crate) enum PendingTouch {
    /// A plugin's own `EffectControl` changed — still needs `resolve_
    /// control_touch`'s own by-`Arc`-identity walk to become a real
    /// `ParameterId`, since the widget that recorded it never knows
    /// which track/slot it's mounted in.
    Control(Weak<atomic_value::AtomicF32>, String),
    /// This DAW's own track volume/pan changed — already a real,
    /// fully-known `Parameter`, recorded as-is with no further
    /// resolution needed.
    Resolved(ParameterId, String),
}

thread_local! {
    static PENDING_TOUCH: std::cell::RefCell<Option<PendingTouch>> = const { std::cell::RefCell::new(None) };
}

/// Called from a knob/slider/pill widget bound to an `EffectControl`
/// the instant it detects the value actually changed this frame (never
/// unconditionally — a widget that always writes back whatever it just
/// read, changed or not, would make *every* frame with that panel open
/// look like a fresh touch). Last write wins if more than one control
/// somehow changes in the same frame — doesn't normally happen, a user
/// only drives one widget at a time.
pub(crate) fn record_control_touch(control: &effects::EffectControl) {
    PENDING_TOUCH.with(|cell| {
        *cell.borrow_mut() = Some(PendingTouch::Control(
            Arc::downgrade(&control.value),
            control.name.clone(),
        ))
    });
}

/// Called directly from `ui/mixer.rs`'s own track volume/pan knobs the
/// instant either one changes — unlike a plugin's own `EffectControl`,
/// these already resolve to a full `Parameter` (`parameters::track_
/// volume`/`track_pan`) right at the widget itself, so there's nothing
/// left to resolve later; this just carries that straight through.
/// Not called directly from inside `SlimphonyApp::draw_mixer`'s own
/// `self.tracks.iter_mut()` loop despite `self` being reachable there
/// in principle — going through the same thread-local mailbox `record_
/// control_touch` uses keeps exactly one mechanism to reason about
/// instead of two.
pub(crate) fn record_resolved_touch(id: ParameterId, display_name: String) {
    PENDING_TOUCH.with(|cell| *cell.borrow_mut() = Some(PendingTouch::Resolved(id, display_name)));
}

/// `SlimphonyApp::update`'s own once-per-frame drain — `None` on every
/// ordinary frame (nothing changed), `Some` the one frame something
/// did.
pub(crate) fn take_pending_touch() -> Option<PendingTouch> {
    PENDING_TOUCH.with(|cell| cell.borrow_mut().take())
}

/// Turns a `take_pending_control_touch` result into a real `ParameterId`
/// by walking every plugin-hosted control currently in the session
/// (every track's own instrument slot — CLAP or VST3 — and its own
/// effect chain, plus Master's own effect chain) looking for the one
/// whose `Arc<AtomicF32>` the touch actually points at. `None` for the
/// id half if nothing matches (the control's own plugin/slot was
/// removed the very same frame it was touched, or `weak` had already
/// been the control's last reference and dropped) — `fallback_name`
/// (the name `record_control_touch` captured directly off the control,
/// before any of that could happen) is always returned regardless, so
/// the caller still has *something* human-readable to show even then.
pub(crate) fn resolve_control_touch(
    tracks: &[Track],
    master_effects: &effects::EffectChain,
    weak: &Weak<atomic_value::AtomicF32>,
    fallback_name: &str,
) -> (Option<ParameterId>, String) {
    let Some(cell) = weak.upgrade() else {
        return (None, fallback_name.to_string());
    };
    for track in tracks {
        let instrument_controls: Option<&[effects::EffectControl]> = match &track.slot {
            InstrumentSlot::Clap(handle) => Some(&handle.controls),
            InstrumentSlot::Vst3(handle) => Some(&handle.controls),
            InstrumentSlot::Empty => None,
        };
        if let Some(controls) = instrument_controls {
            if let Some((index, ctl)) = controls
                .iter()
                .enumerate()
                .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
            {
                return (
                    Some(ParameterId::PluginParam(
                        ParameterOwner::Instrument(track.id),
                        index,
                    )),
                    format!("{} — {}", track.name, ctl.name),
                );
            }
        }
        {
            let slots = track.track.effects.slots.lock_ignore_poison();
            for slot in slots.iter() {
                if let Some((index, ctl)) = slot
                    .controls
                    .iter()
                    .enumerate()
                    .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
                {
                    return (
                        Some(ParameterId::PluginParam(
                            ParameterOwner::TrackEffect(track.id, slot.id),
                            index,
                        )),
                        format!("{} — {} — {}", track.name, slot.display_name, ctl.name),
                    );
                }
            }
        }
    }
    {
        let slots = master_effects.slots.lock_ignore_poison();
        for slot in slots.iter() {
            if let Some((index, ctl)) = slot
                .controls
                .iter()
                .enumerate()
                .find(|(_, c)| Arc::ptr_eq(&c.value, &cell))
            {
                return (
                    Some(ParameterId::PluginParam(
                        ParameterOwner::MasterEffect(slot.id),
                        index,
                    )),
                    format!("Master — {} — {}", slot.display_name, ctl.name),
                );
            }
        }
    }
    (None, fallback_name.to_string())
}
