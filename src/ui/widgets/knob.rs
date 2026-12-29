//! The hand-drawn knob primitives (all funneling into `knob_at_rect`),
//! `KnobSize`/`KnobFormat`, the AHDSR knob cluster, and the labeled and
//! right-aligned knob layouts the plugin panels use.

use super::*;
use crate::platform::os::natural_scrolling;
use crate::texts;

/// Named knob diameters, so a call site declares intent rather than a
/// magic fraction of `KNOB_SIZE` (`L` equals it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KnobSize {
    S,
    M,
    L,
}

impl KnobSize {
    pub(crate) const fn px(self) -> f32 {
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
    /// `Frequency`, but a value under `off_below` reads "Off" (a cut with a bypass position).
    FrequencyOff {
        off_below: f32,
    },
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
    /// `Raw`'s display with the envelope times' ease-in travel: a time in
    /// ms whose range starts at 0, where no ratio exists for `LogRaw`.
    EaseRaw {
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
    /// A pan position, shown as -100 % (full left) .. +100 % (full right)
    /// with 0 % at `centre`, whatever range the value is stored in: the one
    /// display every pan knob shares. `half_range` is the distance from
    /// `centre` to a full side.
    Pan {
        centre: f32,
        half_range: f32,
    },
}

/// Every host-native volume/pan-style knob, stored in percent-like units.
pub(crate) const HOST_PERCENT_FORMAT: KnobFormat = KnobFormat::Percent {
    hundred_percent_at: 100.0,
};

/// The host's own Pan knobs (Mixer, Master, Input pan), stored 0..100.
pub(crate) const HOST_PAN_FORMAT: KnobFormat = KnobFormat::Pan {
    centre: 50.0,
    half_range: 50.0,
};

/// A plugin pan param stored -1..1 around 0.
pub(crate) const BIPOLAR_PAN_FORMAT: KnobFormat = KnobFormat::Pan {
    centre: 0.0,
    half_range: 1.0,
};

/// A pan position as whole signed percent, `-100..=100`.
fn pan_percent(value: f32, centre: f32, half_range: f32) -> i32 {
    if half_range == 0.0 {
        return 0;
    }
    ((value - centre) / half_range * 100.0).round() as i32
}

/// Typed pan text back to signed percent: `-50`, `50%`, `+50 %`, `L50`,
/// `R50` (case-insensitive; `C` is the centre).
fn parse_pan_percent(text: &str) -> Option<f32> {
    let t = text.trim().trim_end_matches('%').trim();
    let upper = t.to_ascii_uppercase();
    if upper == "C" {
        return Some(0.0);
    }
    if let Some(rest) = upper.strip_prefix('L') {
        return rest.trim().parse::<f32>().ok().map(|v| -v.abs());
    }
    if let Some(rest) = upper.strip_prefix('R') {
        return rest.trim().parse::<f32>().ok().map(f32::abs);
    }
    t.parse().ok()
}

impl KnobFormat {
    /// The live/drag popup's text, unit suffix included.
    pub(crate) fn display(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => {
                format!("{:.0}%", percent_of(value, hundred_percent_at))
            }
            KnobFormat::SecondsFromMs => format!("{:.3}s", value / 1000.0),
            KnobFormat::Raw { decimals, suffix }
            | KnobFormat::LogRaw { decimals, suffix }
            | KnobFormat::EaseRaw { decimals, suffix } => {
                format!("{value:.decimals$}{suffix}")
            }
            KnobFormat::StepLabels(labels) => step_label(labels, value).to_string(),
            KnobFormat::Steps { suffix } => format!("{:.0}{suffix}", value.floor()),
            KnobFormat::Frequency => format_frequency(value),
            KnobFormat::FrequencyOff { off_below } if value < off_below => "Off".to_string(),
            KnobFormat::FrequencyOff { .. } => format_frequency(value),
            KnobFormat::Mapped { show, .. } => show(value),
            KnobFormat::Pan { centre, half_range } => {
                match pan_percent(value, centre, half_range) {
                    0 => "0 %".to_string(),
                    p => format!("{p:+} %"),
                }
            }
        }
    }

    /// How the knob's travel maps onto the value. A control-bound knob
    /// also declares it on its control (`declare_knob_taper`), so the
    /// automation pass turns the knob the same way.
    pub(crate) fn taper(self) -> Taper {
        match self {
            KnobFormat::Frequency | KnobFormat::FrequencyOff { .. } | KnobFormat::LogRaw { .. } => {
                Taper::Log
            }
            KnobFormat::SecondsFromMs | KnobFormat::EaseRaw { .. } => Taper::AdsrTime,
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
            KnobFormat::Raw { decimals, .. }
            | KnobFormat::LogRaw { decimals, .. }
            | KnobFormat::EaseRaw { decimals, .. } => {
                format!("{value:.decimals$}")
            }
            // Typing a name back in isn't supported — manual entry falls
            // back to the plain step number.
            KnobFormat::StepLabels(_) | KnobFormat::Steps { .. } => format!("{:.0}", value.floor()),
            KnobFormat::Frequency | KnobFormat::FrequencyOff { .. } => format!("{value:.0}"),
            KnobFormat::Mapped { number, .. } => number(value),
            KnobFormat::Pan { centre, half_range } => {
                match pan_percent(value, centre, half_range) {
                    0 => "0".to_string(),
                    p => format!("{p:+}"),
                }
            }
        }
    }

    /// Parses typed text (in this format's display unit) back to the raw
    /// value, clamped to `[min, max]`; unparsable text leaves it untouched.
    fn parse(self, text: &str, min: f32, max: f32) -> Option<f32> {
        if let KnobFormat::Frequency | KnobFormat::FrequencyOff { .. } = self {
            return parse_frequency(text).map(|hz| hz.clamp(min, max));
        }
        if let KnobFormat::Pan { centre, half_range } = self {
            let percent = parse_pan_percent(text)?;
            return Some((centre + percent / 100.0 * half_range).clamp(min, max));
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
            | KnobFormat::EaseRaw { .. }
            | KnobFormat::Mapped { .. }
            | KnobFormat::Pan { .. }
            | KnobFormat::StepLabels(_)
            | KnobFormat::Steps { .. }
            | KnobFormat::Frequency
            | KnobFormat::FrequencyOff { .. } => typed,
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
pub(super) fn stepped_raw_top(max: f32) -> f32 {
    max + 1.0 - STEPPED_TOP_MARGIN
}

/// The whole step a raw stepped-knob position is on.
pub(super) fn stepped_value(raw: f32, min: f32, max: f32) -> f32 {
    raw.floor().clamp(min, max)
}

/// Mid-step raw position for a whole `value`, where a re-seeded knob
/// lands.
pub(super) fn stepped_raw_for(value: f32) -> f32 {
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
pub(super) const PLUGIN_KNOB_FILL: Option<egui::Color32> = Some(egui::Color32::BLACK);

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
    let current = control.value.get();
    let (resp, value) = stepped_knob_value(ui, id, current, control.min(), control.max(), draw);
    (resp, current, value)
}

/// The value a parameter knob draws: the heard one while an adjustment lane moves the control
/// (`EffectControl::shown_value`). The knob keeps repainting while a lane moves it, so every
/// panel with one animates without asking. Edits start from the base `value`.
pub(crate) fn heard_shown(ui: &egui::Ui, control: &effects::EffectControl) -> f32 {
    if control.is_adjusted() {
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    }
    control.shown_value()
}

/// `face` with its shown value on the stepped knob's raw scale, which is what the knob draws.
fn stepped_face(face: KnobFace, control: &effects::EffectControl) -> KnobFace {
    KnobFace {
        shown: face
            .shown
            .map(|v| stepped_raw_for(stepped_value(v, control.min(), control.max()))),
        ..face
    }
}

/// [`stepped_knob_control`] over a plain value: the knob's raw position
/// lives in `ui.memory` under `id`, and the whole step it is on comes
/// back with the response. For a stepped knob that is not bound to an
/// `EffectControl` (`rate_control`).
pub(super) fn stepped_knob_value(
    ui: &mut egui::Ui,
    id: egui::Id,
    current: f32,
    min: f32,
    max: f32,
    draw: impl FnOnce(&mut egui::Ui, &mut f32, f32, f32) -> egui::Response,
) -> (egui::Response, f32) {
    let raw_id = id.with("stepped_raw");
    let value = stepped_value(current, min, max);
    let mut raw: f32 = ui
        .memory(|m| m.data.get_temp(raw_id))
        .unwrap_or_else(|| stepped_raw_for(value));
    if stepped_value(raw, min, max) != value {
        raw = stepped_raw_for(value);
    }
    let top = stepped_raw_top(max);
    let resp = draw(ui, &mut raw, min, top);
    raw = raw.clamp(min, top);
    ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
    (resp, stepped_value(raw, min, max))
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
    // The primary button only: a middle drag pans what is under the widget.
    if resp.drag_started_by(egui::PointerButton::Primary) {
        control.set_user_controlled(true);
    }
    if resp.changed() {
        parameters::apply_user_edit(control, after);
    } else if after != before {
        control.value.set(after);
    }
    // Any button's release ends egui's drag, so this asks the flag, not the button.
    if resp.drag_stopped() && control.is_user_controlled() {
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

/// Where a knob shows its live value readout and its type-in box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum KnobPopups {
    /// Below the knob, over whatever lies there.
    #[default]
    Below,
    /// To the knob's left, centred on it: a wrapper bar's knob while a docked
    /// plugin GUI covers everything below the bar.
    Left,
}

/// How far past the knob face (points) the automation glow reaches.
pub(crate) const GLOW_SPREAD: f32 = 5.0;
/// The glow's opacity right at the face; it fades to nothing at `GLOW_SPREAD`, along
/// `(1 - t)^2` of the way out (Bram, 2026-11-05: the same centre, a faster fall, so the rim
/// melts into the background).
pub(crate) const GLOW_ALPHA: f32 = 0.6;
/// What is left of the glow while the Absolute latch holds.
const GLOW_DIMMED: f32 = 0.3;
/// Concentric discs the fade is built from.
const GLOW_LAYERS: usize = 6;

/// A slot reserved in the painter before a knob (or slider) and filled after it, so the
/// automation glow lies under the face (the trick the Triadic's ropes use).
pub(crate) struct GlowSlot(egui::layers::ShapeIdx);

impl GlowSlot {
    pub(crate) fn reserve(ui: &egui::Ui) -> Self {
        Self(ui.painter().add(egui::Shape::Noop))
    }

    /// Fills the slot with `control`'s glow around a face of `radius` at `center`, nothing
    /// when no Automation track aims at it. While the Absolute latch holds the glow dims and
    /// `hover` says why; a control with only Add/Multiply lanes never dims.
    pub(crate) fn fill(
        self,
        ui: &egui::Ui,
        control: &effects::EffectControl,
        center: egui::Pos2,
        radius: f32,
        hover: &egui::Response,
    ) {
        let Some(rgb) = control.heard.glow() else {
            return;
        };
        let latched = control.is_automation_overridden()
            && control.heard.lanes() & crate::atomic_value::LANE_ABSOLUTE != 0;
        let shapes = (0..GLOW_LAYERS)
            .map(|layer| {
                let reach = GLOW_SPREAD * (1.0 - layer as f32 / GLOW_LAYERS as f32);
                let fill = glow_layer_fill(rgb, latched, layer);
                egui::Shape::circle_filled(center, radius + reach, fill)
            })
            .collect();
        ui.painter().set(self.0, egui::Shape::Vec(shapes));
        if latched {
            hover
                .clone()
                .on_hover_text(texts::text("knob.automation_paused"));
        }
    }
}

/// Glow disc `layer`'s fill (layer 0 the widest). The discs stack, so the ring between
/// layer `k` and `k + 1` holds `GLOW_ALPHA * ((k + 1) / LAYERS)^2`: the full alpha at the
/// face edge, a 36th of it on the outermost ring.
pub(crate) fn glow_layer_fill(rgb: [u8; 3], latched: bool, layer: usize) -> egui::Color32 {
    let strength = GLOW_ALPHA * if latched { GLOW_DIMMED } else { 1.0 };
    let layers = GLOW_LAYERS as f32;
    let share = (2 * layer + 1) as f32 / (layers * layers);
    egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]).gamma_multiply(strength * share)
}

/// Every glow disc's fill, widest first: what a test looks for.
#[cfg(test)]
pub(crate) fn glow_layer_fills(rgb: [u8; 3], latched: bool) -> Vec<egui::Color32> {
    (0..GLOW_LAYERS)
        .map(|layer| glow_layer_fill(rgb, latched, layer))
        .collect()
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
    knob_control_ui_with_popups(ui, id, control, size, format, KnobPopups::Below)
}

/// `knob_control_ui` with its formatted value written in the knob's centre, as
/// `KnobFace::value_in_centre` (a choke group's letter). Same size and hit area.
pub(crate) fn knob_control_ui_value_in_centre(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) -> egui::Response {
    control_knob(ui, id, control, size, format, KnobPopups::Below, true)
}

/// `knob_control_ui` with its value readout and type-in box at `popups`.
pub(crate) fn knob_control_ui_with_popups(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    popups: KnobPopups,
) -> egui::Response {
    control_knob(ui, id, control, size, format, popups, false)
}

/// The one body of the control knobs above; `value_in_centre` as `KnobFace::value_in_centre`.
fn control_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
    popups: KnobPopups,
    value_in_centre: bool,
) -> egui::Response {
    // Every caller of `knob_control_ui` is plugin-panel code, running
    // inside a `theme::plugin_visuals(accent)` scope — the accent is
    // already sitting in `selection.bg_fill`, so this reads it straight
    // off `Visuals` rather than needing an extra parameter threaded
    // through every one of this function's own call sites.
    let ring_accent = Some(ui.visuals().selection.bg_fill);
    let face = KnobFace {
        value_in_centre,
        shown: Some(heard_shown(ui, control)),
        ..KnobFace::parameter(ring_accent)
    };
    declare_knob_taper(control, format);
    let glow = GlowSlot::reserve(ui);
    let (resp, before, after) = if format.is_stepped() {
        let face = stepped_face(face, control);
        stepped_knob_control(ui, id, control, |ui, raw, min, top| {
            knob_ui_with_popups(
                ui,
                id,
                raw,
                min,
                top,
                size,
                stepped_raw_for(control.default()),
                format,
                face,
                popups,
            )
        })
    } else {
        let before = control.value.get();
        let mut v = before;
        let resp = knob_ui_with_popups(
            ui,
            id,
            &mut v,
            control.min(),
            control.max(),
            size,
            control.default(),
            format,
            face,
            popups,
        );
        (resp, before, v)
    };
    // A manual edit wins over automation for the rest of the pass; both
    // drag edges latch too, so a drag held across a loop wrap still owns
    // the new pass.
    commit_control_edit(control, &resp, before, after);
    glow.fill(
        ui,
        control,
        resp.rect.center(),
        resp.rect.width() / 2.0,
        &resp,
    );
    draw_link_marker(ui, &resp, control, ring_accent);
    resp
}

/// The small accent dot (and hover) on a knob a hardware knob drives. It sits
/// inside the knob's rect, so no layout moves.
pub(crate) fn draw_link_marker(
    ui: &egui::Ui,
    knob: &egui::Response,
    control: &effects::EffectControl,
    accent: Option<egui::Color32>,
) {
    if !control.is_linked() {
        return;
    }
    let dot = crate::ui::links_ui::link_dot_rect(knob.rect);
    ui.painter().circle_filled(
        dot.center(),
        dot.width() / 2.0,
        accent.unwrap_or(ui.visuals().selection.bg_fill),
    );
    knob.clone()
        .on_hover_text(texts::text("knob.hardware_linked"));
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
    let glow = GlowSlot::reserve(ui);
    let before = control.value.get().clamp(min, max);
    let mut v = before;
    let resp = knob_ui_face(
        ui,
        id,
        &mut v,
        min,
        max,
        size,
        default.clamp(min, max),
        format,
        KnobFace {
            shown: Some(heard_shown(ui, control).clamp(min, max)),
            ..KnobFace::parameter(ring_accent)
        },
    );
    commit_control_edit(control, &resp, before, v);
    glow.fill(
        ui,
        control,
        resp.rect.center(),
        resp.rect.width() / 2.0,
        &resp,
    );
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
    let face = KnobFace {
        centered: true,
        shown: Some(heard_shown(ui, control)),
        ..KnobFace::parameter(Some(ui.visuals().selection.bg_fill))
    };
    declare_knob_taper(control, format);
    let glow = GlowSlot::reserve(ui);
    let (resp, before, after) = if format.is_stepped() {
        let face = stepped_face(face, control);
        stepped_knob_control(ui, id, control, |ui, raw, min, top| {
            let default = stepped_raw_for(control.default());
            knob_ui_face(ui, id, raw, min, top, size, default, format, face)
        })
    } else {
        let before = control.value.get();
        let mut v = before;
        let resp = knob_ui_face(
            ui,
            id,
            &mut v,
            control.min(),
            control.max(),
            size,
            control.default(),
            format,
            face,
        );
        (resp, before, v)
    };
    commit_control_edit(control, &resp, before, after);
    glow.fill(
        ui,
        control,
        resp.rect.center(),
        resp.rect.width() / 2.0,
        &resp,
    );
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
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let ctx = crate::fonts::context();
        let id = egui::Id::new("stepped_probe");
        let raw_after = |ctx: &egui::Context| -> f32 {
            let mut raw = f32::NAN;
            let _ = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let ctx = crate::fonts::context();
        let id = egui::Id::new("coarse_probe");
        let format = KnobFormat::Steps { suffix: " st" };

        // Frame 0: draw once, untouched, just to find the knob's own
        // screen rect (a headless pass still lays it out deterministically).
        let mut knob_rect = egui::Rect::NOTHING;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let resp = pan_knob_control_ui(ui, id, &control, KnobSize::L, format);
                knob_rect = resp.rect;
            });
        });
        let center = knob_rect.center();

        // Frame 1: press on the knob.
        let _ = crate::headless_frame::run_frame(
            &ctx,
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
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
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
            let _ = crate::headless_frame::run_frame(
                &ctx,
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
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
    fn pan_reads_minus_100_to_plus_100_with_zero_at_the_centre() {
        for format in [HOST_PAN_FORMAT, BIPOLAR_PAN_FORMAT] {
            let (min, centre, max) = match format {
                KnobFormat::Pan { centre, half_range } => {
                    (centre - half_range, centre, centre + half_range)
                }
                _ => unreachable!(),
            };
            assert_eq!(format.display(min), "-100 %");
            assert_eq!(format.display(centre), "0 %");
            assert_eq!(format.display(max), "+100 %");
            assert_eq!(format.editable(centre), "0");
            assert_eq!(format.editable(max), "+100");
            // Display and parse round-trip through the entry field.
            let v = format.parse("+37", min, max).unwrap();
            assert_eq!(format.display(v), "+37 %");
            assert_eq!(format.parse(&format.editable(v), min, max), Some(v));
            for typed in ["-50", "-50%", "-50 %", "L50", "l 50"] {
                let v = format.parse(typed, min, max).unwrap();
                assert_eq!(format.display(v), "-50 %", "{typed}");
            }
            for typed in ["50", "+50%", "+50 %", "R50", "r50"] {
                let v = format.parse(typed, min, max).unwrap();
                assert_eq!(format.display(v), "+50 %", "{typed}");
            }
            assert_eq!(format.parse("c", min, max), Some(centre));
            assert_eq!(format.parse("999", min, max), Some(max));
            assert_eq!(format.parse("-999", min, max), Some(min));
            assert_eq!(format.parse("left", min, max), None);
        }
    }

    #[test]
    fn a_stored_pan_near_centre_rounds_to_an_unsigned_zero() {
        assert_eq!(HOST_PAN_FORMAT.display(50.2), "0 %");
        assert_eq!(BIPOLAR_PAN_FORMAT.display(-0.004), "0 %");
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

/// "0.50 Hz", "20 Hz", "640 Hz", "1.28 kHz", "12.8 kHz": two decimals below
/// 10 Hz (a sub-audio rate, the LFO-macher's), whole Hz below 1 kHz, three
/// significant digits above.
pub(crate) fn format_frequency(hz: f32) -> String {
    if hz < 10.0 {
        format!("{hz:.2} Hz")
    } else if hz < 1000.0 {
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
        assert_eq!(format_frequency(0.5), "0.50 Hz");
        assert_eq!(format_frequency(20.0), "20 Hz");
        assert_eq!(format_frequency(640.0), "640 Hz");
        assert_eq!(format_frequency(1280.0), "1.28 kHz");
        assert_eq!(format_frequency(2500.0), "2.50 kHz");
        assert_eq!(format_frequency(12_800.0), "12.8 kHz");
    }

    #[test]
    fn a_frequency_knob_with_an_off_position_reads_off_below_it() {
        let f = KnobFormat::FrequencyOff { off_below: 20.0 };
        assert_eq!(f.display(19.0), "Off");
        assert_eq!(f.display(100.0), "100 Hz");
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

/// Whether the value box or the menu of the knob `id` is open: Escape closes that first.
pub(crate) fn knob_popup_open(ctx: &egui::Context, id: egui::Id) -> bool {
    let open = |name| ctx.data(|d| d.get_temp(id.with(name)).unwrap_or(false));
    open("editing") || open("menu")
}

/// A hand-drawn knob: drag or scroll to adjust (with a live value popup),
/// double-click to reset to `default`, right-click to type a value, Shift+right-click for the menu.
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
    let face = KnobFace {
        fill,
        ring_accent,
        ..KnobFace::default()
    };
    knob_ui_with_popups(
        ui,
        id,
        value,
        min,
        max,
        size,
        default,
        format,
        face,
        KnobPopups::Below,
    )
}

/// A knob with the given `face` (`KnobFace`: centred arc, value in the centre, ...) at `size`:
/// what a widget that sets its own face (`IntKnob`) draws through.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_ui_face(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    face: KnobFace,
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
        face,
        KnobPopups::Below,
    )
}

/// `knob_ui_face` with its value readout and type-in box at `popups`.
#[allow(clippy::too_many_arguments)]
fn knob_ui_with_popups(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    min: f32,
    max: f32,
    size: KnobSize,
    default: f32,
    format: KnobFormat,
    face: KnobFace,
    popups: KnobPopups,
) -> egui::Response {
    let size = size.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(ui, rect, id, value, min, max, default, format, face, popups)
}

/// `knob_ui`, but for a bipolar (pan-like) control: the accent arc is
/// empty exactly at the midpoint of `min`..`max` and grows outward
/// toward either extreme the further the value strays from it, instead
/// of the usual sweep-from-one-end used for every other knob. A new,
/// dedicated primitive (not a flag on `knob_ui`) so every existing
/// caller stays completely untouched. `fill`: same convention as
/// `knob_ui`'s own.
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
    let face = KnobFace {
        fill,
        ring_accent: Some(ring_accent),
        centered: true,
        ..KnobFace::default()
    };
    knob_ui_face(ui, id, value, min, max, size, default, format, face)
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
/// `parameter`: as `KnobFace::parameter` (a track strip's knob, not Master's). `shown`: as
/// `KnobFace::shown`, the heard value a strip knob draws.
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
    parameter: bool,
    shown: Option<f32>,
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
            parameter,
            shown,
            ..KnobFace::default()
        },
        KnobPopups::Below,
    );
    if clipping {
        paint_clip_flicker(ui, rect, size, id);
    }
    response
}

