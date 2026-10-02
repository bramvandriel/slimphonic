//! Cross-panel widgets: the hand-drawn knob primitives (all funneling
//! into `knob_at_rect`), `KnobSize`/`KnobFormat`, the AHDSR knob cluster,
//! panes and pill buttons, waveform plots, and the dynamics graph.

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::metering;
use crate::name_color;
use crate::parameters;
use crate::taper::Taper;
use crate::theme;
use crate::ClapInstrumentHandle;
use dynamics_core::{GainComputer, GainMode};

mod inline_rename;
pub(crate) use inline_rename::{InlineRename, RenameEvent};

/// Named knob diameters, so a call site declares intent rather than a
/// magic fraction of `KNOB_SIZE` (`L` equals it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KnobSize {
    S,
    M,
    L,
}

impl KnobSize {
    pub(crate) fn px(self) -> f32 {
        match self {
            KnobSize::S => 14.0,
            KnobSize::M => 20.0,
            KnobSize::L => crate::KNOB_SIZE,
        }
    }
}

/// How a knob's value is displayed and parsed back:
/// - `Percent`: `hundred_percent_at` is the raw value shown as 100% (a
///   volume/pan knob is stored in percent-like units, so `100.0`; a
///   plugin param stored `0.0..=1.0` uses its own max).
/// - `SecondsFromMs`: Attack/Hold/Decay/Release, stored in ms, shown in
///   seconds.
/// - `Raw`: already a musician's unit (semitones, cents, Hz), shown
///   unscaled with `decimals` and `suffix`.
#[derive(Clone, Copy)]
pub(crate) enum KnobFormat {
    Percent {
        hundred_percent_at: f32,
    },
    SecondsFromMs,
    Raw {
        decimals: usize,
        suffix: &'static str,
    },
    /// A stepped knob whose positions are named by the table, indexed by
    /// the value rounded down (note divisions "1/8", "1/16T"; filter
    /// types; ...); typing a name back isn't supported, only a step
    /// number. Makes the knob stepped: see `knob_control_ui`.
    StepLabels(&'static [&'static str]),
    /// An audio-frequency selector in Hz (filter cutoff, EQ band, ...):
    /// equal rotation per octave, shown as Hz/kHz, typed back as "2.5k".
    /// The standard for every such knob -- see `Taper::Log`.
    Frequency,
    /// A stepped knob showing the whole number itself (unison voices,
    /// semitones). Makes the knob stepped: see `knob_control_ui`.
    Steps {
        suffix: &'static str,
    },
    /// `Raw`'s display, with `Frequency`'s equal-ratio-per-turn travel:
    /// for a positive quantity spanning decades that isn't a frequency
    /// (a decay time 0.2..30 s, a stiffness 200..5000 N/m).
    LogRaw {
        decimals: usize,
        suffix: &'static str,
    },
    /// A knob whose raw value is a position the plugin maps to what it
    /// means (Slim Luthier's Stiffness: 0..1 onto a log B): `show` gives
    /// the shown text for a raw value (suffix included), `number` the
    /// bare number manual entry starts from, `from_number` a typed number
    /// back to the raw value. Linear travel in the raw value.
    Mapped {
        show: fn(f32) -> String,
        number: fn(f32) -> String,
        from_number: fn(f32) -> f32,
    },
}

/// Every host-native volume/pan-style knob, stored in percent-like units.
pub(crate) const HOST_PERCENT_FORMAT: KnobFormat = KnobFormat::Percent {
    hundred_percent_at: 100.0,
};

impl KnobFormat {
    /// The live/drag popup's text, unit suffix included.
    pub(crate) fn display(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => {
                format!("{:.0}%", percent_of(value, hundred_percent_at))
            }
            KnobFormat::SecondsFromMs => format!("{:.3}s", value / 1000.0),
            KnobFormat::Raw { decimals, suffix } | KnobFormat::LogRaw { decimals, suffix } => {
                format!("{value:.decimals$}{suffix}")
            }
            KnobFormat::StepLabels(labels) => step_label(labels, value).to_string(),
            KnobFormat::Steps { suffix } => format!("{:.0}{suffix}", value.floor()),
            KnobFormat::Frequency => format_frequency(value),
            KnobFormat::Mapped { show, .. } => show(value),
        }
    }

    /// How the knob's travel maps onto the value. A control-bound knob
    /// also declares it on its control (`declare_knob_taper`), so the
    /// automation pass turns the knob the same way.
    pub(crate) fn taper(self) -> Taper {
        match self {
            KnobFormat::Frequency | KnobFormat::LogRaw { .. } => Taper::Log,
            KnobFormat::SecondsFromMs => Taper::AdsrTime,
            _ => Taper::Linear,
        }
    }

    /// Whether the knob quantizes to whole steps (`knob_control_ui`).
    pub(crate) fn is_stepped(self) -> bool {
        matches!(self, KnobFormat::StepLabels(_) | KnobFormat::Steps { .. })
    }

    /// The manual-entry box's initial text — same number as `display`,
    /// no unit suffix (the user types a bare number back).
    fn editable(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => {
                format!("{:.0}", percent_of(value, hundred_percent_at))
            }
            KnobFormat::SecondsFromMs => format!("{:.3}", value / 1000.0),
            KnobFormat::Raw { decimals, .. } | KnobFormat::LogRaw { decimals, .. } => {
                format!("{value:.decimals$}")
            }
            // Typing a name back in isn't supported — manual entry falls
            // back to the plain step number.
            KnobFormat::StepLabels(_) | KnobFormat::Steps { .. } => format!("{:.0}", value.floor()),
            KnobFormat::Frequency => format!("{value:.0}"),
            KnobFormat::Mapped { number, .. } => number(value),
        }
    }

    /// Parses typed text (in this format's display unit) back to the raw
    /// value, clamped to `[min, max]`; unparsable text leaves it untouched.
    fn parse(self, text: &str, min: f32, max: f32) -> Option<f32> {
        if let KnobFormat::Frequency = self {
            return parse_frequency(text).map(|hz| hz.clamp(min, max));
        }
        let typed: f32 = text.trim().parse().ok()?;
        if let KnobFormat::Mapped { from_number, .. } = self {
            return Some(from_number(typed).clamp(min, max));
        }
        let raw = match self {
            KnobFormat::Percent { hundred_percent_at } => typed / 100.0 * hundred_percent_at,
            KnobFormat::SecondsFromMs => typed * 1000.0,
            KnobFormat::Raw { .. }
            | KnobFormat::LogRaw { .. }
            | KnobFormat::Mapped { .. }
            | KnobFormat::StepLabels(_)
            | KnobFormat::Steps { .. }
            | KnobFormat::Frequency => typed,
        };
        Some(raw.clamp(min, max))
    }
}

/// `labels` at `value` rounded down (the step a stepped knob's raw
/// position is on), clamped.
fn step_label(labels: &[&'static str], value: f32) -> &'static str {
    let idx = (value.floor() as isize).clamp(0, labels.len() as isize - 1) as usize;
    labels[idx]
}

/// A stepped knob's raw position runs over `[min, max + 1)`, so that
/// rounding down gives every whole step the same share of the arc; this
/// keeps the top strictly below `max + 1`.
const STEPPED_TOP_MARGIN: f32 = 0.001;

/// The top of a stepped knob's raw range for a control spanning
/// `min..=max` in whole steps.
fn stepped_raw_top(max: f32) -> f32 {
    max + 1.0 - STEPPED_TOP_MARGIN
}

/// The whole step a raw stepped-knob position is on.
fn stepped_value(raw: f32, min: f32, max: f32) -> f32 {
    raw.floor().clamp(min, max)
}

/// Mid-step raw position for a whole `value`, where a re-seeded knob
/// lands.
fn stepped_raw_for(value: f32) -> f32 {
    value + 0.5
}

/// Every plugin-panel knob's own face fill — solid black, requested
/// live ("invert the color of the grey circle... I found that I have
/// trouble reading the value") once the panel background around it
/// became noticeably lighter (`theme::palette().plugin_panel_fill`):
/// an unfilled (transparent) knob face read as low-contrast against
/// that lighter backdrop. `knob_control_ui`/`pan_knob_control_ui`/
/// `nested_knob_ui` are the only callers that should ever use this —
/// anything drawn outside a plugin panel (the Mixer's VU knobs, the
/// Tracks-pane input-gain knob) stays unfilled, `None`, unaffected.
const PLUGIN_KNOB_FILL: Option<egui::Color32> = Some(egui::Color32::BLACK);

/// The stepped-knob dance `knob_control_ui`/`pan_knob_control_ui` both
/// need for a `KnobFormat::is_stepped` control: the knob itself turns
/// continuously over `[min, max + 1)` (its raw position kept per widget
/// in `ui.memory`, never rounded, so a drag glides instead of
/// restarting from a snapped value every frame -- see
/// `StyleGuideAndTips.md` section 4), and the control receives that raw
/// position rounded down, so every step is equally easy to reach. The
/// raw position is re-seeded mid-step from the control whenever the two
/// disagree (a project load, automation, the plugin's own GUI), which
/// can't happen mid-drag since the control then holds this knob's own
/// last write. Returns the response with the control's value before and
/// its stepped value after the knob, for `commit_control_edit`. `draw`'s only job is to paint the knob and update `raw`
/// (drag/scroll/double-click/typed entry) via whichever of `knob_ui`/
/// `pan_knob_ui` the caller wants -- pulled out so every caller gets the
/// floor-to-a-whole-step guarantee once, rather than needing its own
/// copy. Missing it silently let a stepped control drift to a
/// fractional value that still *displayed* as a whole number
/// (`KnobFormat::Steps::display` floors for display) -- TriadicSynth's
/// own Coarse knob, once it became centered/bipolar and so started
/// calling `pan_knob_ui` directly with no such dance at all, reported
/// live as slow beating between two "identically tuned" oscillators
/// that, underneath, no longer actually agreed to the same fraction of
/// a semitone.
fn stepped_knob_control(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    draw: impl FnOnce(&mut egui::Ui, &mut f32, f32, f32) -> egui::Response,
) -> (egui::Response, f32, f32) {
    let raw_id = id.with("stepped_raw");
    let current = control.value.get();
    let value = stepped_value(current, control.min(), control.max());
    let mut raw: f32 = ui
        .memory(|m| m.data.get_temp(raw_id))
        .unwrap_or_else(|| stepped_raw_for(value));
    if stepped_value(raw, control.min(), control.max()) != value {
        raw = stepped_raw_for(value);
    }
    let top = stepped_raw_top(control.max());
    let resp = draw(ui, &mut raw, control.min(), top);
    raw = raw.clamp(control.min(), top);
    ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
    (
        resp,
        current,
        stepped_value(raw, control.min(), control.max()),
    )
}

/// Lands a widget's edit of `control` (`before` is the value the widget
/// read, `after` what it holds now): a drag's start marks it
/// user-controlled, an edit goes through `parameters::apply_user_edit`
/// (latch, then write, then touch), and a drag's end releases it. Without
/// an edit, a differing `after` (a stepped knob flooring a fractional
/// value) is written plainly, with no latch; an equal one isn't written,
/// so an idle widget can't put back a value automation replaced since
/// the widget read it.
pub(crate) fn commit_control_edit(
    control: &effects::EffectControl,
    resp: &egui::Response,
    before: f32,
    after: f32,
) {
    if resp.drag_started() {
        control.set_user_controlled(true);
    }
    if resp.changed() {
        parameters::apply_user_edit(control, after);
    } else if after != before {
        control.value.set(after);
    }
    if resp.drag_stopped() {
        control.set_user_controlled(false);
    }
}

/// Declares the travel a knob drawn with `format` gives `control`, so
/// automation (`EffectControl::apply_automated_percent`) moves the knob
/// the way a hand does. A panel's knob is the source of truth for its
/// parameter's taper; `ui::seed_control_tapers` declares the same thing
/// at load, before the panel has ever been drawn. Any other knob on the
/// same control must use the panel's format too (`effects_ui::
/// panel_knob_formats`): two knobs in different formats on screen at once
/// flip the taper every frame, and automation jumps between two values.
pub(crate) fn declare_knob_taper(control: &effects::EffectControl, format: KnobFormat) {
    if control.range.declared_taper() != Some(format.taper()) {
        control.range.set_taper(format.taper());
    }
}

/// The one way to draw a knob bound to an `EffectControl`: `knob_ui`
/// plus the touch and user-controlled hooks the automation pass relies
/// on, and (`stepped_knob_control`) a stepped `format`'s own floor-to-a-
/// whole-step guarantee.
pub(crate) fn knob_control_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) -> egui::Response {
    // Every caller of `knob_control_ui` is plugin-panel code, running
    // inside a `theme::plugin_visuals(accent)` scope — the accent is
    // already sitting in `selection.bg_fill`, so this reads it straight
    // off `Visuals` rather than needing an extra parameter threaded
    // through every one of this function's own call sites.
    let ring_accent = Some(ui.visuals().selection.bg_fill);
    declare_knob_taper(control, format);
    let (resp, before, after) = if format.is_stepped() {
        stepped_knob_control(ui, id, control, |ui, raw, min, top| {
            knob_ui(
                ui,
                id,
                raw,
                min,
                top,
                size,
                stepped_raw_for(control.default()),
                format,
                PLUGIN_KNOB_FILL,
                ring_accent,
            )
        })
    } else {
        let before = control.value.get();
        let mut v = before;
        let resp = knob_ui(
            ui,
            id,
            &mut v,
            control.min(),
            control.max(),
            size,
            control.default(),
            format,
            PLUGIN_KNOB_FILL,
            ring_accent,
        );
        (resp, before, v)
    };
    // A manual edit wins over automation for the rest of the pass; both
    // drag edges latch too, so a drag held across a loop wrap still owns
    // the new pass.
    commit_control_edit(control, &resp, before, after);
    resp
}

/// `knob_control_ui` over `min..=max` instead of the control's own range,
/// for a parameter whose useful span depends on another setting (an EQ
/// band's Q per filter type). The value shows clamped into that span; a
/// value only clamped, not edited, is never written back, so an idle knob
/// can't overwrite what automation put there. The taper is declared as
/// usual, but automation spans the control's whole range, not `min..=max`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_control_ui_in_range(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    min: f32,
    max: f32,
    default: f32,
) -> egui::Response {
    let ring_accent = Some(ui.visuals().selection.bg_fill);
    declare_knob_taper(control, format);
    let before = control.value.get().clamp(min, max);
    let mut v = before;
    let resp = knob_ui(
        ui,
        id,
        &mut v,
        min,
        max,
        size,
        default.clamp(min, max),
        format,
        PLUGIN_KNOB_FILL,
        ring_accent,
    );
    commit_control_edit(control, &resp, before, v);
    resp
}

/// `knob_control_ui`, but for a bipolar (pan-like) `EffectControl` —
/// `pan_knob_ui`'s centered-arc geometry, otherwise identical (accent
/// read the same way off the ambient `plugin_visuals` scope, same
/// touch/drag-wins-over-automation tracking, same `stepped_knob_
/// control` floor-to-a-whole-step guarantee for a stepped format).
pub(crate) fn pan_knob_control_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) -> egui::Response {
    let ring_accent = ui.visuals().selection.bg_fill;
    declare_knob_taper(control, format);
    let (resp, before, after) = if format.is_stepped() {
        stepped_knob_control(ui, id, control, |ui, raw, min, top| {
            pan_knob_ui(
                ui,
                id,
                raw,
                min,
                top,
                size,
                stepped_raw_for(control.default()),
                format,
                PLUGIN_KNOB_FILL,
                ring_accent,
            )
        })
    } else {
        let before = control.value.get();
        let mut v = before;
        let resp = pan_knob_ui(
            ui,
            id,
            &mut v,
            control.min(),
            control.max(),
            size,
            control.default(),
            format,
            PLUGIN_KNOB_FILL,
            ring_accent,
        );
        (resp, before, v)
    };
    commit_control_edit(control, &resp, before, after);
    resp
}

#[cfg(test)]
mod stepped_knob_tests {
    use super::*;

    #[test]
    fn every_step_gets_an_equal_share_of_the_raw_range() {
        // Five values, 1..=5: raw runs 1.0 up to (not including) 6.0.
        let (min, max) = (1.0, 5.0);
        let top = stepped_raw_top(max);
        assert!(top < 6.0 && top > 5.99);
        for step in 1..=5 {
            let lo = step as f32;
            assert_eq!(stepped_value(lo, min, max), step as f32);
            assert_eq!(stepped_value(lo + 0.999, min, max), step as f32);
        }
        assert_eq!(
            stepped_value(top, min, max),
            5.0,
            "the very top is still the last step"
        );
        assert_eq!(
            stepped_value(0.2, min, max),
            1.0,
            "below the range clamps up"
        );
    }