/// The clip-warning flicker `vu_knob_ui` paints on top of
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

/// The undo edge of this frame's change to a knob, by the one gesture rule
/// (`param_undo`'s): a drag is `Begin` on its first changed frame and `Continue` after, a
/// double-click reset or a typed value `Instant`, a run of wheel notches `Begin` then
/// `Continue` until `SCROLL_SETTLE_SECS` pass without one. `None` when the value did not
/// change. Call it every frame the knob is drawn: the open-drag flag ends with the drag.
pub(crate) fn knob_gesture_edge(
    ui: &egui::Ui,
    id: egui::Id,
    response: &egui::Response,
) -> Option<crate::edit_history::GestureEdge> {
    value_gesture_edge(ui, id, response, response.changed())
}

/// [`knob_gesture_edge`] for a knob whose value is not the one it turns (a whole number over
/// an unrounded position, `IntKnob`): `changed` says whether that value changed this frame.
pub(crate) fn value_gesture_edge(
    ui: &egui::Ui,
    id: egui::Id,
    response: &egui::Response,
    changed: bool,
) -> Option<crate::edit_history::GestureEdge> {
    let dragging = response.dragged();
    let edge = drag_gesture_edge(ui, id.with("gesture_open"), dragging, changed)?;
    let scrolled = ui.input(|i| raw_scroll_delta(i).y != 0.0);
    if dragging || response.double_clicked() || !(scrolled && response.hovered()) {
        return Some(edge);
    }
    Some(scroll_gesture_edge(ui, id.with("gesture_scroll_at")))
}