    /// An idle knob writes nothing and latches nothing: a smooth knob
    /// leaves the control alone (so it can't put back a value automation
    /// just replaced), and a stepped one only floors a fractional value.
    #[test]
    fn an_idle_knob_neither_writes_nor_latches() {
        let control = |value: f32| {
            effects::EffectControl::new(
                "P".to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(value)),
                1.0,
                5.0,
                1.0,
            )
        };
        let smooth = control(2.25);
        let stepped = control(3.2);
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                knob_control_ui(
                    ui,
                    egui::Id::new("smooth"),
                    &smooth,
                    KnobSize::L,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: "",
                    },
                );
                knob_control_ui(
                    ui,
                    egui::Id::new("stepped"),
                    &stepped,
                    KnobSize::L,
                    KnobFormat::Steps { suffix: "" },
                );
            });
        });
        assert_eq!(smooth.value.get(), 2.25);
        assert!(!smooth.is_automation_overridden());
        assert_eq!(stepped.value.get(), 3.0, "floored to a whole step");
        assert!(
            !stepped.is_automation_overridden(),
            "flooring isn't a user edit"
        );
    }

    /// A sub-range knob over a value outside its span shows it clamped
    /// but, idle, writes nothing back.
    #[test]
    fn an_idle_sub_range_knob_leaves_an_out_of_range_value_alone() {
        let control = effects::EffectControl::new(
            "Q".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(18.0)),
            0.1,
            18.0,
            1.0,
        );
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                knob_control_ui_in_range(
                    ui,
                    egui::Id::new("q"),
                    &control,
                    KnobSize::L,
                    KnobFormat::LogRaw {
                        decimals: 2,
                        suffix: "",
                    },
                    0.5,
                    6.0,
                    0.7,
                );
            });
        });
        assert_eq!(control.value.get(), 18.0);
        assert!(!control.is_automation_overridden());
    }

    /// Two frames in one context: the raw position seeds mid-step from the
    /// control, and re-seeds when the control changes underneath it.
    #[test]
    fn raw_position_reseeds_from_an_external_change() {
        let control = effects::EffectControl::new(
            "Voices".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(3.0)),
            1.0,
            5.0,
            1.0,
        );
        let ctx = egui::Context::default();
        let id = egui::Id::new("stepped_probe");
        let raw_after = |ctx: &egui::Context| -> f32 {
            let mut raw = f32::NAN;
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    knob_control_ui(
                        ui,
                        id,
                        &control,
                        KnobSize::L,
                        KnobFormat::Steps { suffix: "" },
                    );
                    raw = ui
                        .memory(|m| m.data.get_temp(id.with("stepped_raw")))
                        .unwrap_or(f32::NAN);
                });
            });
            raw
        };
        assert_eq!(raw_after(&ctx), 3.5);
        assert_eq!(
            control.value.get(),
            3.0,
            "an untouched knob writes the value back unchanged"
        );
        control.value.set(5.0);
        assert_eq!(
            raw_after(&ctx),
            5.5,
            "re-seeded mid-step from the external write"
        );
        assert_eq!(control.value.get(), 5.0);
    }

    /// Reported live: TriadicSynth's Coarse ("step") knob is `KnobFormat
    /// ::Steps` and, since it became a centered/bipolar knob (`labeled_
    /// knob`'s `centered: true`), draws through `pan_knob_control_ui`
    /// rather than `knob_control_ui` -- and `pan_knob_control_ui` never
    /// had this module's own stepped-raw/floor dance, only ever having
    /// been used for genuinely continuous (Pan) controls before. A drag
    /// therefore wrote a raw, unfloored value straight to the control:
    /// still *displayed* as a whole number (`KnobFormat::Steps::display`
    /// floors for display), but two separately-dragged knobs each
    /// showing the same number could easily disagree by a fraction of a
    /// semitone underneath -- inaudible on a short note, audible as slow
    /// beating between two "identically tuned" oscillators on a long
    /// held one, which is exactly what was reported.
    #[test]
    fn pan_knob_control_ui_floors_a_stepped_control_the_same_way_after_a_drag() {
        let control = effects::EffectControl::new(
            "Osc 1 Coarse".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
            -24.0,
            24.0,
            0.0,
        );
        let ctx = egui::Context::default();
        let id = egui::Id::new("coarse_probe");
        let format = KnobFormat::Steps { suffix: " st" };

        // Frame 0: draw once, untouched, just to find the knob's own
        // screen rect (a headless pass still lays it out deterministically).
        let mut knob_rect = egui::Rect::NOTHING;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = pan_knob_control_ui(ui, id, &control, KnobSize::L, format);
                knob_rect = resp.rect;
            });
        });
        let center = knob_rect.center();

        // Frame 1: press on the knob.
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(center),
                    egui::Event::PointerButton {
                        pos: center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pan_knob_control_ui(ui, id, &control, KnobSize::L, format);
                });
            },
        );

        // A handful of small incremental moves while still held -- a
        // real drag needs several frames of accumulated motion before
        // `egui` itself classifies it as a drag rather than a click.
        let mut pos = center;
        for _ in 0..8 {
            pos += egui::vec2(0.0, -3.0);
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        pan_knob_control_ui(ui, id, &control, KnobSize::L, format);
                    });
                },
            );
        }

        let value = control.value.get();
        assert_eq!(
            value,
            value.floor(),
            "a Steps-formatted control must always land on a whole step, \
             even when drawn through the centered/bipolar knob path: got {value}"
        );
    }
}

#[cfg(test)]
mod knob_format_tests {
    use super::*;

    #[test]
    fn volume_style_percent_shows_the_raw_value_directly() {
        // A host knob at 120 (max headroom) reads "120%".
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.display(120.0), "120%");
        assert_eq!(format.display(100.0), "100%");
        assert_eq!(format.display(0.0), "0%");
    }

    #[test]
    fn zero_to_one_style_percent_scales_up_by_a_hundred() {
        // A CLAP param stored 0.0..=1.0 (Sustain, oscillator Level) --
        // its own max (1.0) is what counts as 100%.
        let format = KnobFormat::Percent {
            hundred_percent_at: 1.0,
        };
        assert_eq!(format.display(0.7), "70%");
        assert_eq!(format.display(1.0), "100%");
    }

    #[test]
    fn note_division_shows_the_label_not_the_raw_index() {
        const LABELS: [&str; 13] = [
            "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T", "1/16.",
            "1/16", "1/16T",
        ];
        let format = KnobFormat::StepLabels(&LABELS);
        assert_eq!(format.display(0.0), "1/1");
        assert_eq!(format.display(8.0), "1/8");
        assert_eq!(format.display(12.0), "1/16T");
        // A fractional raw position reads as the step it's on (rounded
        // down, like the value a stepped knob writes) rather than panicking.
        assert_eq!(format.display(7.6), "1/8.");
        assert_eq!(format.display(7.99), "1/8.");
        assert_eq!(
            format.display(-3.0),
            "1/1",
            "clamps below the table's own start"
        );
        assert_eq!(
            format.display(99.0),
            "1/16T",
            "clamps past the table's own end"
        );
    }

    #[test]
    fn symmetric_tension_range_maps_to_signed_percent() {
        let format = KnobFormat::Percent {
            hundred_percent_at: 1.0,
        };
        assert_eq!(format.display(-0.5), "-50%");
        assert_eq!(format.display(-1.0), "-100%");
    }

    #[test]
    fn raw_shows_the_value_unscaled_with_its_own_suffix() {
        let format = KnobFormat::Raw {
            decimals: 0,
            suffix: " st",
        };
        assert_eq!(format.display(-12.0), "-12 st");
        assert_eq!(format.editable(-12.0), "-12");
        assert_eq!(format.parse("7", -24.0, 24.0), Some(7.0));
        assert_eq!(
            format.parse("999", -24.0, 24.0),
            Some(24.0),
            "still clamps like every other format"
        );
    }

    #[test]
    fn seconds_from_ms_converts_and_keeps_three_decimals() {
        assert_eq!(KnobFormat::SecondsFromMs.display(23000.0), "23.000s");
        assert_eq!(KnobFormat::SecondsFromMs.display(5.0), "0.005s");
        assert_eq!(KnobFormat::SecondsFromMs.editable(150.0), "0.150");
    }

    #[test]
    fn parsing_percent_clamps_out_of_range_input_instead_of_erroring() {
        // A volume knob capped at 120 -- typing something wild like
        // "1044" must not panic/error, just clamp to the real max.
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.parse("1044", 0.0, 120.0), Some(120.0));
        assert_eq!(format.parse("-50", 0.0, 120.0), Some(0.0));
        assert_eq!(format.parse("82", 0.0, 120.0), Some(82.0));
    }

    #[test]
    fn parsing_seconds_converts_back_to_milliseconds_and_clamps() {
        assert_eq!(
            KnobFormat::SecondsFromMs.parse("2.50", 0.0, 5000.0),
            Some(2500.0)
        );
        assert_eq!(
            KnobFormat::SecondsFromMs.parse("999", 0.0, 5000.0),
            Some(5000.0)
        );
    }

    #[test]
    fn unparsable_text_returns_none() {
        assert_eq!(HOST_PERCENT_FORMAT.parse("not a number", 0.0, 100.0), None);
        assert_eq!(KnobFormat::SecondsFromMs.parse("", 0.0, 5000.0), None);
    }

    #[test]
    fn a_zero_hundred_percent_reference_does_not_divide_by_zero() {
        let format = KnobFormat::Percent {
            hundred_percent_at: 0.0,
        };
        assert_eq!(format.display(5.0), "0%");
    }
}

fn percent_of(value: f32, hundred_percent_at: f32) -> f32 {
    if hundred_percent_at == 0.0 {
        0.0
    } else {
        value / hundred_percent_at * 100.0
    }
}

/// `value`'s 0..1 knob position under `format`'s mapping -- the one
/// place painting, drag and scroll agree on.
fn knob_t(value: f32, min: f32, max: f32, format: KnobFormat) -> f32 {
    format.taper().position_of(value, min, max)
}

/// Steps `value` by `frac_delta` (a fraction of the full sweep) under
/// `format`'s mapping; shared by drag and scroll handling.
fn step_knob_value(value: f32, min: f32, max: f32, frac_delta: f32, format: KnobFormat) -> f32 {
    match format.taper() {
        Taper::Linear => (value + frac_delta * (max - min)).clamp(min, max),
        taper => {
            let t = (taper.position_of(value, min, max) + frac_delta).clamp(0.0, 1.0);
            taper.value_at(t, min, max)
        }
    }
}

/// "20 Hz", "640 Hz", "1.28 kHz", "12.8 kHz": whole Hz below 1 kHz, three
/// significant digits above.
pub(crate) fn format_frequency(hz: f32) -> String {
    if hz < 1000.0 {
        format!("{hz:.0} Hz")
    } else if hz < 10_000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{:.1} kHz", hz / 1000.0)
    }
}

/// Typed frequency text to Hz: "2500", "2500 Hz", "2.5k", "2.5 kHz"
/// (case-insensitive; `,` accepted as the decimal separator).
fn parse_frequency(text: &str) -> Option<f32> {
    let t = text.trim().to_ascii_lowercase().replace(',', ".");
    let t = t.strip_suffix("hz").unwrap_or(&t).trim_end();
    let (number, scale) = match t.strip_suffix('k') {
        Some(rest) => (rest.trim_end(), 1000.0),
        None => (t, 1.0),
    };
    number.parse::<f32>().ok().map(|v| v * scale)
}

#[cfg(test)]
mod frequency_knob_tests {
    use super::*;

    const MIN: f32 = 20.0;
    const MAX: f32 = 20_000.0;

    fn frequency_to_t(value: f32, min: f32, max: f32) -> f32 {
        KnobFormat::Frequency.taper().position_of(value, min, max)
    }

    fn frequency_from_t(t: f32, min: f32, max: f32) -> f32 {
        KnobFormat::Frequency.taper().value_at(t, min, max)
    }

    /// Every tenth of the sweep is (almost exactly) one octave up:
    /// 20, 40, 80 ... 10k, 20k. 20 Hz..20 kHz is 9.97 octaves, hence
    /// "almost".
    #[test]
    fn each_tenth_of_the_sweep_is_one_octave() {
        let expected = [
            20.0, 40.0, 80.0, 160.0, 320.0, 640.0, 1280.0, 2560.0, 5120.0, 10240.0, 20000.0,
        ];
        for (step, want) in expected.into_iter().enumerate() {
            let got = frequency_from_t(step as f32 / 10.0, MIN, MAX);
            assert!(
                (got / want - 1.0).abs() < 0.025,
                "step {step}: {got} Hz, want ~{want}"
            );
        }
    }

    /// The same drag distance moves the bass by exactly as many octaves
    /// as the treble -- far fewer Hz, which is the whole point.
    #[test]
    fn a_drag_step_is_the_same_ratio_in_the_bass_and_the_treble() {
        let format = KnobFormat::Frequency;
        let bass = step_knob_value(40.0, MIN, MAX, 0.1, format);
        let treble = step_knob_value(5000.0, MIN, MAX, 0.1, format);
        assert!(((bass / 40.0) - (treble / 5000.0)).abs() < 1e-3);
        assert!(
            bass - 40.0 < 50.0,
            "a tenth of a turn in the bass moved {} Hz",
            bass - 40.0
        );
    }

    #[test]
    fn position_and_value_round_trip_and_clamp() {
        for hz in [20.0, 55.0, 440.0, 1000.0, 7_300.0, 20_000.0] {
            let back = frequency_from_t(frequency_to_t(hz, MIN, MAX), MIN, MAX);
            assert!((back / hz - 1.0).abs() < 1e-4, "{hz} -> {back}");
        }
        assert_eq!(frequency_to_t(5.0, MIN, MAX), 0.0);
        assert_eq!(frequency_to_t(30_000.0, MIN, MAX), 1.0);
        // A narrower range still spans the whole sweep.
        assert_eq!(frequency_to_t(2000.0, 20.0, 2000.0), 1.0);
    }

    #[test]
    fn displays_hz_below_1k_and_khz_above() {
        assert_eq!(format_frequency(20.0), "20 Hz");
        assert_eq!(format_frequency(640.0), "640 Hz");
        assert_eq!(format_frequency(1280.0), "1.28 kHz");
        assert_eq!(format_frequency(2500.0), "2.50 kHz");
        assert_eq!(format_frequency(12_800.0), "12.8 kHz");
    }

    #[test]
    fn typed_entry_accepts_hz_and_k_suffixes() {
        let f = KnobFormat::Frequency;
        assert_eq!(f.parse("2500", MIN, MAX), Some(2500.0));
        assert_eq!(f.parse("2.5k", MIN, MAX), Some(2500.0));
        assert_eq!(f.parse(" 2,5 kHz ", MIN, MAX), Some(2500.0));
        assert_eq!(f.parse("440 Hz", MIN, MAX), Some(440.0));
        assert_eq!(f.parse("50k", MIN, MAX), Some(MAX), "clamped to the range");
        assert_eq!(f.parse("bass", MIN, MAX), None);
    }
}

#[cfg(test)]
mod adsr_time_curve_tests {
    use super::*;

    fn adsr_time_to_t(value: f32, min: f32, max: f32) -> f32 {
        KnobFormat::SecondsFromMs
            .taper()
            .position_of(value, min, max)
    }

    fn adsr_time_from_t(t: f32, min: f32, max: f32) -> f32 {
        KnobFormat::SecondsFromMs.taper().value_at(t, min, max)
    }

    // Reference points from the hand-specified table, checked loosely:
    // right ballpark and monotonic, not an exact reproduction.
    #[test]
    fn attack_curve_roughly_matches_the_reference_table() {
        let min = 0.0;
        let max = 32_000.0; // 32s, ms
        let at = |t: f32| adsr_time_from_t(t, min, max) / 1000.0;
        assert_eq!(at(0.0), 0.0);
        assert!((at(0.25) - 0.08).abs() < 0.06, "25%: got {}", at(0.25));
        assert!((at(0.5) - 2.0).abs() < 0.5, "50%: got {}", at(0.5));
        assert!((at(0.75) - 10.0).abs() < 1.5, "75%: got {}", at(0.75));
        assert_eq!(at(1.0), 32.0);
    }

    #[test]
    fn hold_curve_roughly_matches_the_reference_table() {
        let min = 0.0;
        let max = 4_000.0; // 4s, ms
        let at = |t: f32| adsr_time_from_t(t, min, max) / 1000.0;
        assert_eq!(at(0.0), 0.0);
        assert!((at(0.25) - 0.01).abs() < 0.01, "25%: got {}", at(0.25));
        assert!((at(0.5) - 0.2).abs() < 0.07, "50%: got {}", at(0.5));
        assert!((at(0.75) - 1.3).abs() < 0.2, "75%: got {}", at(0.75));
        assert_eq!(at(1.0), 4.0);
    }

    #[test]
    fn curve_is_monotonic_and_covers_the_full_range() {
        let min = 0.0;
        let max = 32_000.0;
        let mut prev = -1.0;
        let mut t = 0.0;
        while t <= 1.0 {
            let v = adsr_time_from_t(t, min, max);
            assert!(v >= prev, "curve must never decrease as t increases");
            prev = v;
            t += 0.01;
        }
        assert_eq!(adsr_time_from_t(0.0, min, max), min);
        assert_eq!(adsr_time_from_t(1.0, min, max), max);
    }

    #[test]
    fn to_t_and_from_t_round_trip() {
        let min = 0.0;
        let max = 32_000.0;
        for value in [0.0, 80.0, 2000.0, 10_000.0, 32_000.0] {
            let t = adsr_time_to_t(value, min, max);
            let back = adsr_time_from_t(t, min, max);
            assert!(
                (back - value).abs() < 1.0,
                "round trip drifted: {value} -> t={t} -> {back}"
            );
        }
    }

    #[test]
    fn near_zero_drag_moves_the_value_much_less_than_a_linear_mapping_would() {
        // The same small step near the start must move the value much
        // less than linear would.
        let min = 0.0;
        let max = 32_000.0;
        let linear_at_t = |t: f32| min + (max - min) * t;
        let small_t = 0.05;
        assert!(
            adsr_time_from_t(small_t, min, max) < linear_at_t(small_t) * 0.1,
            "curve should be far below the linear mapping this close to 0"
        );
    }
}

/// A hand-drawn knob: drag or scroll to adjust (with a live value popup),
/// double-click to reset to `default`, right-click to type a value.
/// `fill`: `None` leaves the face transparent (the pane background shows
/// through — the Tracks-pane/Mixer style, `ring_accent: None` too); `Some
/// (color)` paints an opaque disc first (every plugin-panel caller passes
/// `Some(Color32::BLACK)` here, for contrast against the lighter panel
/// background — requested live, "the grey circle that now indicates a
/// knob" read as low-contrast once un-filled). See `vu_knob_ui` for a
/// knob whose face is a VU meter instead of a flat fill. `ring_accent`:
/// `Some(accent)` draws the accent ring-arc style (every plugin-panel
/// caller) plus a thin white pointer line at the value's own current
/// angle (`knob_at_rect`); `None` keeps the original flat disc-and-
/// pointer geometry (Mixer/Tracks-pane).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    fill: Option<egui::Color32>,
    ring_accent: Option<egui::Color32>,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(
        ui,
        rect,
        id,
        value,
        min,
        max,
        default,
        format,
        KnobFace {
            fill,
            ring_accent,
            centered: false,
        },
    )
}

/// `knob_ui`, but for a bipolar (pan-like) control: the accent arc is
/// empty exactly at the midpoint of `min`..`max` and grows outward
/// toward either extreme the further the value strays from it, instead
/// of the usual sweep-from-one-end used for every other knob. A new,
/// dedicated primitive (not a flag on `knob_ui`) so every existing
/// caller stays completely untouched. `fill`: same convention as
/// `knob_ui`'s own; see `vu_pan_knob_ui` for one with a VU-meter disc
/// behind it instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pan_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    fill: Option<egui::Color32>,
    ring_accent: egui::Color32,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(
        ui,
        rect,
        id,
        value,
        min,
        max,
        default,
        format,
        KnobFace {
            fill,
            ring_accent: Some(ring_accent),
            centered: true,
        },
    )
}