/// Whether the gesture `knob_gesture_edge` follows on this knob is over: no drag in progress
/// and no wheel notch within `SCROLL_SETTLE_SECS`. For a knob whose change is costly to
/// apply, so it is applied once per gesture, not per notch. Wakes the frame that settles it.
pub(crate) fn knob_gesture_over(ui: &egui::Ui, id: egui::Id, response: &egui::Response) -> bool {
    use crate::param_undo::SCROLL_SETTLE_SECS;
    let since_notch = ui
        .data(|d| d.get_temp::<f64>(id.with("gesture_scroll_at")))
        .map(|at| ui.input(|i| i.time) - at);
    let over = !response.dragged() && since_notch.is_none_or(|s| s >= SCROLL_SETTLE_SECS);
    if !over && !response.dragged() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(SCROLL_SETTLE_SECS));
    }
    over
}

/// The edge of one wheel notch that changed a value: `Begin` when no notch did within
/// `SCROLL_SETTLE_SECS`, else `Continue`, the settle clock kept under `scroll_id`.
pub(crate) fn scroll_gesture_edge(
    ui: &egui::Ui,
    scroll_id: egui::Id,
) -> crate::edit_history::GestureEdge {
    use crate::edit_history::GestureEdge;
    let now = ui.input(|i| i.time);
    let last = ui.data(|d| d.get_temp::<f64>(scroll_id));
    ui.data_mut(|d| d.insert_temp(scroll_id, now));
    if last.is_some_and(|t| now - t < crate::param_undo::SCROLL_SETTLE_SECS) {
        GestureEdge::Continue
    } else {
        GestureEdge::Begin
    }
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
        egui::Stroke::new(theme::BORDER_WIDTH, egui::Color32::WHITE),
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
/// `Option`. `parameter`: as `KnobFace::parameter`, for both knobs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nested_knob_ui(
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
    parameter: bool,
) -> (egui::Response, egui::Response) {
    nested_knob_ui_shown(
        ui,
        outer_id,
        outer_value,
        outer_min,
        outer_max,
        outer_size,
        outer_default,
        outer_format,
        inner_id,
        inner_value,
        inner_min,
        inner_max,
        inner_size,
        inner_default,
        inner_format,
        accent,
        parameter,
        (None, None),
    )
}