/// The largest of `L`/`M`/`S` that fits `available` points, falling back
/// to `S`; a pure function so it's testable.
#[allow(dead_code)] // groundwork for `adaptive_knob_ui` — see its own doc comment
fn pick_knob_size(available: f32) -> KnobSize {
    [KnobSize::L, KnobSize::M, KnobSize::S]
        .into_iter()
        .find(|s| s.px() <= available)
        .unwrap_or(KnobSize::S)
}

/// `knob_ui` that picks its own size from the space available; no call
/// site needs it yet (toolkit groundwork).
#[allow(dead_code)]
pub(crate) fn adaptive_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    format: KnobFormat,
) -> egui::Response {
    let size = pick_knob_size(ui.available_size().min_elem());
    knob_ui(ui, id, value, min, max, size, default, format, None, None)
}

/// The clip-warning overlay's primary toggle rate; the on-screen rate
/// is higher and irregular, see `vu_clip_flicker_on`.
const VU_CLIP_FLICKER_HZ: f64 = 17.0;
/// A second wave at a non-integer ratio, so the pair never
/// re-synchronizes on a short cycle.
const VU_CLIP_FLICKER_HZ_2: f64 = VU_CLIP_FLICKER_HZ * 1.37;

/// A stable per-id phase offset in `[0, 1)` so knobs don't flicker in
/// lockstep. Fibonacci-hashed and truncated to 53 bits first: casting a
/// large `u64` straight to `f64` drops exactly the low bits the fraction
/// depends on.
fn vu_clip_flicker_phase(id: egui::Id) -> f64 {
    let mixed = id.value().wrapping_mul(0x9E3779B97F4A7C15);
    let low53 = mixed & ((1u64 << 53) - 1);
    low53 as f64 / (1u64 << 53) as f64
}

/// Whether the clip-warning overlay is visible at `time`: two square
/// waves at an incommensurate ratio, XORed, read as an irregular flicker
/// rather than a metronomic blink. Pure, for testing.
fn vu_clip_flicker_on(time: f64, phase: f64, hz: f64) -> bool {
    let primary = ((time * hz + phase).floor() as i64).rem_euclid(2) == 0;
    let secondary = ((time * hz * 1.37 + phase * 1.71).floor() as i64).rem_euclid(2) == 0;
    primary ^ secondary
}

/// `knob_ui` with a VU-meter disc painted behind it when `vu_fill` is
/// `Some` (the Mixer/Tracks pane's own volume knobs) — `None` leaves the
/// same transparent face `knob_ui` gets. `clipping` never changes the base
/// color; it superimposes a white disc that flickers irregularly.
/// `ring_accent`: see `knob_ui`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn vu_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    vu_fill: Option<egui::Color32>,
    clipping: bool,
    ring_accent: Option<egui::Color32>,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let response = knob_at_rect(
        ui,
        rect,
        id,
        value,
        min,
        max,
        default,
        format,
        KnobFace {
            fill: vu_fill,
            ring_accent,
            centered: false,
        },
    );
    if clipping {
        paint_clip_flicker(ui, rect, size, id);
    }
    response
}

/// The clip-warning flicker `vu_knob_ui`/`vu_pan_knob_ui` paint on top of
/// the knob when clipping: a white disc that flashes irregularly (see
/// `vu_clip_flicker_on`), the loudest thing on screen for a moment.
/// Shared so the two don't each carry their own copy of the same logic.
fn paint_clip_flicker(ui: &mut egui::Ui, rect: egui::Rect, size: f32, id: egui::Id) {
    let time = ui.input(|i| i.time);
    if vu_clip_flicker_on(time, vu_clip_flicker_phase(id), VU_CLIP_FLICKER_HZ) {
        ui.painter()
            .circle_filled(rect.center(), size / 2.0, egui::Color32::WHITE);
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(
            1.0 / (VU_CLIP_FLICKER_HZ_2 * 2.0),
        ));
}

/// `vu_knob_ui`, but for a bipolar (pan-like) control — see `pan_knob_ui`
/// for the arc-geometry difference this makes; everything else (VU disc,
/// clip flicker) is identical. Not wired to any real call site yet: the
/// Mixer/Master Pan knob is still the plain disc-and-pointer style (a
/// separate, not-yet-done pass) — groundwork ready for it, same as
/// `adaptive_knob_ui` above.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn vu_pan_knob_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    vu_fill: Option<egui::Color32>,
    clipping: bool,
    ring_accent: egui::Color32,
) -> egui::Response {
    let size_px = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size_px, size_px), egui::Sense::hover());
    let response = knob_at_rect(
        ui,
        rect,
        id,
        value,
        min,
        max,
        default,
        format,
        KnobFace {
            fill: vu_fill,
            ring_accent: Some(ring_accent),
            centered: true,
        },
    );
    if clipping {
        paint_clip_flicker(ui, rect, size_px, id);
    }
    response
}

/// A bare round light (the disc `vu_knob_ui` paints behind a knob) for a
/// meter with no value to turn, such as the CPU light. Paint only.
pub(crate) fn vu_light_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: KnobSize,
    fill: egui::Color32,
    overloaded: bool,
) -> egui::Response {
    let size = size.px();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let painter = ui.painter();
    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
    );
    if overloaded {
        let time = ui.input(|i| i.time);
        if vu_clip_flicker_on(time, vu_clip_flicker_phase(id), VU_CLIP_FLICKER_HZ) {
            ui.painter()
                .circle_filled(center, radius, egui::Color32::WHITE);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(
                1.0 / (VU_CLIP_FLICKER_HZ_2 * 2.0),
            ));
    }
    response
}

#[cfg(test)]
mod vu_clip_flicker_tests {
    use super::*;

    #[test]
    fn is_deterministic_for_the_same_inputs() {
        let hz = VU_CLIP_FLICKER_HZ;
        for t in [0.0, 0.123, 0.5, 1.777] {
            assert_eq!(
                vu_clip_flicker_on(t, 0.0, hz),
                vu_clip_flicker_on(t, 0.0, hz),
                "the same (time, phase, hz) must always agree with itself"
            );
        }
    }

    #[test]
    fn toggles_more_often_than_the_primary_wave_alone() {
        // The combined wave should toggle at least as often as either
        // alone.
        let hz = VU_CLIP_FLICKER_HZ;
        let window_seconds = 1.0;
        let samples = 4000;
        let mut transitions = 0;
        let mut prev = vu_clip_flicker_on(0.0, 0.0, hz);
        for i in 1..samples {
            let t = window_seconds * i as f64 / samples as f64;
            let cur = vu_clip_flicker_on(t, 0.0, hz);
            if cur != prev {
                transitions += 1;
            }
            prev = cur;
        }
        assert!(
            transitions as f64 > hz,
            "expected more than {hz} transitions/sec from the combined wave, got {transitions}"
        );
    }

    #[test]
    fn is_not_perfectly_periodic_at_the_primary_rate() {
        // A single square wave repeats every 1/hz; the combined wave
        // shouldn't, which is what reads as irregular.
        let hz = VU_CLIP_FLICKER_HZ;
        let period = 1.0 / hz;
        let reference = vu_clip_flicker_on(0.01, 0.0, hz);
        let differs =
            (1..20).any(|k| vu_clip_flicker_on(0.01 + period * k as f64, 0.0, hz) != reference);
        assert!(differs, "expected the flicker pattern to eventually drift out of sync with the primary wave's own period");
    }

    #[test]
    fn different_phases_disagree_across_a_full_cycle() {
        // Two knobs clipping together must disagree at some point over a
        // full period.
        let hz = VU_CLIP_FLICKER_HZ;
        let disagreement = (0..24).any(|i| {
            let t = i as f64 / (hz * 2.0);
            vu_clip_flicker_on(t, 0.0, hz) != vu_clip_flicker_on(t, 0.5, hz)
        });
        assert!(disagreement, "a half-cycle phase offset should disagree with zero phase somewhere across a full cycle");
    }

    #[test]
    fn phase_is_deterministic_and_spreads_across_distinct_ids() {
        let p1 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        let p2 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        assert_eq!(p1, p2, "the same id must always produce the same phase");

        let p3 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 2)));
        assert_ne!(
            p1, p3,
            "different ids should (almost always) land on different phases"
        );
        assert!((0.0..1.0).contains(&p1) && (0.0..1.0).contains(&p3));
    }
}

/// Two knobs drawn concentrically in one layout slot; the inner one
/// (drawn second) wins where the hit boxes overlap, so keep `inner_size`
/// enough smaller that a real outer-only ring remains. Plugin-panel-only,
/// so always the accent ring style; `accent` is required rather than
/// `Option`.
#[allow(clippy::too_many_arguments)]
fn nested_knob_ui(
    ui: &mut egui::Ui,
    outer_id: egui::Id,
    outer_value: &mut f32,
    outer_min: f32,
    outer_max: f32,
    outer_size: KnobSize,
    outer_default: f32,
    outer_format: KnobFormat,
    inner_id: egui::Id,
    inner_value: &mut f32,
    inner_min: f32,
    inner_max: f32,
    inner_size: KnobSize,
    inner_default: f32,
    inner_format: KnobFormat,
    accent: egui::Color32,
) -> (egui::Response, egui::Response) {
    let outer_size = outer_size.px();
    let inner_size = inner_size.px();
    // Both knobs need their own opaque black face, same as every other
    // plugin-panel knob (`PLUGIN_KNOB_FILL`) -- an unfilled inner
    // (tension) knob let the outer knob's own accent arc show through
    // it where the two overlap, reported live as the Attack knob
    // "shining through" the Attack-tension knob.
    let face = KnobFace {
        fill: PLUGIN_KNOB_FILL,
        ring_accent: Some(accent),
        centered: false,
    };
    let (outer_rect, _) =
        ui.allocate_exact_size(egui::vec2(outer_size, outer_size), egui::Sense::hover());
    let outer_response = knob_at_rect(
        ui,
        outer_rect,
        outer_id,
        outer_value,
        outer_min,
        outer_max,
        outer_default,
        outer_format,
        face,
    );
    let inner_rect =
        egui::Rect::from_center_size(outer_rect.center(), egui::vec2(inner_size, inner_size));
    let inner_response = knob_at_rect(
        ui,
        inner_rect,
        inner_id,
        inner_value,
        inner_min,
        inner_max,
        inner_default,
        inner_format,
        face,
    );
    (outer_response, inner_response)
}

/// A knob's paint-only appearance, separate from its interaction logic
/// (unchanged below) — grouped into one struct rather than two adjacent
/// `Option<Color32>` parameters specifically so a call site can't
/// transpose them by accident.
#[derive(Clone, Copy, Default)]
pub(crate) struct KnobFace {
    /// `None` = the face is fully transparent (nothing painted behind the
    /// ring, so the pane background — or a VU meter's own disc, drawn by
    /// the caller underneath — shows through). `Some(color)` paints an
    /// opaque disc first, in that color, before the ring: the Mixer's own
    /// "the knob's face doubles as a VU meter" trick (`vu_knob_ui`).
    pub fill: Option<egui::Color32>,
    /// `None` keeps the original flat pointer-knob geometry (state-
    /// dependent gray ring + a straight radial pointer line).
    /// `Some(accent)` switches to a dim full-circle track ring plus an
    /// accent-colored arc covering the value's own fraction of the
    /// sweep, plus a thin white pointer line at the value's own current
    /// angle (drawn regardless of the arc, so the exact setting is
    /// always readable even when the arc itself is empty).
    pub ring_accent: Option<egui::Color32>,
    /// Only meaningful with `ring_accent: Some(_)`. `false` (every
    /// existing caller): the arc sweeps from the ring's own start angle
    /// up to the value's fraction of the full sweep, same as before.
    /// `true` (pan-like, bipolar controls — see `pan_knob_ui`): the arc
    /// instead grows outward from the *center* of the sweep, vanishing
    /// entirely when the value sits exactly at the midpoint of `min`..
    /// `max` — an empty, "clear" ring at the neutral position, a longer
    /// arc toward either extreme the further the value strays from it.
    pub centered: bool,
}

/// `knob_at_rect`'s accent-arc start/end angle. `centered` (see
/// `KnobFace::centered`): the arc grows from the sweep's own midpoint
/// outward, collapsing to zero length exactly at `t == 0.5`; otherwise
/// the ordinary sweep from `start_angle`. Pure, so the "empty exactly at
/// center" invariant is testable without a real paint pass.
fn arc_angles(start_angle: f32, sweep: f32, t: f32, centered: bool) -> (f32, f32) {
    if centered {
        let center_angle = start_angle + 0.5 * sweep;
        (center_angle, center_angle + (t - 0.5) * sweep)
    } else {
        (start_angle, start_angle + t * sweep)
    }
}

#[cfg(test)]
mod arc_angles_tests {
    use super::*;

    #[test]
    fn centered_arc_is_zero_length_exactly_at_the_midpoint() {
        let (start, end) = arc_angles(0.0, std::f32::consts::TAU, 0.5, true);
        assert_eq!(start, end, "no arc at all at t == 0.5");
    }

    #[test]
    fn centered_arc_grows_toward_either_extreme_and_is_symmetric() {
        let (start, low) = arc_angles(0.0, std::f32::consts::TAU, 0.0, true);
        let (_, high) = arc_angles(0.0, std::f32::consts::TAU, 1.0, true);
        let low_len = (low - start).abs();
        let high_len = (high - start).abs();
        assert!(low_len > 0.0 && high_len > 0.0, "both extremes draw an arc");
        assert!(
            (low_len - high_len).abs() < 1e-5,
            "the two extremes should be equally far from center: {low_len} vs {high_len}"
        );
        // And they bow in opposite directions from center.
        assert!((low - start) * (high - start) < 0.0);
    }

    #[test]
    fn centered_arc_length_is_proportional_to_distance_from_center() {
        let (start, quarter) = arc_angles(0.0, std::f32::consts::TAU, 0.75, true);
        let (_, half) = arc_angles(0.0, std::f32::consts::TAU, 1.0, true);
        assert!((quarter - start).abs() < (half - start).abs());
    }

    #[test]
    fn non_centered_arc_is_unchanged_from_the_original_sweep() {
        // Regression guard: adding `centered` must not perturb the
        // existing (default) geometry every other knob still uses.
        let (start, end) = arc_angles(1.0, 2.0, 0.3, false);
        assert_eq!(start, 1.0);
        assert_eq!(end, 1.0 + 0.3 * 2.0);
    }
}

/// Takes this frame's smoothed wheel delta so an enclosing `ScrollArea`
/// (which scrolls on `smooth_scroll_delta` in its `end`, after its
/// content ran) doesn't also scroll while a hovered widget uses the
/// wheel. Every frame while hovered, since the smoothed delta trails a
/// wheel notch by several frames after `raw_scroll_delta` is spent.
pub(crate) fn claim_wheel(ui: &egui::Ui) {
    ui.ctx().input_mut(|i| i.smooth_scroll_delta.y = 0.0);
}

/// The interactive/drawing guts of a knob at an allocated `rect`, so
/// `nested_knob_ui` can place two around one center. Drag/scroll adjust
/// with a live popup, double-click resets, right-click opens a text box
/// (Enter confirms, clamped; Escape leaves it). `face` controls the paint
/// only — see `KnobFace`.
#[allow(clippy::too_many_arguments)]
fn knob_at_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    format: KnobFormat,
    face: KnobFace,
) -> egui::Response {
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut show_value_popup = false;

    if response.dragged() {
        let delta = -response.drag_delta().y;
        *value = step_knob_value(*value, min, max, delta * 0.6 / 100.0, format);
        response.mark_changed();
        show_value_popup = true;
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = step_knob_value(*value, min, max, scroll * 0.1 / 100.0, format);
            response.mark_changed();
            show_value_popup = true;
        }
        claim_wheel(ui);
    }

    // Double-click resets; manual entry is on right-click.
    if response.double_clicked() {
        *value = default.clamp(min, max);
        response.mark_changed();
    }

    // `secondary_clicked()` doesn't reliably fire for a `click_and_drag`
    // interact here; check the raw pointer event against the rect.
    let right_clicked = ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| rect.contains(p));

    let editing_id = id.with("editing");
    let buf_id = id.with("buf");
    if right_clicked {
        ui.memory_mut(|m| {
            m.data.insert_temp(editing_id, true);
            m.data.insert_temp(buf_id, format.editable(*value));
        });
    }

    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id).unwrap_or(false));
    let just_opened = right_clicked;
    if editing {
        let mut buf: String = ui.memory(|m| m.data.get_temp(buf_id).unwrap_or_default());
        let mut close_editing = false;
        egui::Area::new(id.with("edit_area"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let text_response =
                        ui.add(egui::TextEdit::singleline(&mut buf).desired_width(44.0));
                    if just_opened {
                        text_response.request_focus();
                    }
                    let confirmed =
                        text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if confirmed {
                        if let Some(v) = format.parse(&buf, min, max) {
                            *value = v;
                            response.mark_changed();
                        }
                        close_editing = true;
                    } else if cancelled || (text_response.lost_focus() && !confirmed) {
                        close_editing = true;
                    }
                });
            });
        ui.memory_mut(|m| {
            m.data.insert_temp(buf_id, buf);
            if close_editing {
                m.data.insert_temp(editing_id, false);
            }
        });
    } else if show_value_popup {
        // The live readout while dragging/scrolling; gone the instant that
        // stops.
        egui::Area::new(id.with("value_popup"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // `Extend` keeps the label on one line; a value wider
                    // than the Area's remembered width wrapped otherwise.
                    ui.add(
                        egui::Label::new(format.display(*value))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
            });
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let color = if response.dragged() || editing {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };

    if let Some(fill) = face.fill {
        painter.circle_filled(center, radius, fill);
    }

    // The painted rotation reflects the drag position `t`, so the pointer/
    // arc angle matches what dragging there felt like.
    let t = knob_t(*value, min, max, format);
    let start_angle = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;

    if let Some(accent) = face.ring_accent {
        // A dim full-circle "track" ring (the same neutral tone pane
        // borders/separators already use), then an accent-colored partial
        // arc on top covering the value's own fraction of the sweep --
        // drawn as a polyline (`Shape::line`, no native arc primitive in
        // this egui version), with a small filled dot at the tip standing
        // in for a round line cap.
        let track_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
        painter.circle_stroke(center, radius, egui::Stroke::new(2.0_f32, track_color));

        let (arc_start_angle, end_angle) = arc_angles(start_angle, sweep, t, face.centered);
        // Centered mode collapses to a zero-length arc exactly at the
        // range's own midpoint (t == 0.5) -- skip painting anything then
        // (an empty/"clear" ring) rather than a degenerate zero-length
        // polyline plus its own tip dot. The non-centered path is always
        // drawn, unchanged from before.
        if !face.centered || (t - 0.5).abs() > f32::EPSILON {
            const ARC_SEGMENTS: usize = 24;
            let arc_points: Vec<egui::Pos2> = (0..=ARC_SEGMENTS)
                .map(|i| {
                    let a = arc_start_angle
                        + (end_angle - arc_start_angle) * (i as f32 / ARC_SEGMENTS as f32);
                    center + egui::vec2(a.cos(), a.sin()) * radius
                })
                .collect();
            if arc_points.len() >= 2 {
                painter.add(egui::Shape::line(
                    arc_points.clone(),
                    egui::Stroke::new(2.0_f32, accent),
                ));
                if let Some(&tip) = arc_points.last() {
                    painter.circle_filled(tip, 1.2, accent);
                }
            }
        }

        // A thin white pointer line at the value's own current angle --
        // always drawn, even when the accent arc itself is empty
        // (centered mode exactly at its own midpoint), since seeing
        // exactly where a knob sits matters most exactly when there's
        // no arc to show it. Requested live: "I have trouble reading
        // the value of the buttons since we removed the white line."
        let pointer_dir = egui::vec2(end_angle.cos(), end_angle.sin());
        painter.line_segment(
            [center, center + pointer_dir * radius * 0.85],
            egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
        );
    } else {
        painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, color));
        let angle = start_angle + t * sweep;
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [center, center + dir * radius * 0.85],
            egui::Stroke::new(2.0_f32, color),
        );
    }

    response
}

/// Exact param names that opt a CLAP instrument into the ADSR knob
/// cluster, in order; a host-side name-matching convenience, not a CLAP
/// convention.
pub(crate) const ADSR_PARAM_NAMES: [&str; 8] = [
    "Attack",
    "Attack Tension",
    "Hold",
    "Decay",
    "Decay Tension",
    "Sustain",
    "Release",
    "Release Tension",
];

/// The format `draw_adsr_knob_cluster` draws slot `slot` (an index into
/// `ADSR_PARAM_NAMES`) with, where it isn't linear: the four time knobs.
pub(crate) fn adsr_cluster_format(slot: usize) -> Option<KnobFormat> {
    matches!(slot, 0 | 2 | 3 | 6).then_some(KnobFormat::SecondsFromMs)
}

/// Which words `draw_adsr_knob_cluster` labels its slots with; `Short`
/// for TriadicSynth's dense three-cluster layout.
#[derive(Clone, Copy)]
pub(crate) enum AdsrLabels {
    Full,
    Short,
}

impl AdsrLabels {
    /// Attack/Hold/Decay/Sustain/Release; tension labels stay hover-only.
    fn words(self) -> [&'static str; 5] {
        match self {
            AdsrLabels::Full => ["Attack", "Hold", "Decay", "Sustain", "Release"],
            // Lower case: `Short` is TriadicSynth's own dense layout only
            // (confirmed by grep — no other `draw_adsr_knob_cluster` caller
            // passes it), where the user asked for every non-heading label
            // lower-cased; `Full` (Sampler, the generic fallback panel)
            // is untouched.
            AdsrLabels::Short => ["atk", "hold", "dec", "sus", "rel"],
        }
    }
}

/// Attack, Hold, Decay, Sustain, Release as labeled knobs, packed tight
/// (not `ui.columns`, which stretched across the whole panel). Attack,
/// Decay and Release carry a nested tension knob; Hold and Sustain are
/// flat stages with nothing to shape. `indices` point into
/// `handle.controls` in `ADSR_PARAM_NAMES` order.
pub(crate) fn draw_adsr_knob_cluster(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    indices: &[usize],
    salt: usize,
    labels: AdsrLabels,
    width_factor: f32,
) {
    const ADSR_KNOB_SPACING: f32 = 3.0;
    let tension_size = KnobSize::S;
    let words = labels.words();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
        nested_knob_control(
            ui,
            words[0],
            (salt, "atk"),
            &handle.controls[indices[0]],
            "Attack Tension",
            (salt, "atten"),
            &handle.controls[indices[1]],
            tension_size,
            true,
            width_factor,
        );
        labeled_knob_control_sized(
            ui,
            words[1],
            (salt, "hold"),
            &handle.controls[indices[2]],
            KnobSize::L,
            KnobFormat::SecondsFromMs,
            width_factor,
        );
        nested_knob_control(
            ui,
            words[2],
            (salt, "dec"),
            &handle.controls[indices[3]],
            "Decay Tension",
            (salt, "dten"),
            &handle.controls[indices[4]],
            tension_size,
            false,
            width_factor,
        );
        labeled_knob_control_sized(
            ui,
            words[3],
            (salt, "sus"),
            &handle.controls[indices[5]],
            KnobSize::L,
            percent_of_control(&handle.controls[indices[5]]),
            width_factor,
        );
        nested_knob_control(
            ui,
            words[4],
            (salt, "rel"),
            &handle.controls[indices[6]],
            "Release Tension",
            (salt, "rten"),
            &handle.controls[indices[7]],
            tension_size,
            false,
            width_factor,
        );
    });
}

/// `KnobFormat::Percent` referenced to `control`'s own max, for a param
/// stored `0.0..=1.0` or `-1.0..=1.0`.
pub(crate) fn percent_of_control(control: &effects::EffectControl) -> KnobFormat {
    KnobFormat::Percent {
        hundred_percent_at: control.max(),
    }
}

/// `salt` is anything `egui::Id::new` accepts. `width_factor` widens the
/// label+knob column past the knob's diameter for a label wider than the
/// knob; pass `1.0` for a short label. It must not default wide: doing
/// so grew TriadicSynth's headless-measured window from under it.
pub(crate) fn labeled_knob_control_sized(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    width_factor: f32,
) {
    // `vertical_centered` centers within `available_rect_before_wrap`
    // unless handed an explicit frame, and egui's placer then reports the
    // whole frame as used, which inflated an unbounded pane to the full
    // window. Reserve an explicit column first.
    let desired = egui::vec2(size.px() * width_factor, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(label);
        knob_control_ui(ui, egui::Id::new(salt), control, size, format);
    });
}

/// The small "🎵 filename" ghost label that follows the cursor during an
/// in-flight app-level drag (`crate::DragPayload`), plus switching this
/// viewport's own cursor to `Grabbing` -- one shared routine every
/// viewport that might show a drag in progress calls, rather than each
/// one growing its own copy of this drawing code. The root window
/// (`update()`) calls this with the payload's full resolved text (some
/// variants need a `self` lookup, e.g. a placed clip's own name); a
/// plugin editor's own separate OS viewport that's a valid cross-window
/// drop target (the Drum Kit's own pads, for a `DragPayload::Wav`) calls
/// it the same way with whatever it can resolve locally, which is why
/// this takes plain `pos`/`text` rather than a `DragPayload` itself —
/// the two callers don't share how they get there, only this one
/// drawing primitive. `pos: None` (the drag hasn't reached this
/// viewport this frame, or has no position) still sets the cursor, for
/// consistency with a drag genuinely being in progress, but draws
/// nothing.
pub(crate) fn draw_drag_ghost(
    ctx: &egui::Context,
    pos: Option<egui::Pos2>,
    text: impl Into<egui::WidgetText>,
) {
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(pos) = pos else {
        return;
    };
    egui::Area::new(egui::Id::new("dragging_ghost"))
        .fixed_pos(pos + egui::vec2(4.0, 4.0))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(&ctx.style()).show(ui, |ui| {
                ui.label(text);
            });
        });
}

/// An editor window's ↶/↷ toolbar buttons plus Ctrl+Z / Ctrl+Y (and
/// Ctrl+Shift+Z) over its own `EditHistory`. Returns the state to
/// restore when a step was taken; `current` is only called then, to
/// snapshot what the step leaves behind. Shared by the piano roll and
/// the automation clip editor so both undo the same way.
pub(crate) fn undo_redo_controls<T: Clone>(
    ui: &mut egui::Ui,
    history: &mut crate::edit_history::EditHistory<T>,
    current: impl FnOnce() -> T,
) -> Option<T> {
    use crate::edit_history::UndoStep;
    match undo_redo_request(ui, history.can_undo(), history.can_redo(), true)? {
        UndoStep::Undo => history.undo(current()),
        UndoStep::Redo => history.redo(current()),
    }
}

/// The ↶/↷ buttons plus, when `keys`, Ctrl+Z / Ctrl+Y (and Ctrl+Shift+Z)
/// from this window's own input; the step asked for, if it can be taken.
pub(crate) fn undo_redo_request(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
    keys: bool,
) -> Option<crate::edit_history::UndoStep> {
    use crate::edit_history::UndoStep;
    let (undo_key, redo_key) = ui.input(|i| {
        let ctrl = i.modifiers.command && keys;
        (
            ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                || (ctrl && i.key_pressed(egui::Key::Y)),
        )
    });
    let undo_clicked = ui
        .add_enabled(can_undo, egui::Button::new("↶"))
        .on_hover_text("Undo (Ctrl+Z)")
        .clicked();
    let redo_clicked = ui
        .add_enabled(can_redo, egui::Button::new("↷"))
        .on_hover_text("Redo (Ctrl+Y)")
        .clicked();
    if (undo_key || undo_clicked) && can_undo {
        Some(UndoStep::Undo)
    } else if (redo_key || redo_clicked) && can_redo {
        Some(UndoStep::Redo)
    } else {
        None
    }
}

/// A pick-one-item popup below `anchor`, in the look of an egui menu:
/// flat, full-width items with a hover highlight and no button frames,
/// exactly as a track's "Change Instrument" submenu. `popup_below_widget`
/// alone draws its items as ordinary framed grey buttons, which every
/// Add menu ("+ Add track", the effect chain's "+", an Automation
/// track's connect list) used to look like. `add_contents` draws plain
/// `ui.button`s; the popup closes on any click. `None` while closed.
pub(crate) fn picker_popup<R>(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    min_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    picker_popup_with(
        ui,
        popup_id,
        anchor,
        min_width,
        egui::PopupCloseBehavior::CloseOnClick,
        add_contents,
    )
}

/// `picker_popup` with its own close rule: `CloseOnClickOutside` for a
/// dialog the user browses inside of (the Automation targets dialog).
pub(crate) fn picker_popup_with<R>(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    min_width: f32,
    close_behavior: egui::PopupCloseBehavior,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    egui::popup_below_widget(ui, popup_id, anchor, close_behavior, |ui| {
        // egui's own (private) menu style, so the items read as menu
        // entries rather than buttons.
        let style = ui.style_mut();
        style.spacing.button_padding = egui::vec2(2.0, 0.0);
        style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
        style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
        style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
        ui.set_min_width(min_width);
        add_contents(ui)
    })
}

/// A self-contained dialog popup below `anchor`, for content that may
/// itself open another `egui`-managed popup (a `ComboBox`, in
/// practice). `egui::Memory` only ever tracks ONE open popup globally
/// (`Memory::popup: Option<Id>`, "only one can be open at a time" per
/// its own doc comment) — `picker_popup_with` above is built on that
/// single slot (via `egui::popup_below_widget`), so a `ComboBox` opening
/// its own dropdown *inside* a `picker_popup_with` dialog steals the
/// slot out from under the dialog itself, and the whole dialog vanishes
/// the instant that inner dropdown opens (reported live: TriadicSynth's
/// Save dialog's own Category dropdown "closes the entire Save
/// dialog"). This owns its open/closed state itself (`open: &mut bool`,
/// the caller's own persisted flag, e.g. a `ui.memory().data` bool) and
/// detects a click outside itself directly, rather than through `Memory
/// ::open_popup`/`is_popup_open`/`close_popup` — so nothing a nested
/// `ComboBox` does can ever close this dialog by accident. `None` only
/// while `*open` is already false; unlike `picker_popup_with` this never
/// closes itself mid-call before `add_contents` runs, so a caller can
/// rely on `add_contents` having drawn exactly when this returns `Some`.
pub(crate) fn dialog_popup_with<R>(
    ui: &egui::Ui,
    id: egui::Id,
    open: &mut bool,
    anchor: &egui::Response,
    min_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    if !*open {
        return None;
    }
    let area = egui::Area::new(id)
        .kind(egui::UiKind::Popup)
        // `Order::Tooltip`, not the more usual `Order::Foreground`: the
        // Mixer's own routing-cable painter (`mixer.rs`) also draws at
        // `Order::Foreground`, and since the Mixer pane is laid out
        // after the top bar every frame, same-order layers are
        // composited in that same submission order -- the cables ended
        // up drawn over this popup instead of under it (reported live:
        // the root/scale picker "does not land on top of a
        // connector"). `Order::Tooltip` is the level this codebase
        // already uses for "must always be on top regardless of what
        // else is Foreground" (`draw_drag_ghost`'s own drag-ghost
        // overlay).
        .order(egui::Order::Tooltip)
        .fixed_pos(anchor.rect.left_bottom())
        .default_width(min_width)
        .pivot(egui::Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .show(ui, |ui| {
                    let style = ui.style_mut();
                    style.spacing.button_padding = egui::vec2(2.0, 0.0);
                    style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
                    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                    style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    ui.set_min_width(min_width);
                    add_contents(ui)
                })
                .inner
        });

    let escape = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
    let clicked_outside = ui.ctx().input(|i| i.pointer.any_click())
        && ui
            .ctx()
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| !area.response.rect.contains(p) && !anchor.rect.contains(p));
    // A `ComboBox` (or anything else built on the same single-slot
    // popup system) opened somewhere inside `add_contents` this frame
    // steals `Memory`'s one global popup slot; skip the outside-click
    // check while that's the case, since its own dropdown commonly
    // extends past this dialog's own rect, and a click inside IT would
    // otherwise read as "outside" this dialog and close it too.
    let nested_popup_open = ui.ctx().memory(|m| m.any_popup_open());
    if !nested_popup_open && (escape || clicked_outside) {
        *open = false;
    }
    Some(area.inner)
}

// Computer-keyboard-as-MIDI root/scale picker
// (`plans/20260923.ComputerKeyboardAsMidi.md`).

const SCALE_KEYBOARD_WHITE_KEY_PC: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const SCALE_KEYBOARD_BLACK_KEY_PC: [i32; 5] = [1, 3, 6, 8, 10];
/// Column position (in white-key units) of each black key, left to
/// right -- the two gaps (after index 2 and after index 6) are the
/// real E/F and B/C piano gaps, not evenly spaced.
const SCALE_KEYBOARD_BLACK_KEY_COLS: [f32; 5] = [0.5, 1.5, 3.5, 4.5, 5.5];
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// One octave of a real piano drawn as uniformly-sized circles, on top
/// of an ordinary `egui::Button`'s own chrome (its grey-pill fill and
/// hover/press states, the same as every other top-bar button, "Audio"
/// included) rather than a hand-painted background -- only the circles
/// themselves are custom-drawn. White fill = the root, accent fill =
/// another note in the scale, outline only (transparent fill) = not in
/// the scale. The root's dot sits at wherever that pitch class actually
/// falls on the drawn keyboard (root D highlights the second white
/// key); the keyboard shape itself never rearranges. The whole button
/// is a single click target -- the 12 circles are painted, never laid
/// out as separate widgets, so nothing about them is individually
/// clickable.
fn scale_keyboard_icon(
    ui: &mut egui::Ui,
    root: u8,
    scale: crate::computer_keyboard::KeyboardScale,
) -> egui::Response {
    let width = 58.0;
    // The same height egui gives any other default single-line button
    // in this context (e.g. "Audio") -- not a fixed guess, so it always
    // matches, theme changes included.
    let height = ui.spacing().interact_size.y;
    // Fully transparent rather than a solid fill: a nice hitbox with no
    // extra visual clutter at this small a size (requested live after
    // an intermediate black-fill pass).
    let response = ui.add_sized(
        [width, height],
        egui::Button::new("").fill(egui::Color32::TRANSPARENT),
    );
    if ui.is_rect_visible(response.rect) {
        let rect = response.rect;
        let painter = ui.painter();
        let accent = ui.visuals().selection.bg_fill;
        let outline = ui.visuals().text_color();
        let key_color = |pc: i32| {
            let rel = (pc - root as i32).rem_euclid(12);
            if rel == 0 {
                egui::Color32::WHITE
            } else if scale.contains_pitch_class(rel) {
                accent
            } else {
                egui::Color32::TRANSPARENT
            }
        };
        // Both rows share one radius (a row-dependent radius read as
        // "not all circles are the same size"), a bit smaller than the
        // first pass. Each row is pushed to its own extreme instead of
        // huddling near center: the black-key row's top pixels touch
        // the button's own top edge, the white-key row's bottom pixels
        // touch its bottom edge.
        let r = (height * 0.16).min(width / 7.0 * 0.36);
        // A further 1px inward from each edge (requested live) -- the
        // black-key row now sits a shade below the button's own top
        // edge, the white-key row a shade above its bottom edge.
        let white_cy = rect.bottom() - r - 3.0;
        let black_cy = rect.top() + r + 1.0;
        for (i, &pc) in SCALE_KEYBOARD_WHITE_KEY_PC.iter().enumerate() {
            let cx = rect.left() + (i as f32 + 0.5) * rect.width() / 7.0;
            painter.circle(
                egui::pos2(cx, white_cy),
                r,
                key_color(pc),
                egui::Stroke::new(1.0_f32, outline),
            );
        }
        for (i, &pc) in SCALE_KEYBOARD_BLACK_KEY_PC.iter().enumerate() {
            let cx = rect.left() + (SCALE_KEYBOARD_BLACK_KEY_COLS[i] + 0.5) * rect.width() / 7.0;
            painter.circle(
                egui::pos2(cx, black_cy),
                r,
                key_color(pc),
                egui::Stroke::new(1.0_f32, outline),
            );
        }
    }
    response
}