/// `nested_knob_ui` drawing `shown` (outer, inner) as `KnobFace::shown`, the heard values.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nested_knob_ui_shown(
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
    parameter: bool,
    shown: (Option<f32>, Option<f32>),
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
        parameter,
        ..KnobFace::default()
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
        KnobFace {
            shown: shown.0,
            ..face
        },
        KnobPopups::Below,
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
        KnobFace {
            shown: shown.1,
            ..face
        },
        KnobPopups::Below,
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
    /// `true` for a knob bound to a parameter its caller records as touched (through
    /// `commit_control_edit` or `parameters::record_resolved_touch`): only such a knob offers
    /// "Link to the last moved hardware knob", which binds the last touched parameter.
    pub parameter: bool,
    /// Write the formatted value centred in the knob, in the small font, over the arc; the
    /// pointer then starts outside the text.
    pub value_in_centre: bool,
    /// What to draw (pointer, arc, centre text) instead of the edited value while the knob
    /// is not being edited this frame: a heard value under an Add/Multiply lane. Drags,
    /// wheel, reset and typing still act on the value handed in.
    pub shown: Option<f32>,
}

impl KnobFace {
    /// A plugin-panel knob bound to a parameter: the opaque face, `ring_accent`, the link.
    pub(crate) fn parameter(ring_accent: Option<egui::Color32>) -> Self {
        KnobFace {
            fill: PLUGIN_KNOB_FILL,
            ring_accent,
            parameter: true,
            ..KnobFace::default()
        }
    }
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
    fn a_non_centered_arc_sweeps_from_the_start_angle() {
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
/// Where a knob notes the pass in which it took a right-click (its value box or menu).
const KNOB_RIGHT_CLICK_PASS_ID: &str = "knob_right_click_pass";
/// Set by a knob menu's "Link to the last moved hardware knob" with the pass
/// it was asked in; the Top menu links the pair and clears it
/// (`take_knob_link_request`).
const KNOB_LINK_REQUEST_ID: &str = "knob_link_request";

/// Asks the Top menu to link the last touched parameter with the last moved
/// hardware knob.
pub(crate) fn request_knob_link(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(KNOB_LINK_REQUEST_ID), pass));
}

/// Whether a knob's menu asked for a link since the last call. Only a later
/// pass than the request's answers, so the app's per-frame touch drain has
/// resolved the knob's own touch (recorded in the asking pass) by then.
pub(crate) fn take_knob_link_request(ctx: &egui::Context) -> bool {
    let id = egui::Id::new(KNOB_LINK_REQUEST_ID);
    let now = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| match d.get_temp::<u64>(id) {
        Some(asked) if asked < now => {
            d.remove::<u64>(id);
            true
        }
        _ => false,
    })
}

/// Whether a knob took this pass's right-click (its menu), so a
/// container with a right-click menu of its own, an effect slot, leaves it
/// to the knob. Ask after the knobs are drawn.
pub(crate) fn knob_took_right_click(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(egui::Id::new(KNOB_RIGHT_CLICK_PASS_ID))) == Some(pass)
}

/// Says this pass's right-click went to a control with a menu of its own (a knob, an EQ band's
/// token), which `knob_took_right_click` then reports. Never call it inside a context closure.
pub(crate) fn mark_right_click_taken(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(KNOB_RIGHT_CLICK_PASS_ID), pass));
}