/// The icon above plus its picker popup: a root-note "options list" (12
/// plain selectable buttons, immediate write) and a scale `ComboBox`
/// (`KeyboardScale::ALL`, immediate write) -- both changes are visible
/// at once through the icon's own live-redrawn colors, the same way a
/// knob's paint always reflects its control's current value. Built on
/// `dialog_popup_with` specifically because the scale `ComboBox` must
/// live safely inside this dialog without stealing `egui::Memory`'s
/// single popup slot out from under it (see that function's own doc
/// comment).
pub(crate) fn scale_keyboard_picker_button(
    ui: &mut egui::Ui,
    root: &mut u8,
    scale: &mut crate::computer_keyboard::KeyboardScale,
) -> egui::Response {
    let response = scale_keyboard_icon(ui, *root, *scale);
    let response =
        response.on_hover_text("Computer keyboard root note and scale -- click to change");
    let open_id = response.id.with("scale_keyboard_popup_open");
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    if response.clicked() {
        open = !open;
    }
    dialog_popup_with(
        ui,
        response.id.with("scale_keyboard_popup"),
        &mut open,
        &response,
        200.0,
        |ui| {
            ui.label("Root note");
            ui.horizontal_wrapped(|ui| {
                for (i, name) in NOTE_NAMES.iter().enumerate() {
                    if ui.selectable_label(*root == i as u8, *name).clicked() {
                        *root = i as u8;
                    }
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.label("Scale");
            egui::Grid::new(response.id.with("scale_keyboard_scale_grid"))
                .num_columns(2)
                .show(ui, |ui| {
                    for (i, candidate) in crate::computer_keyboard::KeyboardScale::ALL
                        .into_iter()
                        .enumerate()
                    {
                        if ui
                            .selectable_label(*scale == candidate, candidate.name())
                            .clicked()
                        {
                            *scale = candidate;
                        }
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    response
}

/// A tab-strip button: flat, only its top corners rounded, no visible
/// border, with a thin accent underline while selected -- reads as an
/// actual tab rather than a toggle-button pill (a plain `SelectableLabel`,
/// what the instrument/effect wrapper's Native/Generic strip
/// used before). Used only for that strip; not a general replacement
/// for `SelectableLabel` elsewhere.
/// An abstracted, flat take on the classic notebook-tab look (requested
/// live: "abstract version of the old-fashioned tabs in Windows 95" —
/// the previous version, a plain `SelectableLabel`-style pill, still
/// read as a button). Not literal 3D bevels — nothing else in this
/// app's flat palette has that — but the same *structural* cue: every
/// inactive tab sits a few px shorter than the active one (receding
/// behind it, the way an unselected notebook tab sits further back)
/// with a duller face, and the strip's shared baseline groove runs
/// under every inactive tab but stops under the active one, reading as
/// "this tab opens straight through into the content below; the others
/// are walled off from it." The groove is drawn per tab (skipped when
/// `selected`) rather than once for the whole strip, so adjacent calls
/// still read as one continuous line with a gap — this deliberately
/// avoids trying to match the active tab's own fill to whatever the
/// content area below actually shows, which for the Native tab is a
/// foreign embedded window that can be any color at all.
pub(crate) fn wrapper_tab_button(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let text_color = if selected {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(crate::UI_FONT_SIZE),
        text_color,
    );
    let h_pad = 8.0;
    let width = galley.size().x + h_pad * 2.0;
    let (full_rect, response) = ui.allocate_exact_size(
        egui::vec2(width, ui.available_height()),
        egui::Sense::click(),
    );
    // Recedes from the top when inactive; the bottom edge (where the
    // baseline groove and the content boundary both sit) never moves.
    let inset = if selected { 0.0 } else { 4.0 };
    let tab_rect = egui::Rect::from_min_max(
        egui::pos2(full_rect.left(), full_rect.top() + inset),
        full_rect.max,
    );
    if ui.is_rect_visible(full_rect) {
        let painter = ui.painter();
        let rounding = egui::Rounding {
            nw: 4.0,
            ne: 4.0,
            sw: 0.0,
            se: 0.0,
        };
        let fill = if selected {
            ui.visuals().extreme_bg_color
        } else if response.hovered() {
            ui.visuals().faint_bg_color
        } else {
            ui.visuals().faint_bg_color.gamma_multiply(0.6)
        };
        painter.rect_filled(tab_rect, rounding, fill);
        painter.galley(tab_rect.center() - galley.size() / 2.0, galley, text_color);
        if !selected {
            painter.hline(
                tab_rect.x_range(),
                full_rect.bottom() - 1.0,
                egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
            );
        }
    }
    response
}

/// A small on/off glyph button shared by the main window's own toggle-
/// style controls (the transport row's Record/Metronome, a track's
/// Mute/Solo): filled with `on_fill` while on, the theme's own neutral
/// inactive fill while off, with white text/glyph while on regardless
/// of hover -- a plain `egui::Button`'s own text color follows hover/
/// interaction state, not a caller-supplied fill, so an "on" button
/// read as washed-out grey against its own bright fill until actually
/// hovered (reported live: Metronome, Record, Snap). `button_size`: the
/// caller's own fixed button size, so a row of same-sized toggles
/// doesn't resize itself in and out of alignment as buttons switch on
/// and off. `font_size: None` uses the theme's own default button text
/// size; `Some(px)` for a smaller glyph (Mute/Solo's own "M"/"S").
pub(crate) fn daw_toggle_button(
    ui: &mut egui::Ui,
    button_size: egui::Vec2,
    on: bool,
    glyph: &str,
    font_size: Option<f32>,
    on_fill: egui::Color32,
) -> egui::Response {
    let text_color = if on {
        egui::Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let fill = if on {
        on_fill
    } else {
        ui.visuals().widgets.inactive.bg_fill
    };
    let mut text = egui::RichText::new(glyph).color(text_color);
    if let Some(size) = font_size {
        text = text.size(size);
    }
    ui.add_sized(button_size, egui::Button::new(text).fill(fill))
}

// Pane + pill button: the look shared by every dedicated plugin panel.

/// The top/right/bottom margin — briefly asymmetric (extra room on the
/// left, to clear and then pad past the accent strip) before being
/// reported as "a bit too much... make it symmetric with the right" and
/// made plain and symmetric; asymmetric again on request (`PANE_LEFT_
/// MARGIN`, 50% wider), so every pane's own content sits noticeably
/// clear of its left-edge accent strip without also padding the other
/// three sides to match.
pub(crate) const PANE_MARGIN: f32 = 8.0;
/// The left margin specifically — 50% wider than `PANE_MARGIN`, applied
/// via `styled_pane`'s own `margin` (see its doc comment).
pub(crate) const PANE_LEFT_MARGIN: f32 = PANE_MARGIN * 1.5;
/// The width of the accent strip visible down a pane's own left edge —
/// purely a paint detail of `styled_pane`'s plate/fill geometry now
/// (see `pane_fill_rect`); no longer part of the content margin.
pub(crate) const PANE_ACCENT_EDGE_WIDTH: f32 = 4.0;
/// The corner radius every pane (and its accent plate) shares.
const PANE_ROUNDING: f32 = 2.0;
/// epaint's own default anti-aliasing feather width
/// (`TessellationOptions::feathering_size_in_pixels`'s default, confirmed
/// against the pinned epaint 0.29.1's own source), in *physical* pixels.
/// Two independently-tessellated, independently anti-aliased filled
/// shapes don't perfectly cancel each other's edge feathering just
/// because their boundary coordinates are numerically identical — a
/// faint seam of the plate's own color leaks through a merely-flush
/// edge, for roughly this many physical pixels. The fill must overlap
/// the plate by at least this much, converted to *logical points* via
/// `pixels_per_point` (`styled_pane`'s own `PANE_FILL_OVERLAP` local),
/// not a fixed logical-point constant: at 1x scaling one physical pixel
/// is one point, but on a HiDPI display a fixed 1.0-point overlap is
/// several physical pixels wider than the seam it's covering, cutting
/// the visible accent strip down more than actually necessary.
const AA_FEATHER_PHYSICAL_PIXELS: f32 = 1.0;
/// Set once on every pane's content `Ui` (see [`styled_pane`]).
pub(crate) const KNOB_SPACING: f32 = 4.0;
/// Every pill button is this wide so a row lines up as equal segments.
pub(crate) const PILL_WIDTH: f32 = 26.0;
/// Same height as `KnobSize::M` (kept a literal, not `KnobSize::M.px()`,
/// since `px()` isn't `const fn` — `pill_height_matches_knob_size_m`
/// below guards the two staying in sync) so a pill row and a mid-sized
/// knob row placed side by side line up without extra per-caller
/// vertical-centering math.
pub(crate) const PILL_HEIGHT: f32 = 20.0;
pub(crate) const PILL_SPACING: f32 = 2.0;

#[cfg(test)]
mod pill_height_tests {
    use super::*;

    #[test]
    fn pill_height_matches_knob_size_m() {
        assert_eq!(PILL_HEIGHT, KnobSize::M.px());
    }
}

/// The shared box for a dedicated plugin panel: the pane's own flat fill
/// (from `widgets.noninteractive`, the plugin theme's pane tone) sits on
/// top of a full accent-colored "backing plate". The fill is bigger than
/// the plate on every side (`PANE_FILL_OVERLAP`) except the left, where
/// it's inset by `PANE_ACCENT_EDGE_WIDTH` (less that same overlap) so a
/// rounded accent strip — corners included — shows down that side only;
/// everywhere else the fill fully swallows the plate, seam included. Both
/// shapes share the exact same `PANE_ROUNDING` on every corner — no
/// per-corner asymmetry — so the fill's own left corners round
/// identically to the plate's (a per-corner mismatch there is what makes
/// the two shapes read as not belonging to one consistently-rounded
/// object). No separate border stroke at all — between the fill/plate
/// contrast and the accent strip there's nothing left for a plain neutral
/// outline to add. `min_height` height-matches boxes in a row (`0.0`
/// sizes to content); `fixed_width` forces a width. The accent color is
/// already sitting in `ui.visuals().selection.bg_fill` by the time any
/// pane is drawn, so this needs no extra parameter.
pub(crate) fn styled_pane<R>(
    ui: &mut egui::Ui,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    let margin = egui::Margin {
        left: PANE_LEFT_MARGIN,
        right: PANE_MARGIN,
        top: PANE_MARGIN,
        bottom: PANE_MARGIN,
    };
    // Two placeholders, reserved before `add_contents` runs, so both end up
    // behind the real widgets it draws — `plate_idx` first (bottom),
    // `fill_idx` second (middle), in that paint order.
    let plate_idx = ui.painter().add(egui::Shape::Noop);
    let fill_idx = ui.painter().add(egui::Shape::Noop);

    let outer_bounds = ui.available_rect_before_wrap();
    let mut inner_rect = outer_bounds - margin;
    if let Some(w) = fixed_width {
        inner_rect.set_width(w - margin.sum().x);
    }
    inner_rect.set_height((min_height - margin.sum().y).max(0.0));
    let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    content_ui.set_min_height(inner_rect.height());
    if let Some(w) = fixed_width {
        content_ui.set_min_width(w - margin.sum().x);
    }
    content_ui.spacing_mut().item_spacing = egui::vec2(KNOB_SPACING, KNOB_SPACING);
    let ret = add_contents(&mut content_ui);
    let mut final_rect = content_ui.min_rect() + margin;
    final_rect.max.y = final_rect.max.y.max(outer_bounds.min.y + min_height);
    if let Some(w) = fixed_width {
        final_rect.max.x = final_rect.min.x + w;
    }

    ui.painter().set(
        plate_idx,
        egui::Shape::rect_filled(final_rect, PANE_ROUNDING, ui.visuals().selection.bg_fill),
    );
    // The minimum overlap that still fully covers the AA seam (section
    // 6d), scaled for this viewport's own DPI rather than a fixed guess —
    // see `AA_FEATHER_PHYSICAL_PIXELS`'s own doc comment.
    let overlap = AA_FEATHER_PHYSICAL_PIXELS / ui.ctx().pixels_per_point();
    let fill_rect = pane_fill_rect(final_rect, overlap);
    ui.painter().set(
        fill_idx,
        egui::Shape::rect_filled(
            fill_rect,
            PANE_ROUNDING,
            ui.visuals().widgets.noninteractive.bg_fill,
        ),
    );
    ui.allocate_rect(final_rect, egui::Sense::hover());

    (final_rect, ret)
}

/// The fill rect `styled_pane` paints over its own accent "backing
/// plate" — strictly larger on the top/right/bottom by `overlap` (see
/// `AA_FEATHER_PHYSICAL_PIXELS`'s own doc comment for why equal-sized
/// isn't enough, and why `overlap` is computed per-viewport rather than
/// a fixed constant), inset on the left by `PANE_ACCENT_EDGE_WIDTH` less
/// that same overlap, so a rounded accent strip shows only down that one
/// side. Its own function so a test can assert the shape relationship
/// directly rather than only eyeballing a screenshot.
fn pane_fill_rect(plate_rect: egui::Rect, overlap: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            plate_rect.min.x + PANE_ACCENT_EDGE_WIDTH - overlap,
            plate_rect.min.y - overlap,
        ),
        plate_rect.max + egui::vec2(overlap, overlap),
    )
}

#[cfg(test)]
mod pane_fill_rect_tests {
    use super::*;

    /// Regression guard for the pane-background bug this shape fixed
    /// twice (see `2026-PluginLayout.md` section 6): the fill must be
    /// strictly larger than the plate on every edge except the left
    /// (where it's deliberately inset to expose the accent strip), never
    /// merely flush/equal — a flush edge leaks a visible seam of the
    /// plate's own color even when the fill is fully opaque.
    #[test]
    fn fill_overlaps_the_plate_on_every_edge_but_the_left() {
        let plate = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 50.0));
        let overlap = 1.0; // 1x-scaling stand-in for `AA_FEATHER_PHYSICAL_PIXELS`.
        let fill = pane_fill_rect(plate, overlap);
        assert!(fill.min.y < plate.min.y, "top must overlap, not be flush");
        assert!(
            fill.max.y > plate.max.y,
            "bottom must overlap, not be flush"
        );
        assert!(fill.max.x > plate.max.x, "right must overlap, not be flush");
        assert_eq!(
            fill.min.x,
            plate.min.x + PANE_ACCENT_EDGE_WIDTH - overlap,
            "left is deliberately inset to expose the accent strip"
        );
    }

    /// A HiDPI viewport needs a *smaller* logical-point overlap for the
    /// exact same physical-pixel seam coverage — pins the relationship
    /// (not just that it changed) so a future edit can't silently invert
    /// it (e.g. multiplying by `pixels_per_point` instead of dividing).
    #[test]
    fn a_smaller_overlap_shrinks_the_visible_seam_coverage_proportionally() {
        let plate = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
        let at_1x = pane_fill_rect(plate, AA_FEATHER_PHYSICAL_PIXELS / 1.0);
        let at_2x = pane_fill_rect(plate, AA_FEATHER_PHYSICAL_PIXELS / 2.0);
        let strip_1x = at_1x.min.x - plate.min.x;
        let strip_2x = at_2x.min.x - plate.min.x;
        assert!(
            strip_2x > strip_1x,
            "halving the physical-pixel overlap should widen the visible \
             strip (less of it eaten by the overlap), got {strip_1x} then {strip_2x}"
        );
    }

    /// A per-corner rounding mismatch between the plate and its fill (the
    /// second rejected attempt) reads as two shapes that don't belong
    /// together — `styled_pane` applies the same `PANE_ROUNDING` to both
    /// uniformly, so there's no per-corner value here to diverge; this
    /// just pins the fill rect's own geometry so a future edit can't
    /// silently reintroduce per-corner asymmetry in `styled_pane` itself
    /// without this test's shape assertions moving too.
    #[test]
    fn visible_accent_strip_is_narrower_than_the_nominal_edge_width() {
        let plate = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
        let fill = pane_fill_rect(plate, AA_FEATHER_PHYSICAL_PIXELS);
        let visible_strip = fill.min.x - plate.min.x;
        assert!(
            visible_strip < PANE_ACCENT_EDGE_WIDTH,
            "the overlap trades a bit of nominal strip width for no seam"
        );
        assert!(visible_strip > 0.0, "the strip must still be visible");
    }
}

/// The gap between a pane heading's accent rule and the pane's content.
const PANE_HEADING_GAP: f32 = 5.0;
/// How far below the heading text its accent rule sits.
const PANE_HEADING_RULE_OFFSET: f32 = 2.0;

/// A pane heading's text: uppercase, strong, letter-spaced, at the same
/// size as every other label (`crate::UI_FONT_SIZE`), so it differs from
/// body text by weight only.
fn pane_heading_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text.into().to_uppercase())
        .strong()
        .size(crate::UI_FONT_SIZE)
        .extra_letter_spacing(1.1)
}

/// The single-line width a pane heading's text takes in `ui`'s style, so
/// a fixed-width pane can be made at least that wide.
pub(crate) fn pane_heading_width(ui: &egui::Ui, text: &str) -> f32 {
    let widget_text: egui::WidgetText = pane_heading_text(text).into();
    widget_text
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
}

/// A pane heading whose accent rule isn't painted yet: its width is the
/// pane's, known only once the pane's content has been laid out. Made by
/// [`pane_heading`], finished by [`PaneHeading::finish`]; [`titled_pane`]
/// does both.
pub(crate) struct PaneHeading {
    rule: egui::layers::ShapeIdx,
    left: f32,
    y: f32,
}

/// Draws a pane heading — uppercase, letter-spaced, with a thin rule in
/// the accent every knob ring and `styled_pane`'s left edge use, so the
/// heading reads as belonging to its pane — and reserves the rule, to be
/// finished once the width it spans is known. Never read that width off
/// `available_width()`: in a content-sized pane that is the window's,
/// and the rule runs across the whole window. [`titled_pane`] heads a
/// whole pane; a section inside one finishes its heading itself.
pub(crate) fn pane_heading(ui: &mut egui::Ui, text: impl Into<String>) -> PaneHeading {
    let resp = ui.label(pane_heading_text(text));
    let rule = ui.painter().add(egui::Shape::Noop);
    ui.add_space(PANE_HEADING_GAP);
    PaneHeading {
        rule,
        left: resp.rect.left(),
        y: resp.rect.bottom() + PANE_HEADING_RULE_OFFSET,
    }
}

impl PaneHeading {
    /// Paints the rule from the heading's left edge to `right`.
    pub(crate) fn finish(self, ui: &egui::Ui, right: f32) {
        let accent = ui.visuals().selection.bg_fill;
        ui.painter().set(
            self.rule,
            egui::Shape::hline(
                self.left..=right.max(self.left),
                self.y,
                egui::Stroke::new(1.0_f32, accent),
            ),
        );
    }

    /// Paints the rule to the inner right edge of `pane`, the rect of the
    /// [`styled_pane`] this heading sits in.
    pub(crate) fn finish_in_pane(self, ui: &egui::Ui, pane: egui::Rect) {
        self.finish(ui, pane.max.x - PANE_MARGIN);
    }
}

/// A [`styled_pane`] headed by `title`, whose accent rule spans exactly
/// the pane's inner width: from the content's left edge to the right
/// margin. The content closure runs top-down under the heading (never
/// inheriting a parent row's horizontal layout, section 6 of
/// `StyleGuideAndTips.md`), and in it `ui.min_rect().width()` is the
/// pane's content width so far: a button spanning the pane takes that.
/// The standard pane for every plugin panel.
pub(crate) fn titled_pane<R>(
    ui: &mut egui::Ui,
    title: &str,
    min_height: f32,
    fixed_width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Rect, R) {
    let (rect, (heading, ret)) = styled_pane(ui, min_height, fixed_width, |ui| {
        ui.vertical(|ui| {
            // So `ui.min_rect().width()` is the content width in a fixed-
            // width pane too, for content that spans it.
            if fixed_width.is_some() {
                ui.set_min_width(ui.available_width());
            }
            let heading = pane_heading(ui, title);
            let ret = add_contents(ui);
            (heading, ret)
        })
        .inner
    });
    heading.finish_in_pane(ui, rect);
    (rect, ret)
}

/// The inner width a [`titled_pane`] needs to fit both `title` and
/// content `content_width` wide; add `pane_horizontal_margins()` for its
/// `fixed_width`.
pub(crate) fn titled_pane_inner_width(ui: &egui::Ui, title: &str, content_width: f32) -> f32 {
    pane_heading_width(ui, title).max(content_width).ceil()
}

/// A pane's left plus right content margin.
pub(crate) const fn pane_horizontal_margins() -> f32 {
    PANE_LEFT_MARGIN + PANE_MARGIN
}

/// One "label ... knob" row `width` wide: the label flush left, the knob
/// flush right, both vertically centred on the knob. Self-bounding (an
/// exact-size allocation, section 1), so it's safe in any pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn label_knob_row(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    width: f32,
) -> LabelKnobRow {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, size.px()), egui::Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let label = row.label(label).rect;
    let knob = row
        .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            knob_control_ui(ui, egui::Id::new(salt), control, size, format).rect
        })
        .inner;
    LabelKnobRow { rect, label, knob }
}

/// Where [`label_knob_row`] put its row, label and knob; read by the
/// panels' layout tests.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct LabelKnobRow {
    pub(crate) rect: egui::Rect,
    pub(crate) label: egui::Rect,
    pub(crate) knob: egui::Rect,
}

/// The row width [`label_knob_row`] needs for the widest of `labels`
/// beside a `size` knob, with a clear gap between them.
pub(crate) fn label_knob_row_width(ui: &egui::Ui, labels: &[&str], size: KnobSize) -> f32 {
    const LABEL_KNOB_GAP: f32 = 12.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let widest = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    (widest + LABEL_KNOB_GAP + size.px()).ceil()
}

/// Test support: every horizontal accent-coloured rule in `shapes` (a
/// pane heading's underline) lies inside the inner area of some pane,
/// a pane being an accent-filled rect (`styled_pane`'s plate). Returns
/// how many rules it checked.
#[cfg(test)]
pub(crate) fn assert_heading_rules_fit_their_panes(
    shapes: &[egui::epaint::ClippedShape],
    accent: egui::Color32,
) -> usize {
    let mut plates = Vec::new();
    let mut rules = Vec::new();
    fn walk(
        shape: &egui::Shape,
        accent: egui::Color32,
        plates: &mut Vec<egui::Rect>,
        rules: &mut Vec<[egui::Pos2; 2]>,
    ) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, accent, plates, rules)),
            egui::Shape::Rect(r) if r.fill == accent => plates.push(r.rect),
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == egui::epaint::ColorMode::Solid(accent)
                    && (points[0].y - points[1].y).abs() < 0.01 =>
            {
                rules.push(*points)
            }
            _ => {}
        }
    }
    for clipped in shapes {
        walk(&clipped.shape, accent, &mut plates, &mut rules);
    }
    for [a, b] in &rules {
        let (left, right) = (a.x.min(b.x), a.x.max(b.x));
        let fits = plates.iter().any(|p| {
            left >= p.min.x + PANE_LEFT_MARGIN - 0.5
                && right <= p.max.x - PANE_MARGIN + 0.5
                && a.y > p.min.y
                && a.y < p.max.y
        });
        assert!(
            fits,
            "heading rule {left}..{right} at y={} fits no pane's inner width; panes: {plates:?}",
            a.y
        );
    }
    rules.len()
}

#[cfg(test)]
mod titled_pane_tests {
    use super::*;

    fn shapes_of(
        draw: impl FnOnce(&mut egui::Ui),
    ) -> (Vec<egui::epaint::ClippedShape>, egui::Color32) {
        let ctx = egui::Context::default();
        let mut draw = Some(draw);
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                if let Some(draw) = draw.take() {
                    ui.horizontal(draw);
                }
            });
        });
        (out.shapes, ctx.style().visuals.selection.bg_fill)
    }

    /// The bug this widget fixes: in a content-sized pane, a rule as wide
    /// as `available_width()` ran on to the window's edge.
    #[test]
    fn the_rule_spans_a_content_sized_pane_not_the_window() {
        let mut rect = egui::Rect::NOTHING;
        let (shapes, accent) = shapes_of(|ui| {
            rect = titled_pane(ui, "Space", 0.0, None, |ui| {
                ui.allocate_exact_size(egui::vec2(150.0, 20.0), egui::Sense::hover());
            })
            .0;
        });
        assert_eq!(assert_heading_rules_fit_their_panes(&shapes, accent), 1);
        assert!(rect.width() < 200.0, "{rect:?}");
    }

    #[test]
    fn the_rule_fits_a_fixed_width_pane_with_a_longer_title() {
        let (shapes, accent) = shapes_of(|ui| {
            titled_pane(ui, "A rather long heading", 0.0, Some(60.0), |_| {});
            titled_pane(ui, "Short", 0.0, Some(160.0), |_| {});
        });
        assert_eq!(assert_heading_rules_fit_their_panes(&shapes, accent), 2);
    }

    /// A rule run on past its pane is what the checker exists to catch.
    #[test]
    #[should_panic(expected = "fits no pane")]
    fn a_rule_overrunning_its_pane_is_caught() {
        let (shapes, accent) = shapes_of(|ui| {
            styled_pane(ui, 0.0, None, |ui| {
                ui.vertical(|ui| {
                    let right = ui.available_rect_before_wrap().right();
                    pane_heading(ui, "Space").finish(ui, right);
                });
            });
        });
        assert_heading_rules_fit_their_panes(&shapes, accent);
    }

    #[test]
    fn a_label_knob_row_puts_the_label_left_and_the_knob_right() {
        let control = effects::EffectControl::new(
            "Size".to_string(),
            std::sync::Arc::new(crate::atomic_value::AtomicF32::new(1.0)),
            0.0,
            2.0,
            1.0,
        );
        let ctx = egui::Context::default();
        let mut rows = Vec::new();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                let width = label_knob_row_width(ui, &["Size", "Modulation"], KnobSize::M);
                for label in ["Size", "Modulation"] {
                    rows.push(label_knob_row(
                        ui,
                        label,
                        label,
                        &control,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "",
                        },
                        width,
                    ));
                }
            });
        });
        for row in &rows {
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{row:?}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{row:?}");
            assert!(row.label.right() < row.knob.left(), "{row:?}");
            assert!(row.rect.width() < 200.0, "self-bounded: {row:?}");
        }
        assert_eq!(rows[0].knob.left(), rows[1].knob.left(), "knobs line up");
    }
}

/// Pushes `add_contents` to the floor of the remaining vertical space
/// with a plain `add_space` gap. Not `Layout::bottom_up`: a bottom-up
/// region over-reports its height by ~10px in this egui version (probed
/// headlessly), which made panes grow past the card they should match.
pub(crate) fn push_to_floor(
    ui: &mut egui::Ui,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let gap = (ui.available_height() - content_height - 1.0).max(0.0);
    ui.add_space(gap);
    add_contents(ui);
}

/// A small hand-painted pill button that always shows its border,
/// selected or not, so a row reads as buttons.
pub(crate) fn pill_button(ui: &mut egui::Ui, text: &str, selected: bool) -> egui::Response {
    pill_button_sized(ui, text, selected, PILL_WIDTH)
}

/// [`pill_button`] with an explicit width, for a label too long for
/// `PILL_WIDTH`.
pub(crate) fn pill_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, PILL_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    // Plugin-panel-only (no `mixer.rs`/`tracks.rs` caller), so the accent
    // is always sitting in `selection.bg_fill` here — full-strength for
    // both the unselected border and the selected fill, not dimmed: a
    // dimmed unselected border was tried and read as muddy once seen.
    let stroke_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.selection.bg_fill
    };
    let text_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(crate::UI_FONT_SIZE),
        text_color,
    );
    response
}

/// A row of [`pill_button`]s at `PILL_WIDTH` each with `PILL_SPACING`
/// between them, driving a stepped param whose value is the row index.
pub(crate) fn pill_row(ui: &mut egui::Ui, control: &effects::EffectControl, labels: &[&str]) {
    let pills: Vec<(usize, &str)> = labels.iter().copied().enumerate().collect();
    pill_row_ordered(ui, control, &pills);
}

/// [`pill_row`] with the pills in a chosen left-to-right order, each a
/// `(param value, label)` pair -- for a param whose value order isn't
/// the order a user reads it in.
pub(crate) fn pill_row_ordered(
    ui: &mut egui::Ui,
    control: &effects::EffectControl,
    pills: &[(usize, &str)],
) {
    let current = control.value.get().round() as i32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        for &(value, label) in pills {
            if pill_button(ui, label, current == value as i32).clicked() {
                parameters::apply_user_edit(control, value as f32);
            }
        }
    });
}

/// The width that fits the widest of `labels` in a pill (measured at the
/// pill's own font), never narrower than `PILL_WIDTH`.
pub(crate) fn pill_width_for(ui: &egui::Ui, labels: &[&str]) -> f32 {
    const PILL_TEXT_PADDING: f32 = 8.0;
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    labels
        .iter()
        .map(|label| {
            let galley =
                ui.painter()
                    .layout_no_wrap(label.to_string(), font.clone(), egui::Color32::WHITE);
            galley.size().x + 2.0 * PILL_TEXT_PADDING
        })
        .fold(PILL_WIDTH, f32::max)
}

/// A checkbox whose trailing label text stays the plain neutral text
/// color, not the plugin's own accent. `egui::Checkbox`'s own label
/// reads `Visuals::text_color()`, which resolves per-response-state to
/// `widgets.{inactive,hovered,active}.fg_stroke.color` -- the exact
/// fields the accent takeover repurposes for knob rings and pill
/// borders, so an ordinary `ui.checkbox` picked up the accent on its
/// text as an unwanted side effect. Reported live, not specific to one
/// panel -- every checkbox in every plugin panel goes through this now.
pub(crate) fn checkbox_ui(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    let neutral = ui.visuals().widgets.noninteractive.fg_stroke.color;
    ui.checkbox(checked, egui::RichText::new(label).color(neutral))
}

/// A knob with its label to the left and the knob flush right, for
/// inline "label: value" rows.
pub(crate) fn right_aligned_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    ui.horizontal(|ui| {
        // An empty label reserves no space, so the knob doesn't shift.
        if !label.is_empty() {
            ui.label(label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let resp = knob_control_ui(ui, egui::Id::new(salt), control, size, format);
            if label.is_empty() {
                resp.on_hover_text("Amount");
            }
        });
    });
}

/// What the Warmth knob's hover text says it does.
pub(crate) const WARMTH_HELP: &str =
    "Warmth: soft tape/tube saturation and a gentle treble roll-off, level-matched so \
     turning it up colours the sound without making it louder.";

/// The one Warmth knob for a plugin built on `crates/warmth`: a
/// `right_aligned_knob` row labelled "warmth", shown as 0-100 % of the
/// control's own range (whatever range the plugin stores it in), with
/// `WARMTH_HELP` on hover. Every instrument that adds the stage calls this,
/// so they all read and behave the same.
pub(crate) fn warmth_knob(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
) {
    ui.horizontal(|ui| {
        ui.label("warmth").on_hover_text(WARMTH_HELP);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let format = percent_of_control(control);
            knob_control_ui(ui, egui::Id::new(salt), control, size, format)
                .on_hover_text(WARMTH_HELP);
        });
    });
}

/// `right_aligned_knob`, but for a bipolar (pan-like) control —
/// `pan_knob_control_ui`'s centered-arc geometry instead of the ordinary
/// sweep. Same layout, same empty-label-means-no-space convention.
pub(crate) fn pan_right_aligned_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let resp = pan_knob_control_ui(ui, egui::Id::new(salt), control, size, format);
            if label.is_empty() {
                resp.on_hover_text("Amount");
            }
        });
    });
}

/// A labeled time-stage knob with a tension knob nested on top (see
/// `nested_knob_ui`). `reverse_inner` mirrors the tension value around
/// its range's middle, used for Attack whose scale ran the wrong way.
#[allow(clippy::too_many_arguments)]
fn nested_knob_control(
    ui: &mut egui::Ui,
    outer_label: &str,
    outer_salt: (usize, &str),
    outer_control: &effects::EffectControl,
    inner_label: &str,
    inner_salt: (usize, &str),
    inner_control: &effects::EffectControl,
    inner_size: KnobSize,
    reverse_inner: bool,
    width_factor: f32,
) {
    // Same width-bounding as `labeled_knob_control_sized` (see its own
    // doc comment) — the outer knob here is always `KnobSize::L`.
    let desired = egui::vec2(KnobSize::L.px() * width_factor, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(outer_label);
        let mirror = |v: f32| {
            if reverse_inner {
                inner_control.min() + inner_control.max() - v
            } else {
                v
            }
        };
        declare_knob_taper(outer_control, KnobFormat::SecondsFromMs);
        declare_knob_taper(inner_control, percent_of_control(inner_control));
        let outer_before = outer_control.value.get();
        let inner_before = inner_control.value.get();
        let mut outer_v = outer_before;
        let inner_start = mirror(inner_before);
        let mut inner_v = inner_start;
        let (outer_resp, inner_resp) = nested_knob_ui(
            ui,
            egui::Id::new(outer_salt),
            &mut outer_v,
            outer_control.min(),
            outer_control.max(),
            KnobSize::L,
            outer_control.default(),
            KnobFormat::SecondsFromMs,
            egui::Id::new(inner_salt),
            &mut inner_v,
            inner_control.min(),
            inner_control.max(),
            inner_size,
            inner_control.default(),
            percent_of_control(inner_control),
            ui.visuals().selection.bg_fill,
        );
        // Before `on_hover_text` consumes each response.
        commit_control_edit(outer_control, &outer_resp, outer_before, outer_v);
        // Untouched, the inner value isn't mirrored back: the round trip
        // isn't exact in floating point.
        let inner_after = if inner_v == inner_start {
            inner_before
        } else {
            mirror(inner_v)
        };
        commit_control_edit(inner_control, &inner_resp, inner_before, inner_after);
        outer_resp.on_hover_text(outer_label);
        inner_resp.on_hover_text(inner_label);
    });
}

// Waveform view: a peaks-based plot with draggable markers, shared by
// the Sampler and the Recorder.

/// Downsamples `frame_count` frames read through `read(channel, frame)`
/// (extra channels averaged in) into `bucket_count` `(min, max)` pairs,
/// one per pixel column. Reading through a closure lets a caller bucket
/// a zoomed sub-range or an edit-applied view without a second buffer.
/// Zero buckets or frames return an empty `Vec`.
pub(crate) fn compute_waveform_peaks_with(
    frame_count: usize,
    channels: u16,
    bucket_count: usize,
    read: impl Fn(usize, i64) -> f32,
) -> Vec<(f32, f32)> {
    let channels = channels.max(1) as usize;
    if bucket_count == 0 || frame_count == 0 {
        return Vec::new();
    }
    (0..bucket_count)
        .map(|b| {
            let start = b * frame_count / bucket_count;
            let end = ((b + 1) * frame_count / bucket_count)
                .max(start + 1)
                .min(frame_count);
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            for frame in start..end {
                let mut v = 0.0f32;
                for ch in 0..channels {
                    v += read(ch, frame as i64);
                }
                v /= channels as f32;
                lo = lo.min(v);
                hi = hi.max(v);
            }
            (lo, hi)
        })
        .collect()
}

/// Allocates a waveform plot's rect and draws only its background and
/// border; the caller layers [`waveform_peaks_ui`], markers and overlays
/// on top.
pub(crate) fn waveform_frame_ui(ui: &mut egui::Ui, height: f32) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
    response
}

/// Draws `peaks` as a filled min/max bar per bucket into `rect`; the
/// layerable half, so traces can stack.
pub(crate) fn waveform_peaks_ui(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    color: egui::Color32,
) {
    if peaks.is_empty() {
        return;
    }
    let mid_y = rect.center().y;
    let half_h = rect.height() * 0.5 - 1.0;
    // Each bar's edges come from its own fraction of the width; clamping
    // sub-pixel bars up to 1px let the last bar drift past `rect.right()`.
    for (i, &(lo, hi)) in peaks.iter().enumerate() {
        let x0 = rect.left() + i as f32 * rect.width() / peaks.len() as f32;
        let x1 = rect.left() + (i + 1) as f32 * rect.width() / peaks.len() as f32;
        let y_top = mid_y - hi.clamp(-1.0, 1.0) * half_h;
        let y_bot = mid_y - lo.clamp(-1.0, 1.0) * half_h;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, y_top.min(y_bot).min(mid_y)),
                egui::pos2(x1, y_top.max(y_bot).max(mid_y)),
            ),
            0.0,
            color,
        );
    }
}