/// This frame's wheel travel in points, unsmoothed: one notch is one spike, then zero. egui
/// 0.34 only keeps the smoothed delta, so this sums the frame's wheel events the way egui
/// does (lines and pages to points; Shift makes it horizontal, Alt vertical).
pub(crate) fn raw_scroll_delta(i: &egui::InputState) -> egui::Vec2 {
    let options = egui::InputOptions::default();
    let mut total = egui::Vec2::ZERO;
    for event in &i.events {
        let egui::Event::MouseWheel {
            unit,
            delta,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        let mut delta = match unit {
            egui::MouseWheelUnit::Point => *delta,
            egui::MouseWheelUnit::Line => options.line_scroll_speed * *delta,
            egui::MouseWheelUnit::Page => i.viewport_rect().height() * *delta,
        };
        let horizontal = modifiers.matches_any(options.horizontal_scroll_modifier);
        let vertical = modifiers.matches_any(options.vertical_scroll_modifier);
        if horizontal && !vertical {
            delta = egui::vec2(delta.x + delta.y, 0.0);
        } else if vertical && !horizontal {
            delta = egui::vec2(0.0, delta.x + delta.y);
        }
        total += delta;
    }
    total
}

/// A wheel's `delta` with up meaning more again where the system flipped it.
pub(crate) fn up_is_more(delta: egui::Vec2) -> egui::Vec2 {
    if natural_scrolling() {
        -delta
    } else {
        delta
    }
}

/// The wheel for a value or a zoom; panning and scrolling keep the system's direction.
pub(crate) fn value_scroll(i: &egui::InputState) -> egui::Vec2 {
    up_is_more(raw_scroll_delta(i))
}

/// The wheel's vertical travel this frame. egui turns a wheel into a horizontal one while Shift
/// is held, and Shift is the fine key in several schemes, so x counts when y is zero.
pub(crate) fn wheel_delta(i: &egui::InputState) -> f32 {
    let d = value_scroll(i);
    if d.y == 0.0 && i.modifiers.shift {
        d.x
    } else {
        d.y
    }
}

pub(crate) fn claim_wheel(ui: &egui::Ui) {
    ui.ctx()
        .input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
}

/// Share of a knob's travel per pixel dragged; the other drag widgets that turn like a knob
/// use it too.
pub(crate) const KNOB_TRAVEL_PER_PIXEL: f32 = 0.6 / 100.0;

/// The interactive/drawing guts of a knob at an allocated `rect`, so
/// `nested_knob_ui` can place two around one center. Drag/scroll adjust
/// with a live popup, double-click resets, right-click opens the value box
/// (Enter confirms clamped, Escape leaves it) and Shift+right-click the
/// knob's menu (type a value; reset; link to the last moved hardware knob),
/// all at `popups`. `face`
/// controls the paint only — see `KnobFace`.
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
    popups: KnobPopups,
) -> egui::Response {
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut show_value_popup = false;

    let fine = fine_scale(ui);
    // The primary button only: a middle drag over a knob pans the row under it.
    if response.dragged_by(egui::PointerButton::Primary) {
        let travel = drag_amount(&response) * KNOB_TRAVEL_PER_PIXEL * fine;
        *value = step_knob_value(*value, min, max, travel, format);
        response.mark_changed();
        show_value_popup = true;
    }

    if response.hovered() {
        let scroll = ui.input(wheel_delta);
        if scroll != 0.0 {
            *value = step_knob_value(*value, min, max, scroll * 0.1 / 100.0 * fine, format);
            response.mark_changed();
            show_value_popup = true;
        }
        claim_wheel(ui);
    }

    // Double-click resets; manual entry is the right-click box.
    if response.double_clicked() {
        *value = default.clamp(min, max);
        response.mark_changed();
    }

    // `secondary_clicked()` doesn't reliably fire for a `click_and_drag`
    // interact here; check the raw pointer event instead. Raw input ignores
    // a disabled or inactive `Ui`, so that is checked here too. The pointer
    // must be on this knob and on no widget above it (`hovered`, not
    // `contains_pointer`, which every overlapping widget reports): a
    // nested knob's inner (tension) knob covers part of the outer one, and
    // a right-click there is the inner knob's alone.
    let (secondary, shift) = ui.input(|i| {
        (
            i.pointer.button_clicked(egui::PointerButton::Secondary),
            i.modifiers.shift,
        )
    });
    // Under another installation's hold the cover takes the hover, so the menu gesture of a
    // parameter knob is read from the pointer and the rect: the menu then offers the link alone.
    let hold_menu = super::under_hold()
        && face.parameter
        && shift
        && matches!(popups, KnobPopups::Below)
        && secondary
        && ui.rect_contains_pointer(rect);
    let right_clicked =
        (super::takes_raw_input(ui) && secondary && response.hovered()) || hold_menu;

    let editing_id = id.with("editing");
    let buf_id = id.with("buf");
    let menu_id = id.with("menu");
    if right_clicked {
        mark_right_click_taken(ui.ctx());
        ui.memory_mut(|m| {
            // A plain right-click types a value at once. Beside a docked
            // native GUI the bar has no room for a menu (anything below it
            // draws under the GUI), so Shift opens the box there too;
            // double-click still resets.
            if shift && matches!(popups, KnobPopups::Below) {
                m.data.insert_temp(menu_id, true);
            } else {
                m.data.insert_temp(editing_id, true);
                m.data.insert_temp(buf_id, format.editable(*value));
            }
        });
    }

    let popup_area = |name: &str| {
        let area = egui::Area::new(id.with(name)).order(egui::Order::Foreground);
        match popups {
            KnobPopups::Below => area.fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0)),
            KnobPopups::Left => area
                .pivot(egui::Align2::RIGHT_CENTER)
                .fixed_pos(rect.left_center() - egui::vec2(4.0, 0.0)),
        }
    };
    // Beside the knob the box must stay within its row: a thin margin.
    let popup_frame = |style: &egui::Style| match popups {
        KnobPopups::Below => egui::Frame::popup(style),
        KnobPopups::Left => egui::Frame::popup(style)
            .inner_margin(egui::Margin::same(1))
            .shadow(egui::epaint::Shadow::NONE),
    };
    // The menu, while open: a pick, Escape or a press elsewhere closes it.
    let menu_open: bool = ui.memory(|m| m.data.get_temp(menu_id).unwrap_or(false));
    let mut just_opened = right_clicked && !(shift && matches!(popups, KnobPopups::Below));
    if menu_open {
        let mut close = false;
        let area = popup_area("menu_area").show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                super::apply_menu_style(ui.style_mut());
                // A held piece takes no edit: only the link, which is this machine's.
                let held = super::under_hold();
                if !held && ui.button("Type value\u{2026}").clicked() {
                    ui.memory_mut(|m| {
                        m.data.insert_temp(editing_id, true);
                        m.data.insert_temp(buf_id, format.editable(*value));
                    });
                    just_opened = true;
                    close = true;
                }
                if !held && ui.button("Reset to default").clicked() {
                    *value = default.clamp(min, max);
                    response.mark_changed();
                    close = true;
                }
                if face.parameter
                    && ui
                        .button("Link to the last moved hardware knob")
                        .on_hover_text(texts::text("knob.link_last_moved"))
                        .clicked()
                {
                    // The value stays; "changed" makes the calling wrapper
                    // record this knob as the last touched parameter.
                    response.mark_changed();
                    request_knob_link(ui.ctx());
                    close = true;
                }
            });
        });
        let dismissed = super::menu_dismissed(ui.ctx(), area.response.rect);
        if close || (dismissed && !right_clicked) {
            ui.memory_mut(|m| m.data.insert_temp(menu_id, false));
        }
    }

    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id).unwrap_or(false));
    if editing {
        let mut buf: String = ui.memory(|m| m.data.get_temp(buf_id).unwrap_or_default());
        let mut close_editing = false;
        popup_area("edit_area").show(ui.ctx(), |ui| {
            popup_frame(ui.style()).show(ui, |ui| {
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
        popup_area("value_popup").show(ui.ctx(), |ui| {
            popup_frame(ui.style()).show(ui, |ui| {
                // `Extend` keeps the label on one line; a value wider
                // than the Area's remembered width wrapped otherwise.
                ui.add(
                    egui::Label::new(format.display(*value)).wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        });
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let color = if response.dragged() || editing || menu_open {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };

    if let Some(fill) = face.fill {
        super::look::knob_shadow(painter, center, radius, rect.width());
        painter.circle_filled(center, radius, fill);
    }

    // The painted rotation reflects the drag position `t`, so the pointer/
    // arc angle matches what dragging there felt like.
    let editing_now = response.changed() || response.dragged();
    let drawn = match face.shown {
        Some(shown) if !editing_now => shown,
        _ => *value,
    };
    let t = knob_t(drawn, min, max, format);
    let start_angle = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;

    if let Some(accent) = face.ring_accent {
        // Back to front, so each layer stays clean (Bram 2026-10-10): the
        // dark face (above), a thick accent arc for the value just inside
        // the rim, the grey rim drawn over the arc's outer edge, then the
        // white pointer. The arc is a polyline (no native arc primitive in
        // this egui version).
        let track_color = ui.visuals().text_color();
        const ARC_WIDTH: f32 = 2.5;
        let arc_radius = radius - ARC_WIDTH / 2.0;

        let (arc_start_angle, end_angle) = arc_angles(start_angle, sweep, t, face.centered);
        // Centered mode collapses to a zero-length arc exactly at the
        // range's own midpoint (t == 0.5): nothing is painted then. A knob
        // that writes its value in its centre is read by that, not by an arc.
        if !face.value_in_centre && (!face.centered || (t - 0.5).abs() > f32::EPSILON) {
            const ARC_SEGMENTS: usize = 24;
            let arc_points: Vec<egui::Pos2> = (0..=ARC_SEGMENTS)
                .map(|i| {
                    let a = arc_start_angle
                        + (end_angle - arc_start_angle) * (i as f32 / ARC_SEGMENTS as f32);
                    center + egui::vec2(a.cos(), a.sin()) * arc_radius
                })
                .collect();
            super::look::arc_glow(painter, rect.width(), &arc_points, accent);
            painter.add(egui::Shape::line(
                arc_points,
                egui::Stroke::new(ARC_WIDTH, accent),
            ));
        }
        painter.circle_stroke(
            center,
            radius,
            egui::Stroke::new(crate::theme::BORDER_WIDTH, track_color),
        );

        // A thin white pointer line at the value's own current angle --
        // always drawn, even when the accent arc itself is empty
        // (centered mode exactly at its own midpoint), since seeing
        // exactly where a knob sits matters most exactly when there's
        // no arc to show it. Requested live: "I have trouble reading
        // the value of the buttons since we removed the white line."
        let pointer_dir = egui::vec2(end_angle.cos(), end_angle.sin());
        let pointer_from = if face.value_in_centre {
            POINTER_CLEAR_OF_VALUE
        } else {
            0.0
        };
        painter.line_segment(
            [
                center + pointer_dir * radius * pointer_from,
                center + pointer_dir * radius * 0.85,
            ],
            egui::Stroke::new(1.5_f32, egui::Color32::WHITE), // line, not a border: the pointer
        );
    } else {
        painter.circle_stroke(
            center,
            radius,
            egui::Stroke::new(theme::BORDER_WIDTH, color),
        );
        let angle = start_angle + t * sweep;
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [center, center + dir * radius * 0.85],
            egui::Stroke::new(2.0_f32, color), // line, not a border: the pointer
        );
    }

    if face.value_in_centre {
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            format.display(drawn),
            crate::fonts::small_font(),
            centre_value_color(ui, &response),
        );
    }

    response
}

/// A centre value's colour, as a dropdown's label: the darker grey while the knob is inactive,
/// a brighter one while it can be turned, near white under the pointer or a drag.
fn centre_value_color(ui: &egui::Ui, response: &egui::Response) -> egui::Color32 {
    if takes_raw_input(ui) {
        ui.style().interact(response).text_color()
    } else {
        ui.visuals().weak_text_color()
    }
}

/// Where a pointer starts, as a fraction of the radius, when the value is written in the
/// knob's centre: the pointer stays a tick at the rim and the digits are not crossed.
const POINTER_CLEAR_OF_VALUE: f32 = 0.7;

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

/// The indices of `ADSR_PARAM_NAMES` in `controls`, in that order, for
/// `draw_adsr_knob_cluster`; `None` unless all eight are there (nothing
/// drawn rather than a partial cluster).
pub(crate) fn adsr_indices(controls: &[effects::EffectControl]) -> Option<Vec<usize>> {
    ADSR_PARAM_NAMES
        .iter()
        .map(|want| controls.iter().position(|c| c.has_name(want)))
        .collect()
}

/// The format `draw_adsr_knob_cluster` draws slot `slot` (an index into
/// `ADSR_PARAM_NAMES`) with, where it isn't linear: the four time knobs.
pub(crate) fn adsr_cluster_format(slot: usize) -> Option<KnobFormat> {
    matches!(slot, 0 | 2 | 3 | 6).then_some(KnobFormat::SecondsFromMs)
}

/// Which words `draw_adsr_knob_cluster` labels its slots with: `Full` for the Sampler, `Short`
/// (lower case, like every non-heading label there) for the Triadic Synth's Osc rows, the Drum
/// Kit and the Groovebox.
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
            AdsrLabels::Short => ["atk", "hold", "dec", "sus", "rel"],
        }
    }
}

/// The gap between `draw_adsr_knob_cluster`'s knob columns, for a row of
/// labelled knobs meant to line up with it.
pub(crate) const ADSR_KNOB_SPACING: f32 = 3.0;

/// Where `draw_adsr_knob_cluster` puts its knobs.
#[derive(Clone, Copy)]
pub(crate) enum AdsrLayout {
    /// One line: Attack, Hold (its index into `controls`), Decay, Sustain, Release.
    Row { hold: usize },
    /// One line without Hold: Attack, Decay, Sustain, Release.
    NoHold,
}

/// The seven stage indices (not Hold) of `adsr_indices`' eight, in order, and Hold's own.
pub(crate) fn split_hold(all: &[usize]) -> ([usize; 7], usize) {
    let stages = [all[0], all[1], all[3], all[4], all[5], all[6], all[7]];
    (stages, all[2])
}

/// Attack, Hold, Decay, Sustain, Release as labeled knobs, packed tight
/// (not `ui.columns`, which stretched across the whole panel). Attack,
/// Decay and Release carry a nested tension knob; Hold and Sustain are
/// flat stages with nothing to shape. `stages` point into
/// `controls`: Attack, Attack Tension, Decay, Decay Tension, Sustain,
/// Release, Release Tension.
pub(crate) fn draw_adsr_knob_cluster(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    stages: &[usize; 7],
    layout: AdsrLayout,
    salt: usize,
    labels: AdsrLabels,
    width_factor: f32,
) {
    let words = labels.words();
    let control = |slot: usize| &controls[stages[slot]];
    let time =
        |ui: &mut egui::Ui, word: &str, key: &'static str, tkey: &'static str, slot, tension| {
            let name = ["Attack Tension", "Decay Tension", "Release Tension"][tension];
            nested_knob_control(
                ui,
                word,
                (salt, key),
                control(slot),
                name,
                (salt, tkey),
                control(slot + 1),
                KnobSize::S,
                tension == 0,
                width_factor,
            );
        };
    let attack = |ui: &mut egui::Ui| time(ui, words[0], "atk", "atten", 0, 0);
    let decay = |ui: &mut egui::Ui| time(ui, words[2], "dec", "dten", 2, 1);
    let release = |ui: &mut egui::Ui| time(ui, words[4], "rel", "rten", 5, 2);
    let sustain = |ui: &mut egui::Ui| {
        labeled_knob_control_sized(
            ui,
            words[3],
            (salt, "sus"),
            control(4),
            KnobSize::L,
            percent_of_control(control(4)),
            width_factor,
        );
    };
    let line = |ui: &mut egui::Ui, add: &dyn Fn(&mut egui::Ui)| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
            add(ui);
        });
    };
    match layout {
        AdsrLayout::Row { hold } => line(ui, &|ui| {
            attack(ui);
            labeled_knob_control_sized(
                ui,
                words[1],
                (salt, "hold"),
                &controls[hold],
                KnobSize::L,
                KnobFormat::SecondsFromMs,
                width_factor,
            );
            decay(ui);
            sustain(ui);
            release(ui);
        }),
        AdsrLayout::NoHold => line(ui, &|ui| {
            attack(ui);
            decay(ui);
            sustain(ui);
            release(ui);
        }),
    }
}