/// A read-only vertical playhead line at `0.0..=1.0` across `plot_rect`.
pub(crate) fn waveform_playhead_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    position: f32,
    color: egui::Color32,
) {
    let x = plot_rect.left() + position.clamp(0.0, 1.0) * plot_rect.width();
    ui.painter().line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(2.0f32, color),
    );
}

/// One draggable vertical marker at normalized `*pos`, with a handle and
/// `label`. Updates `*pos` and returns whether it changed this frame.
pub(crate) fn waveform_marker_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    plot_rect: egui::Rect,
    pos: &mut f32,
    color: egui::Color32,
    label: &str,
) -> bool {
    const HANDLE_SIZE: f32 = 8.0;
    let x = plot_rect.left() + pos.clamp(0.0, 1.0) * plot_rect.width();
    let handle_center = egui::pos2(x, plot_rect.top() + HANDLE_SIZE * 0.5);
    let grab_rect = egui::Rect::from_center_size(
        handle_center,
        egui::vec2(HANDLE_SIZE * 2.0, plot_rect.height()),
    );
    let response = ui
        .interact(grab_rect, id, egui::Sense::drag())
        .on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);

    let mut changed = false;
    if response.dragged() {
        let new_x = (x + response.drag_delta().x).clamp(plot_rect.left(), plot_rect.right());
        let new_pos = ((new_x - plot_rect.left()) / plot_rect.width().max(1.0)).clamp(0.0, 1.0);
        if (new_pos - *pos).abs() > f32::EPSILON {
            *pos = new_pos;
            changed = true;
        }
    }

    let painter = ui.painter();
    let stroke_color = if response.hovered() || response.dragged() {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    painter.line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(1.5f32, stroke_color),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(x - HANDLE_SIZE * 0.5, plot_rect.top()),
            egui::pos2(x + HANDLE_SIZE * 0.5, plot_rect.top()),
            egui::pos2(x, plot_rect.top() + HANDLE_SIZE),
        ],
        stroke_color,
        egui::Stroke::NONE,
    ));
    changed
}

/// A shaded band between normalized `from`/`to` (either order).
pub(crate) fn waveform_region_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    from: f32,
    to: f32,
    color: egui::Color32,
) {
    let (lo, hi) = (from.min(to).clamp(0.0, 1.0), from.max(to).clamp(0.0, 1.0));
    let rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.left() + lo * plot_rect.width(), plot_rect.top()),
        egui::pos2(
            plot_rect.left() + hi * plot_rect.width(),
            plot_rect.bottom(),
        ),
    );
    ui.painter().rect_filled(rect, 0.0, color);
}

/// A dark-to-red "hot" colormap over `t` in `0.0..=1.0`, shared by the
/// EQ heatmap and the Recorder spectrogram.
pub(crate) fn heat_color(t: f32) -> egui::Color32 {
    const STOPS: [(f32, egui::Color32); 5] = [
        (0.0, egui::Color32::from_rgb(12, 14, 26)),
        (0.25, egui::Color32::from_rgb(35, 42, 130)),
        (0.5, egui::Color32::from_rgb(20, 165, 175)),
        (0.75, egui::Color32::from_rgb(235, 205, 45)),
        (1.0, egui::Color32::from_rgb(235, 55, 40)),
    ];
    let t = t.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let local = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * local).round() as u8;
            return egui::Color32::from_rgb(
                lerp(c0.r(), c1.r()),
                lerp(c0.g(), c1.g()),
                lerp(c0.b(), c1.b()),
            );
        }
    }
    STOPS[STOPS.len() - 1].1
}

/// Converts a `0.0..=1.0` position across the whole file into a
/// fraction of the visible zoom window; `total_secs <= 0.0` returns
/// `whole_frac` unchanged.
pub(crate) fn whole_frac_to_visible_frac(
    whole_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return whole_frac;
    }
    let time_secs = whole_frac * total_secs;
    (time_secs - scroll_secs) / visible_secs.max(0.0001)
}

/// The inverse of [`whole_frac_to_visible_frac`].
pub(crate) fn visible_frac_to_whole_frac(
    visible_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return visible_frac;
    }
    let time_secs = scroll_secs + visible_frac * visible_secs;
    (time_secs / total_secs).clamp(0.0, 1.0)
}

/// Bar lines (numbered) and beat lines (only once far enough apart to
/// read) across a plot's visible window, computed fresh every call so a
/// tempo change moves the grid next frame.
pub(crate) fn draw_tempo_grid(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    tempo_bpm: f32,
    beats_per_bar: u32,
    scroll_secs: f32,
    visible_secs: f32,
) {
    if tempo_bpm <= 0.0 || visible_secs <= 0.0 {
        return;
    }
    let beats_per_bar = beats_per_bar.max(1);
    let secs_per_beat = 60.0 / tempo_bpm;
    let secs_per_bar = secs_per_beat * beats_per_bar as f32;
    let visuals = ui.visuals();
    let painter = ui.painter().with_clip_rect(plot_rect);

    let px_per_beat = plot_rect.width() * secs_per_beat / visible_secs;
    if px_per_beat >= 6.0 {
        let first_beat = (scroll_secs / secs_per_beat).floor() as i64;
        let last_beat = ((scroll_secs + visible_secs) / secs_per_beat).ceil() as i64;
        for beat in first_beat.max(0)..=last_beat.max(0) {
            if beat % beats_per_bar as i64 == 0 {
                continue; // bar lines below are drawn more prominently
            }
            let x = super::timeline::span_to_x(
                plot_rect,
                beat as f32 * secs_per_beat,
                scroll_secs,
                visible_secs,
            );
            painter.line_segment(
                [
                    egui::pos2(x, plot_rect.top()),
                    egui::pos2(x, plot_rect.bottom()),
                ],
                egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35)),
            );
        }
    }

    let first_bar = (scroll_secs / secs_per_bar).floor() as i64;
    let last_bar = ((scroll_secs + visible_secs) / secs_per_bar).ceil() as i64;
    for bar in first_bar.max(0)..=last_bar.max(0) {
        let x = super::timeline::span_to_x(
            plot_rect,
            bar as f32 * secs_per_bar,
            scroll_secs,
            visible_secs,
        );
        painter.line_segment(
            [
                egui::pos2(x, plot_rect.top()),
                egui::pos2(x, plot_rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.6)),
        );
        painter.text(
            egui::pos2(x + 2.0, plot_rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            format!("{}", bar + 1),
            egui::FontId::proportional(9.0),
            visuals.weak_text_color(),
        );
    }
}

/// One axis of a "drag a point on a mapped canvas" gesture: re-derives
/// the domain value at the new screen position (clamped to the canvas)
/// rather than scaling the delta, so it's correct for a nonlinear axis.
pub(crate) fn drag_axis_value(
    current_screen: f32,
    delta: f32,
    screen_range: std::ops::RangeInclusive<f32>,
    to_domain: impl Fn(f32) -> f32,
) -> f32 {
    to_domain((current_screen + delta).clamp(*screen_range.start(), *screen_range.end()))
}

/// Resolves what a press on a canvas of points grabbed and remembers it
/// for the whole press (re-hit-testing every frame drifts once the
/// dragged point stops being nearest). `candidates` yields ids and
/// screen positions; the closest within `hit_test_radius` of the press
/// origin wins. `None` once nothing is pressed or nothing was in range.
pub(crate) fn drag_point_2d<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut egui::Ui,
    id: egui::Id,
    canvas_rect: egui::Rect,
    hit_test_radius: f32,
    candidates: impl Iterator<Item = (T, egui::Pos2)>,
) -> Option<T> {
    let grabbed_key = id.with("drag_point_2d_grabbed");
    let Some(press_pos) = ui
        .input(|i| i.pointer.press_origin())
        .filter(|p| canvas_rect.contains(*p))
    else {
        ui.memory_mut(|m| m.data.remove::<T>(grabbed_key));
        return None;
    };
    if let Some(grabbed) = ui.memory(|m| m.data.get_temp::<T>(grabbed_key)) {
        return Some(grabbed);
    }
    let hit = candidates
        .map(|(item, pos)| (item, pos.distance(press_pos)))
        .filter(|&(_, d)| d <= hit_test_radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(item, _)| item);
    if let Some(item) = hit {
        ui.memory_mut(|m| m.data.insert_temp(grabbed_key, item));
    }
    hit
}

// Dynamics transfer-curve graph + gain-reduction meter, shared by the
// Gate/Compressor/Limiter panels; generic over `dynamics_core::GainComputer`.

/// Which of [`transfer_curve_graph`]'s handles a press grabbed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferCurveHandle {
    Threshold,
    Ratio,
}

/// Vertical drag pixels per unit of `ratio`: a fixed sensitivity, since
/// the curve isn't linear in ratio at a fixed screen position.
const RATIO_DRAG_PIXELS_PER_UNIT: f32 = 6.0;

/// A static input-vs-output dB transfer curve for `computer` with a
/// draggable threshold marker and ratio marker, a square plot over
/// `db_range`. Mutates `computer` (caller-owned scratch rebuilt from the
/// live params every frame) and returns whether anything changed.
pub(crate) fn transfer_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    computer: &mut GainComputer,
    db_range: std::ops::RangeInclusive<f32>,
    threshold_range: std::ops::RangeInclusive<f32>,
    ratio_range: std::ops::RangeInclusive<f32>,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    // Owned colors up front: `drag_point_2d` needs `&mut ui`.
    let bg_color = ui.visuals().extreme_bg_color;
    let weak_text_color = ui.visuals().weak_text_color();
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter().rect_filled(rect, 2.0, bg_color);

    let db_min = *db_range.start();
    let db_max = *db_range.end();
    let span = (db_max - db_min).max(1.0);
    let to_x = |db: f32| rect.left() + (db - db_min) / span * rect.width();
    let to_y = |db: f32| rect.bottom() - (db - db_min) / span * rect.height();
    let x_to_db = |x: f32| db_min + (x - rect.left()) / rect.width().max(1.0) * span;

    // Gridlines every 20dB; a dB axis never needs to adapt to tempo.
    const GRID_STEP_DB: f32 = 20.0;
    let grid_color = weak_text_color.gamma_multiply(0.25);
    let mut grid_db = (db_min / GRID_STEP_DB).ceil() * GRID_STEP_DB;
    while grid_db <= db_max {
        let x = to_x(grid_db);
        let y = to_y(grid_db);
        ui.painter().line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        grid_db += GRID_STEP_DB;
    }

    // The unity diagonal — the baseline reference every researched
    // dynamics-plugin transfer graph draws the real curve against.
    ui.painter().line_segment(
        [
            egui::pos2(to_x(db_min), to_y(db_min)),
            egui::pos2(to_x(db_max), to_y(db_max)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );

    // One segment per pixel column, recomputed every frame.
    let accent = theme::palette().active_note;
    let output_db = |input_db: f32| (input_db + computer.gain_db(input_db)).clamp(db_min, db_max);
    let steps = (rect.width().round() as usize).max(2);
    let curve_points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let x_db = db_min + span * i as f32 / steps as f32;
            egui::pos2(to_x(x_db), to_y(output_db(x_db)))
        })
        .collect();
    ui.painter().add(egui::Shape::line(
        curve_points,
        egui::Stroke::new(2.0_f32, accent),
    ));

    // The threshold handle sits on the curve at the threshold; the ratio
    // handle at the far edge in the direction the curve bends.
    let threshold_pos = egui::pos2(
        to_x(computer.threshold_db),
        to_y(output_db(computer.threshold_db)),
    );
    let ratio_x_db = if computer.mode == GainMode::Compress {
        db_max
    } else {
        db_min
    };
    let ratio_pos = egui::pos2(to_x(ratio_x_db), to_y(output_db(ratio_x_db)));

    let grabbed = drag_point_2d(
        ui,
        id.with("handle"),
        rect,
        14.0,
        [
            (TransferCurveHandle::Threshold, threshold_pos),
            (TransferCurveHandle::Ratio, ratio_pos),
        ]
        .into_iter(),
    );

    let mut changed = false;
    if response.dragged() {
        let delta = response.drag_delta();
        match grabbed {
            Some(TransferCurveHandle::Threshold) => {
                let new_threshold = drag_axis_value(
                    threshold_pos.x,
                    delta.x,
                    rect.left()..=rect.right(),
                    x_to_db,
                )
                .clamp(*threshold_range.start(), *threshold_range.end());
                if (new_threshold - computer.threshold_db).abs() > f32::EPSILON {
                    computer.threshold_db = new_threshold;
                    changed = true;
                }
            }
            Some(TransferCurveHandle::Ratio) => {
                // Dragging away from the diagonal increases ratio.
                let away_from_diagonal = if computer.mode == GainMode::Compress {
                    delta.y
                } else {
                    -delta.y
                };
                let new_ratio = (computer.ratio + away_from_diagonal / RATIO_DRAG_PIXELS_PER_UNIT)
                    .clamp(*ratio_range.start(), *ratio_range.end());
                if (new_ratio - computer.ratio).abs() > f32::EPSILON {
                    computer.ratio = new_ratio;
                    changed = true;
                }
            }
            None => {}
        }
    }

    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
    for (pos, weight) in [(threshold_pos, 1.0), (ratio_pos, 0.7)] {
        ui.painter()
            .circle_filled(pos, 4.0, accent.gamma_multiply(weight));
        ui.painter()
            .circle_stroke(pos, 4.0, egui::Stroke::new(1.0_f32, strong_text_color));
    }

    changed
}

/// Ballistics for [`gain_reduction_meter`]: a short hold, a quick decay.
const GAIN_REDUCTION_METER_HOLD_SECONDS: f32 = 0.15;
const GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND: f32 = 40.0;

/// A small bar showing the current gain reduction in dB, shared by the
/// Gate/Compressor/Limiter panels. `PeakHold` state lives in egui memory
/// keyed by `id`. `gain_reduction_db` is the plugin's real per-block
/// value, never a display-side estimate. `max_db` reads as full.
pub(crate) fn gain_reduction_meter(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    gain_reduction_db: f32,
    max_db: f32,
    dt_seconds: f32,
) {
    // `PeakHold` is "louder is bigger", so hold the positive magnitude.
    let held_reduction_db = ui
        .memory_mut(|m| {
            let hold = m.data.get_temp_mut_or_insert_with(id, || {
                metering::PeakHold::new(
                    GAIN_REDUCTION_METER_HOLD_SECONDS,
                    GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND,
                )
            });
            hold.update(-gain_reduction_db, dt_seconds)
        })
        .max(0.0);
    let fraction = metering::vu_fraction(held_reduction_db, 0.0, max_db.max(1.0));

    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
    if fraction > 0.0 {
        // Fills from the top down: how far it's pulled down from nothing.
        let filled = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.max.x, rect.min.y + rect.height() * fraction),
        );
        ui.painter()
            .rect_filled(filled, 2.0, theme::palette().mute_active);
    }
    ui.painter().text(
        rect.center_top() + egui::vec2(0.0, 2.0),
        egui::Align2::CENTER_TOP,
        format!("-{held_reduction_db:.1} dB"),
        egui::FontId::proportional(9.0),
        visuals.strong_text_color(),
    );
}

/// Samples shown by [`dynamics_waveform_overlay_ui`], about 170ms at
/// 48kHz: a "what's happening right now" strip.
const DYNAMICS_WAVEFORM_WINDOW_SAMPLES: usize = 8192;

/// The dim-original + accent-processed waveform overlay for a dynamics
/// panel, from `tap`'s most recent pre/post audio.
pub(crate) fn dynamics_waveform_overlay_ui(
    ui: &mut egui::Ui,
    height: f32,
    tap: &effects::SpectrumTap,
) {
    let mut pre = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    let mut post = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    tap.copy_latest(&mut pre, &mut post);

    let response = waveform_frame_ui(ui, height);
    let rect = response.rect;
    let bucket_count = (rect.width().round() as usize).max(1);
    let pre_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| pre[frame as usize],
    );
    let post_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| post[frame as usize],
    );
    waveform_peaks_ui(
        ui,
        rect,
        &pre_peaks,
        name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
    );
    waveform_peaks_ui(
        ui,
        rect,
        &post_peaks,
        // Plain grey, not the plugin's own accent -- same fix as
        // Sampler's/Recorder's own waveform. Shared by every caller of
        // this function (Gate/Compressor/Limiter/Wummsgeber/Saturation),
        // so fixing it here fixes all five at once.
        ui.visuals().widgets.noninteractive.fg_stroke.color,
    );
}

// AHDSR envelope curve overlay, generic over `resampling::AdsrParams`.

/// One point of an envelope's shape: normalized `x`, `0.0..=1.0` level.
pub(crate) struct EnvelopePoint {
    pub x: f32,
    pub level: f32,
}

/// `params` as points across `total_secs`, releasing at
/// `release_at_secs`, with about `sample_count` points spread over the
/// stages by duration. Every stage boundary is an exact point and a
/// stage contributes both its start and end level even when it lasts no
/// time, so a zero Attack/Decay/Release draws as a full vertical edge
/// rather than a partial slope. Levels come from
/// `resampling::envelope_curve`, the shaping `AdsrEnvelope` plays with
/// (`matches_the_real_envelope` checks they agree). Returns empty for
/// `total_secs <= 0.0` or fewer than 2 points.
pub(crate) fn envelope_curve_points(
    params: resampling::AdsrParams,
    total_secs: f32,
    release_at_secs: f32,
    sample_count: usize,
) -> Vec<EnvelopePoint> {
    use resampling::envelope_curve;
    if total_secs <= 0.0 || sample_count < 2 {
        return Vec::new();
    }
    let attack = params.attack_secs.max(0.0);
    let hold = params.hold_secs.max(0.0);
    let decay = params.decay_secs.max(0.0);
    let release = params.release_secs.max(0.0);
    let sustain = params.sustain_level.clamp(0.0, 1.0);
    let release_at = release_at_secs.clamp(0.0, total_secs);

    // One stage: where it starts, how long it lasts, and its level across
    // `u` in `0..=1`.
    type Shape<'a> = &'a dyn Fn(f32) -> f32;
    let attack_shape = |u: f32| envelope_curve(u, params.attack_tension);
    let hold_shape = |_: f32| 1.0;
    let decay_shape = |u: f32| 1.0 - envelope_curve(u, params.decay_tension) * (1.0 - sustain);
    let sustain_shape = |_: f32| sustain;
    let held: [(f32, f32, Shape); 4] = [
        (0.0, attack, &attack_shape),
        (attack, hold, &hold_shape),
        (attack + hold, decay, &decay_shape),
        (attack + hold + decay, f32::INFINITY, &sustain_shape),
    ];
    // The held part's level at `t`, as if the key stayed down.
    let held_at = |t: f32| {
        held.iter()
            .find(|(start, len, _)| t < start + len)
            .map(|(start, len, shape)| {
                let u = if *len > 0.0 { (t - start) / len } else { 1.0 };
                shape(u)
            })
            .unwrap_or(sustain)
    };
    // Release starts where the held part actually was (a note-off
    // mid-Attack releases from there) and, like `envelope::Envelope`,
    // never rises above the held curve.
    let release_from = held_at(release_at);
    let release_shape = |u: f32| {
        let released = release_from * (1.0 - envelope_curve(u, params.release_tension));
        released.min(held_at(release_at + u * release))
    };
    let silence = |_: f32| 0.0;
    let after: [(f32, f32, Shape); 2] = [
        (release_at, release, &release_shape),
        (release_at + release, f32::INFINITY, &silence),
    ];

    let mut points = Vec::with_capacity(sample_count + 16);
    let stages = held
        .iter()
        .map(|&(start, len, shape)| (start, len, shape, release_at))
        .chain(
            after
                .iter()
                .map(|&(start, len, shape)| (start, len, shape, total_secs)),
        );
    for (start, len, shape, cut) in stages {
        if start > cut {
            continue;
        }
        let end = (start + len).min(cut);
        let steps = ((sample_count as f32 * (end - start) / total_secs).ceil() as usize).max(1);
        for i in 0..=steps {
            let t = start + (end - start) * i as f32 / steps as f32;
            let u = if len > 0.0 && len.is_finite() {
                (t - start) / len
            } else if i == 0 {
                0.0
            } else {
                1.0
            };
            points.push(EnvelopePoint {
                x: t / total_secs,
                level: shape(u),
            });
        }
    }
    points
}

/// Draws an envelope curve as a line over a plot rect; `x` may fall
/// outside `0.0..=1.0` (the envelope can be shorter or longer than the
/// window), clipped clean at the box's edge.
pub(crate) fn envelope_curve_overlay_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    points: &[EnvelopePoint],
    color: egui::Color32,
) {
    if points.len() < 2 {
        return;
    }
    let pts: Vec<egui::Pos2> = points
        .iter()
        .map(|p| {
            egui::pos2(
                plot_rect.left() + p.x * plot_rect.width(),
                plot_rect.bottom() - p.level.clamp(0.0, 1.0) * plot_rect.height(),
            )
        })
        .collect();
    // Clipped a stroke's width outside the box, so an edge lying on the
    // box's border (a zero Attack at the sample start, full level at the
    // top) draws whole rather than half-cut.
    let stroke = egui::Stroke::new(1.5f32, color);
    ui.painter()
        .with_clip_rect(plot_rect.expand(stroke.width))
        .add(egui::Shape::line(pts, stroke));
}

/// A slider over a MIDI note number, handle only, with the note name
/// ("C4", "D#4") as a plain label beside it.
pub(crate) fn note_name_slider_ui(
    ui: &mut egui::Ui,
    value: &mut f32,
    min: f32,
    max: f32,
) -> egui::Response {
    let response = ui.add(egui::Slider::new(value, min..=max).show_value(false));
    ui.label(crate::midi_clip::note_name(
        value.round().clamp(0.0, 127.0) as u8
    ));
    response
}

#[cfg(test)]
mod envelope_curve_points_tests {
    use super::*;
    use resampling::AdsrParams;

    #[test]
    fn empty_for_non_positive_duration_or_too_few_samples() {
        let params = AdsrParams::default();
        assert!(envelope_curve_points(params, 0.0, 0.0, 10).is_empty());
        assert!(envelope_curve_points(params, 1.0, 0.0, 1).is_empty());
    }

    #[test]
    fn reaches_full_level_after_attack_and_holds_until_release() {
        let params = AdsrParams {
            attack_secs: 0.1,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.2,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.8, 100);
        // Well after attack, well before release: should be at (or very
        // near) full level.
        let mid = points
            .iter()
            .min_by(|a, b| (a.x - 0.5).abs().total_cmp(&(b.x - 0.5).abs()))
            .unwrap();
        assert!(
            mid.level > 0.95,
            "expected near-full level mid-sustain, got {}",
            mid.level
        );
    }

    #[test]
    fn drops_toward_zero_after_release_point() {
        let params = AdsrParams {
            attack_secs: 0.01,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.05,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.5, 200);
        let last = points.last().unwrap();
        assert!(
            last.level < 0.1,
            "expected the envelope to have released to near-silence by the end, got {}",
            last.level
        );
    }

    #[test]
    fn starts_near_zero_with_a_slow_attack() {
        let params = AdsrParams {
            attack_secs: 0.5,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.1,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.9, 100);
        assert!(
            points[0].level < 0.1,
            "expected a slow attack to start near silence, got {}",
            points[0].level
        );
    }

    /// The levels drawn at exactly `x`, in drawing order.
    fn levels_at(points: &[EnvelopePoint], x: f32) -> Vec<f32> {
        points
            .iter()
            .filter(|p| (p.x - x).abs() < 1e-6)
            .map(|p| p.level)
            .collect()
    }

    fn assert_vertical_edge(points: &[EnvelopePoint], x: f32, from: f32, to: f32) {
        let levels = levels_at(points, x);
        let has = |want: f32| levels.iter().any(|l| (l - want).abs() < 1e-6);
        assert!(
            has(from) && has(to),
            "expected a vertical edge at x={x} from {from} to {to}, got levels {levels:?}"
        );
    }

    #[test]
    fn a_zero_attack_draws_a_full_vertical_edge_at_the_start() {
        let params = AdsrParams {
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.2,
            sustain_level: 0.5,
            release_secs: 0.3,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 0.5, 0.2, 200);
        assert_eq!((points[0].x, points[0].level), (0.0, 0.0));
        assert_vertical_edge(&points, 0.0, 0.0, 1.0);
    }

    #[test]
    fn a_zero_release_draws_a_full_vertical_edge_to_silence() {
        let params = AdsrParams {
            attack_secs: 0.1,
            hold_secs: 0.0,
            decay_secs: 0.1,
            sustain_level: 0.6,
            release_secs: 0.0,
            ..Default::default()
        };
        // The Sampler's layout: release at A+H+D, which is also the end.
        let points = envelope_curve_points(params, 0.2, 0.2, 200);
        assert_vertical_edge(&points, 1.0, 0.6, 0.0);
        assert_eq!(points.last().unwrap().level, 0.0);
    }

    #[test]
    fn a_zero_decay_draws_a_vertical_edge_down_to_sustain() {
        let params = AdsrParams {
            attack_secs: 0.1,
            hold_secs: 0.1,
            decay_secs: 0.0,
            sustain_level: 0.25,
            release_secs: 0.2,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 0.6, 0.4, 200);
        assert_vertical_edge(&points, 0.2 / 0.6, 1.0, 0.25);
    }

    #[test]
    fn every_stage_zero_draws_a_rectangle() {
        let params = AdsrParams {
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.5, 50);
        assert_vertical_edge(&points, 0.0, 0.0, 1.0);
        assert_vertical_edge(&points, 0.5, 1.0, 0.0);
    }

    /// With every stage longer than the real envelope's 1 ms floor, the
    /// drawn curve is what `AdsrEnvelope` plays.
    #[test]
    fn matches_the_real_envelope() {
        let params = AdsrParams {
            attack_secs: 0.1,
            attack_tension: 0.6,
            hold_secs: 0.05,
            decay_secs: 0.2,
            decay_tension: -0.4,
            sustain_level: 0.4,
            release_secs: 0.25,
            release_tension: 0.3,
        };
        let total = 0.7;
        let release_at = 0.3; // mid-Decay
        let points = envelope_curve_points(params, total, release_at, 400);
        let rate = 1000.0;
        let mut env = resampling::AdsrEnvelope::new(params, rate);
        let mut released = false;
        for n in 1..(total * rate) as usize {
            let t = n as f32 / rate;
            if !released && t > release_at {
                env.note_off();
                released = true;
            }
            let played = env.advance();
            // The drawn level at `t`, interpolated between its points.
            let x = t / total;
            let i = points
                .partition_point(|p| p.x < x)
                .clamp(1, points.len() - 1);
            let (a, b) = (&points[i - 1], &points[i]);
            let f = if b.x > a.x {
                (x - a.x) / (b.x - a.x)
            } else {
                1.0
            };
            let drawn = a.level + (b.level - a.level) * f;
            assert!(
                (drawn - played).abs() < 0.02,
                "at t={t}: drawn {drawn}, played {played}"
            );
        }
    }
}

#[cfg(test)]
mod waveform_peaks_tests {
    use super::*;

    /// A flat-slice wrapper; real call sites read through a closure.
    fn peaks_of(samples: &[f32], channels: u16, bucket_count: usize) -> Vec<(f32, f32)> {
        let channels_n = channels.max(1) as usize;
        let frame_count = samples.len() / channels_n;
        compute_waveform_peaks_with(frame_count, channels, bucket_count, |ch, frame| {
            samples[frame as usize * channels_n + ch]
        })
    }

    #[test]
    fn empty_input_produces_no_peaks() {
        assert!(peaks_of(&[], 1, 10).is_empty());
        assert!(peaks_of(&[1.0, 2.0], 1, 0).is_empty());
    }

    #[test]
    fn mono_peaks_capture_min_and_max_per_bucket() {
        // 8 mono frames split into 2 buckets of 4 each.
        let samples = [0.1, -0.5, 0.9, 0.2, -0.9, 0.3, 0.1, 0.0];
        let peaks = peaks_of(&samples, 1, 2);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0].0 - -0.5).abs() < 1e-6 && (peaks[0].1 - 0.9).abs() < 1e-6);
        assert!((peaks[1].0 - -0.9).abs() < 1e-6 && (peaks[1].1 - 0.3).abs() < 1e-6);
    }

    #[test]
    fn stereo_channels_are_averaged() {
        // One stereo frame: L=1.0, R=-1.0 -> averaged to 0.0.
        let samples = [1.0, -1.0];
        let peaks = peaks_of(&samples, 2, 1);
        assert_eq!(peaks, vec![(0.0, 0.0)]);
    }

    #[test]
    fn bucket_count_larger_than_frame_count_still_covers_every_frame() {
        let samples = [0.5, -0.5];
        let peaks = peaks_of(&samples, 1, 10);
        assert_eq!(peaks.len(), 10);
        // Every frame still ends up in *some* bucket — the overall min/max
        // across all buckets should match the data's own.
        let overall_min = peaks.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let overall_max = peaks.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        assert!((overall_min - -0.5).abs() < 1e-6);
        assert!((overall_max - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod width_ballooning_regression_probe {
    use super::*;
    use crate::ClapInstrumentHandle;
    use std::path::PathBuf;
    use std::sync::Mutex;

    fn synthetic_adsr_handle() -> Arc<ClapInstrumentHandle> {
        let controls = ADSR_PARAM_NAMES
            .iter()
            .map(|name| {
                effects::EffectControl::new(
                    name.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                    0.0,
                    1.0,
                    0.5,
                )
            })
            .collect();
        Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
        })
    }

    /// `labeled_knob_control` used to center inside an unbounded frame,
    /// so egui's placer reported the container's full width and stretched
    /// TriadicSynth's content-sized Osc cards and window. Fixed by
    /// reserving an explicit column first.
    #[test]
    fn adsr_cluster_does_not_balloon_in_an_ultra_wide_container() {
        let handle = synthetic_adsr_handle();
        let ctx = egui::Context::default();
        let indices: Vec<usize> = (0..8).collect();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            // A huge central panel: the unbounded width an Osc card hands down.
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| {
                        draw_adsr_knob_cluster(ui, &handle, &indices, 1, AdsrLabels::Short, 1.0);
                    })
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 300.0,
            "ADSR cluster ballooned to the container's width instead of its own content: {width}px"
        );
    }
}

/// A bottom-aligned mid-sized labeled knob for a `Layout::bottom_up`
/// `Ui`: the knob is added before its label so the label lands above
/// it. Cross-axis `Align::Center` so a varying-width label sits centered,
/// bounded via `allocate_ui_with_layout` since an unbounded centering
/// frame ballooned to the full window (see `labeled_knob_control`).
/// `centered`: `true` for the bipolar knobs (Pan, Step/Coarse, Fine) —
/// the bipolar knob primitive (`pan_knob_control_ui`), empty exactly at
/// their own default (each is symmetric around 0) and growing outward
/// toward either extreme; Lvl alone keeps the ordinary sweep-from-one-
/// end `knob_control_ui`, since its own range (0..1) isn't bipolar.
pub(crate) fn labeled_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
    centered: bool,
) {
    labeled_knob_sized(ui, label, salt, control, format, centered, KnobSize::M);
}

/// [`labeled_knob`] at `size`.
pub(crate) fn labeled_knob_sized(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
    centered: bool,
    size: KnobSize,
) {
    let desired = egui::vec2(labeled_knob_width(size), ui.available_height());
    ui.allocate_ui_with_layout(
        desired,
        egui::Layout::bottom_up(egui::Align::Center),
        |ui| {
            if centered {
                pan_knob_control_ui(ui, egui::Id::new(salt), control, size, format);
            } else {
                knob_control_ui(ui, egui::Id::new(salt), control, size, format);
            }
            ui.label(label);
        },
    );
}

/// A [`labeled_knob_sized`] column's width. The mid knob's diameter alone
/// wrapped "step"/"fine" onto two lines; widened from 1.5x to fit "level"
/// spelled out rather than "lvl" (requested live), with the same headroom
/// for every other label; a larger knob keeps at least that room.
pub(crate) fn labeled_knob_width(size: KnobSize) -> f32 {
    (KnobSize::M.px() * 1.8).max(size.px() + 8.0)
}

/// A tuning pair exactly as TriadicSynth's oscillators show it: *Step*
/// (whole semitones, a stepped bipolar knob) and *Fine* (cents, bipolar),
/// labelled above, side by side (TriadicSynth draws them mid-sized). Shared by every panel with a
/// Step/Fine pair (TriadicSynth's oscillators, Slim Luthier's strings).
pub(crate) fn step_fine_knobs(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + Copy,
    step: Option<&effects::EffectControl>,
    fine: Option<&effects::EffectControl>,
    size: KnobSize,
) {
    if let Some(ctrl) = step {
        // Centered: a 0 = "no tuning" default, same reasoning as Pan.
        labeled_knob_sized(ui, "step", (salt, "step"), ctrl, STEP_FORMAT, true, size);
    }
    if let Some(ctrl) = fine {
        labeled_knob_sized(ui, "fine", (salt, "fine"), ctrl, FINE_FORMAT, true, size);
    }
}

/// *Step*: whole semitones.
pub(crate) const STEP_FORMAT: KnobFormat = KnobFormat::Steps { suffix: " st" };
/// *Fine*: cents.
pub(crate) const FINE_FORMAT: KnobFormat = KnobFormat::Raw {
    decimals: 0,
    suffix: "\u{a2}",
};

/// How wide [`step_fine_knobs`] draws at `size`: two labelled columns.
pub(crate) fn step_fine_width(size: KnobSize) -> f32 {
    2.0 * labeled_knob_width(size)
}

#[cfg(test)]
mod knob_wheel_tests {
    use super::*;

    type Rows = Option<(egui::Rect, egui::Rect)>;

    /// One frame of a column of labelled knobs in a short, bar-hidden
    /// `ScrollArea` (an effect slot's parameter list); records the first
    /// row's label and knob rects and returns the area's scroll offset.
    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        values: &mut [f32],
        rows: &mut Rows,
    ) -> f32 {
        let mut offset = 0.0;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = egui::ScrollArea::vertical()
                    .max_height(60.0)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        for (i, v) in values.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                let label = ui.label("Parameter name").rect;
                                let knob = knob_ui(
                                    ui,
                                    egui::Id::new(("wheel_knob", i)),
                                    v,
                                    0.0,
                                    1.0,
                                    KnobSize::S,
                                    0.5,
                                    KnobFormat::Raw {
                                        decimals: 2,
                                        suffix: "",
                                    },
                                    None,
                                    None,
                                );
                                if i == 0 && rows.is_none() {
                                    *rows = Some((label, knob.rect));
                                }
                            });
                        }
                    });
                offset = out.state.offset.y;
            });
        });
        offset
    }

    /// Wheels once at the point `pick` chooses from the first row's
    /// (label, knob) rects; returns (first knob's value, scroll offset).
    fn wheel_at(pick: impl Fn(egui::Rect, egui::Rect) -> egui::Pos2) -> (f32, f32) {
        let ctx = egui::Context::default();
        let mut values = [0.5_f32; 10];
        let mut rows: Rows = None;
        frame(&ctx, vec![], &mut values, &mut rows);
        let (label, knob) = rows.expect("first row drawn");
        frame(
            &ctx,
            vec![egui::Event::PointerMoved(pick(label, knob))],
            &mut values,
            &mut rows,
        );
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -5.0),
            modifiers: egui::Modifiers::NONE,
        };
        let mut offset = frame(&ctx, vec![wheel], &mut values, &mut rows);
        for _ in 0..5 {
            offset = frame(&ctx, vec![], &mut values, &mut rows);
        }
        (values[0], offset)
    }

    #[test]
    fn wheel_over_a_knob_adjusts_it_and_does_not_scroll() {
        let (value, offset) = wheel_at(|_, knob| knob.center());
        assert_ne!(value, 0.5, "the knob took the wheel");
        assert_eq!(offset, 0.0, "the list stayed put");
    }

    #[test]
    fn wheel_beside_the_knobs_scrolls_the_hidden_bar_list() {
        let (value, offset) = wheel_at(|label, _| label.center());
        assert_eq!(value, 0.5, "no knob touched");
        assert!(offset > 0.0, "the list scrolled with its bar hidden");
    }
}