/// `KnobFormat::Percent` referenced to `control`'s own max, for a param
/// stored `0.0..=1.0` or `-1.0..=1.0`.
pub(crate) fn percent_of_control(control: &effects::EffectControl) -> KnobFormat {
    KnobFormat::Percent {
        hundred_percent_at: control.max(),
    }
}

/// The full name behind a short control label the DAW uses ("cut",
/// "res", "FM", ...), shown on hover; `None` for a label that is already
/// a full word. Case-insensitive.
pub(crate) fn full_name(label: &str) -> Option<&'static str> {
    let key = match label.to_ascii_lowercase().as_str() {
        "atk" => "knob.name.atk",
        "dec" => "knob.name.dec",
        "sus" => "knob.name.sus",
        "rel" => "knob.name.rel",
        "cut" => "knob.name.cut",
        "res" => "knob.name.res",
        "key" => "knob.name.key",
        "step" => "knob.name.step",
        "fine" => "knob.name.fine",
        "lvl" => "knob.name.lvl",
        "freq" => "knob.name.freq",
        "fm" => "knob.name.fm",
        "am" => "knob.name.am",
        "rm" => "knob.name.rm",
        "lp" => "knob.name.lp",
        "hp" => "knob.name.hp",
        "bp" => "knob.name.bp",
        "lfo" => "knob.name.lfo",
        _ => return None,
    };
    Some(texts::text(key))
}

/// `response` with `label`'s full name as hover text when `label` is an
/// abbreviation ([`full_name`]).
pub(crate) fn with_full_name(response: egui::Response, label: &str) -> egui::Response {
    match full_name(label) {
        Some(full) => response.on_hover_text(full),
        None => response,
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
) -> egui::Response {
    let response = knob_column(ui, label, size.px() * width_factor, |ui| {
        knob_control_ui(ui, egui::Id::new(salt), control, size, format)
    });
    with_full_name(response, label)
}

/// A column `width` wide with `label` centred on top and `add` (a knob,
/// and whatever goes under it) centred below; returns what `add` does.
/// `vertical_centered` centres within `available_rect_before_wrap` unless
/// handed an explicit frame, and egui's placer then reports the whole
/// frame as used, which inflated an unbounded pane to the full window:
/// this reserves an explicit column first.
pub(crate) fn knob_column<R>(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let desired = egui::vec2(width, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        if !label.is_empty() {
            ui.label(label);
        }
        add(ui)
    })
    .inner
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
    label_and_right_knobs(ui, label, None, |ui| {
        let resp = knob_control_ui(ui, egui::Id::new(salt), control, size, format);
        if label.is_empty() {
            resp.on_hover_text(texts::text("knob.amount"));
        }
    });
}

/// The "label ... knobs" row the right-aligned knobs share: `label` on
/// the left (`label_hover` on hover; an empty label reserves no space, so
/// the knobs don't shift) and `add_knobs` flush right, drawn right to
/// left. It takes the whole available width, so it belongs in a
/// width-bounded pane (`StyleGuideAndTips.md` section 1); `label_knob_
/// row` is the self-bounding single-knob form.
pub(crate) fn label_and_right_knobs(
    ui: &mut egui::Ui,
    label: &str,
    label_hover: Option<&str>,
    add_knobs: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        if !label.is_empty() {
            let response = ui.label(label);
            if let Some(hover) = label_hover {
                response.on_hover_text(hover);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_knobs);
    });
}

/// The one Warmth knob for a plugin built on `crates/warmth`: a
/// `right_aligned_knob` row labelled "warmth", shown as 0-100 % of the
/// control's own range (whatever range the plugin stores it in), with
/// the `warmth` text on hover. Every instrument that adds the stage calls this,
/// so they all read and behave the same.
pub(crate) fn warmth_knob(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
) {
    label_and_right_knobs(ui, "warmth", Some(texts::text("warmth")), |ui| {
        let format = percent_of_control(control);
        knob_control_ui(ui, egui::Id::new(salt), control, size, format)
            .on_hover_text(texts::text("warmth"));
    });
}

/// A labeled time-stage knob with a tension knob nested on top (see
/// `nested_knob_ui`). `reverse_inner` mirrors the tension value around
/// its range's middle, used for Attack whose scale ran the wrong way.
#[allow(clippy::too_many_arguments)]
pub(super) fn nested_knob_control(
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
        let (outer_resp, inner_resp) = nested_knob_ui_shown(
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
            true,
            (
                Some(heard_shown(ui, outer_control)),
                Some(mirror(heard_shown(ui, inner_control))),
            ),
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
        outer_resp.on_hover_text(full_name(outer_label).unwrap_or(outer_label));
        inner_resp.on_hover_text(inner_label);
    });
}

#[cfg(test)]
mod width_ballooning_regression_probe {
    use super::*;
    use crate::InstrumentHandle;
    use std::path::PathBuf;
    use std::sync::Mutex;

    fn synthetic_adsr_handle() -> Arc<InstrumentHandle> {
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
        Arc::new(InstrumentHandle {
            source: crate::plugin_source::PluginSource::Clap {
                path: PathBuf::new(),
                plugin_id: "probe".to_string(),
            },
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
            bar: Default::default(),
        })
    }

    /// `labeled_knob_control_sized` used to center inside an unbounded frame,
    /// so egui's placer reported the container's full width and stretched
    /// TriadicSynth's content-sized Osc cards and window. Fixed by
    /// reserving an explicit column first.
    #[test]
    fn adsr_cluster_does_not_balloon_in_an_ultra_wide_container() {
        let handle = synthetic_adsr_handle();
        let ctx = crate::fonts::context();
        let (stages, hold) = split_hold(&(0..8).collect::<Vec<usize>>());
        let mut width = 0.0_f32;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            // A huge central panel: the unbounded width an Osc card hands down.
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| {
                        draw_adsr_knob_cluster(
                            ui,
                            &handle.controls,
                            &stages,
                            AdsrLayout::Row { hold },
                            1,
                            AdsrLabels::Short,
                            1.0,
                        );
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
/// frame ballooned to the full window (see `knob_column`).
/// `centered`: `true` for the bipolar knobs (Pan, Step/Coarse, Fine) —
/// the bipolar knob primitive (`pan_knob_control_ui`), empty exactly at
/// their own default (each is symmetric around 0) and growing outward
/// toward either extreme; Lvl alone keeps the ordinary sweep-from-one-
/// end `knob_control_ui`, since its own range (0..1) isn't bipolar.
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
            let response = if centered {
                pan_knob_control_ui(ui, egui::Id::new(salt), control, size, format)
            } else {
                knob_control_ui(ui, egui::Id::new(salt), control, size, format)
            };
            with_full_name(response, label);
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
/// A level in dB with `decimals` decimals.
pub(crate) const fn db_format(decimals: usize) -> KnobFormat {
    KnobFormat::Raw {
        decimals,
        suffix: " dB",
    }
}
/// A time in ms with `decimals` decimals.
pub(crate) const fn ms_format(decimals: usize) -> KnobFormat {
    KnobFormat::Raw {
        decimals,
        suffix: " ms",
    }
}
/// A time in ms for a knob that wants fine travel near its low end: the
/// one place that decides the taper. A range starting above 0 travels
/// log (equal travel per ratio), one starting at 0 eases in.
pub(crate) const fn ms_time_format(decimals: usize, min_ms: f32) -> KnobFormat {
    if min_ms > 0.0 {
        KnobFormat::LogRaw {
            decimals,
            suffix: " ms",
        }
    } else {
        KnobFormat::EaseRaw {
            decimals,
            suffix: " ms",
        }
    }
}
/// A whole-number percentage of a param stored in percent.
pub(crate) const PERCENT_FORMAT: KnobFormat = KnobFormat::Raw {
    decimals: 0,
    suffix: "%",
};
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
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let ctx = crate::fonts::context();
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
            phase: egui::TouchPhase::Move,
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
        assert!(value < 0.5, "the knob took the wheel");
        assert_eq!(offset, 0.0, "the list stayed put");
        // A system that flips the wheel: the same event turns the knob up.
        crate::platform::os::NATURAL_FOR_TEST.set(true);
        let (value, _) = wheel_at(|_, knob| knob.center());
        crate::platform::os::NATURAL_FOR_TEST.set(false);
        assert!(value > 0.5, "up is more: {value}");
    }

    #[test]
    fn wheel_beside_the_knobs_scrolls_the_hidden_bar_list() {
        let (value, offset) = wheel_at(|label, _| label.center());
        assert_eq!(value, 0.5, "no knob touched");
        assert!(offset > 0.0, "the list scrolled with its bar hidden");
    }
}

#[cfg(test)]
mod full_name_tests {
    /// Every short label the Triadic Synth shows names itself in full;
    /// full words don't.
    #[test]
    fn abbreviations_have_full_names_and_words_do_not() {
        for short in [
            "atk", "dec", "sus", "rel", "cut", "res", "key", "step", "fine", "FM", "AM", "RM",
            "LP", "HP", "BP", "LFO",
        ] {
            assert!(super::full_name(short).is_some(), "{short}");
        }
        for word in ["level", "pan", "hold", "voices", "detune", "width", "Off"] {
            assert_eq!(super::full_name(word), None, "{word}");
        }
    }
}

#[cfg(test)]
mod ring_layer_tests {
    use super::*;

    /// A plugin knob paints back to front: the dark face, the accent arc
    /// inside the rim, the grey rim over it, the white pointer last.
    #[test]
    fn the_rim_is_painted_over_the_arc_and_the_pointer_last() {
        let control = effects::EffectControl::new(
            "Amount".into(),
            std::sync::Arc::new(crate::atomic_value::AtomicF32::new(0.7)),
            0.0,
            1.0,
            0.7,
        );
        let ctx = crate::fonts::context();
        let accent = egui::Color32::from_rgb(0, 180, 160);
        let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.visuals_mut().selection.bg_fill = accent;
                knob_control_ui(
                    ui,
                    egui::Id::new("k"),
                    &control,
                    KnobSize::L,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: "",
                    },
                );
            });
        });
        let shapes: Vec<egui::Shape> = output.shapes.into_iter().map(|c| c.shape).collect();
        let arc = shapes
            .iter()
            .position(|s| matches!(s, egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(accent)))
            .expect("the accent arc");
        let rim = shapes
            .iter()
            .position(|s| matches!(s, egui::Shape::Circle(c) if c.stroke.width > 0.0))
            .expect("the rim");
        let pointer = shapes
            .iter()
            .position(|s| matches!(s, egui::Shape::LineSegment { stroke, .. } if stroke.color == egui::Color32::WHITE))
            .expect("the pointer");
        assert!(
            arc < rim && rim < pointer,
            "arc {arc}, rim {rim}, pointer {pointer}"
        );
    }
}

#[cfg(test)]
mod nested_right_click_tests {
    use super::*;

    /// Draws one nested knob pair at a fixed spot and returns the two
    /// knobs' rects.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (egui::Rect, egui::Rect) {
        frame_with(ctx, events, egui::Modifiers::NONE)
    }

    fn frame_with(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> (egui::Rect, egui::Rect) {
        let input = egui::RawInput {
            modifiers,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            events,
            ..Default::default()
        };
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let (mut outer, mut inner) = (0.5, 0.5);
                let (o, i) = nested_knob_ui(
                    ui,
                    egui::Id::new("outer"),
                    &mut outer,
                    0.0,
                    1.0,
                    KnobSize::L,
                    0.5,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: "",
                    },
                    egui::Id::new("inner"),
                    &mut inner,
                    0.0,
                    1.0,
                    KnobSize::S,
                    0.5,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: "",
                    },
                    egui::Color32::RED,
                    true,
                );
                rects = (o.rect, i.rect);
            });
        });
        rects
    }

    fn flag(ctx: &egui::Context, id: &str, which: &str) -> bool {
        ctx.memory(|m| {
            m.data
                .get_temp(egui::Id::new(id).with(which))
                .unwrap_or(false)
        })
    }

    fn menu_open(ctx: &egui::Context, id: &str) -> bool {
        flag(ctx, id, "menu")
    }

    fn editing(ctx: &egui::Context, id: &str) -> bool {
        flag(ctx, id, "editing")
    }

    fn left_click(ctx: &egui::Context, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, vec![button(true)]);
        frame(ctx, vec![button(false)]);
        frame(ctx, vec![]);
    }

    /// Where the menu entry starting with `text` was painted last frame
    /// (a point just inside its label).
    fn menu_entry_pos(ctx: &egui::Context, text: &str) -> egui::Pos2 {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text().starts_with(text) => {
                    Some(t.pos + egui::vec2(4.0, 4.0))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let (mut outer, mut inner) = (0.5, 0.5);
                let raw = KnobFormat::Raw {
                    decimals: 2,
                    suffix: "",
                };
                nested_knob_ui(
                    ui,
                    egui::Id::new("outer"),
                    &mut outer,
                    0.0,
                    1.0,
                    KnobSize::L,
                    0.5,
                    raw,
                    egui::Id::new("inner"),
                    &mut inner,
                    0.0,
                    1.0,
                    KnobSize::S,
                    0.5,
                    raw,
                    egui::Color32::RED,
                    true,
                );
            });
        });
        output
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, text))
            .unwrap_or_else(|| panic!("{text:?} was drawn"))
    }

    fn right_click(ctx: &egui::Context, pos: egui::Pos2) {
        right_click_with(ctx, pos, egui::Modifiers::NONE);
    }

    /// The gesture that opens the menu.
    fn shift_right_click(ctx: &egui::Context, pos: egui::Pos2) {
        right_click_with(ctx, pos, egui::Modifiers::SHIFT);
    }

    fn right_click_with(ctx: &egui::Context, pos: egui::Pos2, modifiers: egui::Modifiers) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers,
        };
        frame_with(ctx, vec![egui::Event::PointerMoved(pos)], modifiers);
        frame_with(ctx, vec![button(true)], modifiers);
        frame_with(ctx, vec![button(false)], modifiers);
        frame_with(ctx, vec![], modifiers);
    }

    /// A right-click on the inner (tension) knob opens only its menu; one
    /// on the outer knob's ring, outside the inner one, opens only the
    /// outer menu.
    #[test]
    fn a_right_click_on_the_inner_knob_opens_only_its_menu() {
        let ctx = crate::fonts::context();
        let (outer, inner) = frame(&ctx, vec![]);
        assert!(outer.contains_rect(inner));
        shift_right_click(&ctx, inner.center());
        assert!(menu_open(&ctx, "inner"));
        assert!(!menu_open(&ctx, "outer"));
        assert!(!editing(&ctx, "inner"), "the box waits for the menu's pick");

        let ctx = crate::fonts::context();
        let (outer, inner) = frame(&ctx, vec![]);
        let ring = egui::pos2(outer.center().x, (outer.top() + inner.top()) / 2.0);
        shift_right_click(&ctx, ring);
        assert!(menu_open(&ctx, "outer"));
        assert!(!menu_open(&ctx, "inner"));
    }

    /// A plain right-click opens the value box at once, with no menu.
    #[test]
    fn a_plain_right_click_on_a_knob_opens_the_value_box() {
        let ctx = crate::fonts::context();
        let (_, inner) = frame(&ctx, vec![]);
        right_click(&ctx, inner.center());
        assert!(editing(&ctx, "inner"));
        assert!(!menu_open(&ctx, "inner"));
    }

    /// The menu's "Type value" opens the value box and closes the menu;
    /// "Link to the last moved hardware knob" leaves the request the Top menu reads;
    /// a press elsewhere closes the menu with nothing picked.
    #[test]
    fn the_knob_menu_types_links_and_closes() {
        let ctx = crate::fonts::context();
        let (_, inner) = frame(&ctx, vec![]);
        shift_right_click(&ctx, inner.center());
        assert!(menu_open(&ctx, "inner"));
        left_click(&ctx, menu_entry_pos(&ctx, "Type value"));
        assert!(!menu_open(&ctx, "inner"));
        assert!(editing(&ctx, "inner"), "Type value opened the box");

        let ctx = crate::fonts::context();
        let (_, inner) = frame(&ctx, vec![]);
        shift_right_click(&ctx, inner.center());
        assert!(!take_knob_link_request(&ctx));
        left_click(&ctx, menu_entry_pos(&ctx, "Link to the last moved"));
        assert!(!menu_open(&ctx, "inner"));
        frame(&ctx, vec![]);
        assert!(take_knob_link_request(&ctx), "the link was asked for");
        assert!(!take_knob_link_request(&ctx), "asked once");

        let ctx = crate::fonts::context();
        let (outer, inner) = frame(&ctx, vec![]);
        shift_right_click(&ctx, inner.center());
        left_click(&ctx, egui::pos2(outer.right() + 40.0, outer.top()));
        assert!(!menu_open(&ctx, "inner"));
        assert!(!editing(&ctx, "inner"));
    }
}

#[cfg(test)]
mod centre_value_tests {
    use super::*;

    type Texts = Vec<(String, egui::Pos2, f32, egui::Color32)>;

    /// How the test knob is drawn: with its value in the centre or not, inactive or not, with
    /// the pointer over it or not.
    #[derive(Clone, Copy, Default)]
    struct Setup {
        centre: bool,
        inactive: bool,
        hovered: bool,
    }

    const ACCENT: egui::Color32 = egui::Color32::RED;

    /// An M knob at 16 (0..64), drawn twice (the second frame with the pointer on it when
    /// `hovered`); returns its rect, the texts drawn with their centres, font size and colour,
    /// and whether anything was stroked in the accent (the arc).
    fn draw_with(setup: Setup) -> (egui::Rect, Texts, bool) {
        let ctx = crate::fonts::context();
        let mut rect = egui::Rect::NOTHING;
        let mut value = 16.0_f32;
        let mut frame = |events: Vec<egui::Event>, rect: &mut egui::Rect| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let state = if setup.inactive {
                        WidgetState::Inactive
                    } else {
                        WidgetState::Active
                    };
                    widget_state_scope(ui, state, |ui| {
                        let face = KnobFace {
                            fill: Some(egui::Color32::BLACK),
                            ring_accent: Some(ACCENT),
                            value_in_centre: setup.centre,
                            ..KnobFace::default()
                        };
                        *rect = knob_ui_face(
                            ui,
                            egui::Id::new("centre_value"),
                            &mut value,
                            0.0,
                            64.0,
                            KnobSize::M,
                            1.0,
                            KnobFormat::Raw {
                                decimals: 0,
                                suffix: "",
                            },
                            face,
                        )
                        .rect;
                    });
                },
            )
        };
        let first = frame(Vec::new(), &mut rect);
        let full = if setup.hovered {
            frame(vec![egui::Event::PointerMoved(rect.center())], &mut rect)
        } else {
            first
        };
        let texts = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()).center(),
                    t.galley.job.sections[0].format.font_id.size,
                    t.galley.job.sections[0].format.color,
                )),
                _ => None,
            })
            .collect();
        let arc = full.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Path(p) => p.stroke.color == egui::epaint::ColorMode::Solid(ACCENT),
            _ => false,
        });
        (rect, texts, arc)
    }

    fn draw(centre: bool) -> (egui::Rect, Texts) {
        let (rect, texts, _) = draw_with(Setup {
            centre,
            ..Setup::default()
        });
        (rect, texts)
    }

    fn visuals() -> egui::Visuals {
        crate::fonts::context().global_style().visuals.clone()
    }

    fn centre_colour(setup: Setup) -> egui::Color32 {
        let (_, texts, _) = draw_with(setup);
        let [(_, _, _, color)] = texts.as_slice() else {
            panic!("one text expected: {texts:?}");
        };
        *color
    }

    #[test]
    fn a_centre_value_knob_draws_no_arc_and_a_plain_one_does() {
        let (_, _, plain_arc) = draw_with(Setup::default());
        assert!(plain_arc, "the plain knob shows its value as an arc");
        let (_, _, centre_arc) = draw_with(Setup {
            centre: true,
            ..Setup::default()
        });
        assert!(!centre_arc, "the centre value replaces the arc");
    }

    #[test]
    fn a_centre_value_is_dark_grey_inactive_brighter_active_and_near_white_hovered() {
        let v = visuals();
        let active = centre_colour(Setup {
            centre: true,
            ..Setup::default()
        });
        let hovered = centre_colour(Setup {
            centre: true,
            hovered: true,
            ..Setup::default()
        });
        let inactive = centre_colour(Setup {
            centre: true,
            inactive: true,
            ..Setup::default()
        });
        assert_eq!(
            active,
            v.widgets.inactive.text_color(),
            "as a dropdown's label"
        );
        assert_eq!(
            hovered,
            v.widgets.hovered.text_color(),
            "as a hovered dropdown's label"
        );
        assert_ne!(active, hovered);
        let mut dimmed = v.clone();
        apply_inactive_visuals(&mut dimmed);
        assert_eq!(inactive, dimmed.weak_text_color(), "the darker grey");
        let lum = |c: egui::Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        assert!(lum(inactive) < lum(active) && lum(active) < lum(hovered));
    }

    #[test]
    fn a_centre_value_knob_paints_its_formatted_value_centred_in_the_small_size() {
        let (rect, texts) = draw(true);
        let [(text, centre, size, color)] = texts.as_slice() else {
            panic!("one text expected: {texts:?}");
        };
        assert_eq!(text, "16");
        assert!(
            (*centre - rect.center()).length() < 0.5,
            "{centre:?} vs {rect:?}"
        );
        assert_eq!(*size, crate::fonts::SMALL_FONT_SIZE);
        assert_eq!(*color, visuals().widgets.inactive.text_color());
    }

    #[test]
    fn the_knob_keeps_its_size_and_hit_area_with_a_centre_value() {
        let (plain, texts) = draw(false);
        assert!(texts.is_empty(), "a plain knob writes no text: {texts:?}");
        let (centre, _) = draw(true);
        assert_eq!(plain, centre);
        assert_eq!(
            centre.size(),
            egui::vec2(KnobSize::M.px(), KnobSize::M.px())
        );
    }
}
