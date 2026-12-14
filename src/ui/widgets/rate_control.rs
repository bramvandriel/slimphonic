//! The rate knob a tempo-synced effect or generator shares: one knob that
//! picks a note division while synced and a free value (ms, Hz) while not,
//! with the value it shows under it. Value in, value out: the Delay wraps
//! its two `EffectControl`s around it, the LFO-macher its `LfoRate`.

use super::*;

/// Where the rate stands: the mode, the synced division's index into
/// [`RateSpec::labels`], and the free value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RateState {
    pub(crate) synced: bool,
    pub(crate) division: usize,
    pub(crate) free: f32,
}

/// Where a rate knob writes its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RateReadout {
    /// The small value line under the knob.
    Under,
    /// Nowhere: the knob shows its value only while dragged or scrolled, as any knob does.
    None,
    /// In the knob's centre: the division's label, or the free number without its unit.
    Centre,
}

/// What a rate knob offers: the divisions it steps through, the free
/// range and how the free value is shown.
pub(crate) struct RateSpec {
    pub(crate) labels: &'static [&'static str],
    pub(crate) division_default: usize,
    pub(crate) free_min: f32,
    pub(crate) free_max: f32,
    pub(crate) free_default: f32,
    pub(crate) free_format: KnobFormat,
    /// The small readout under the knob while free ("350 ms").
    pub(crate) free_readout: fn(f32) -> String,
    pub(crate) size: KnobSize,
    /// The label-and-knob column's width.
    pub(crate) column_width: f32,
    pub(crate) readout: RateReadout,
    /// The knob drives a parameter (`KnobFace::parameter`): the Delay's Time, the Triadic
    /// Synth's LFO rate; not the LFO-macher's Rate, a clip setting.
    pub(crate) parameter: bool,
}

/// What a frame of [`rate_control`] left: the knob's response (a caller
/// reads `changed`, `drag_started`, `drag_stopped` off it) and the state
/// after the knob, the division already floored to a whole step.
pub(crate) struct RateOutput {
    pub(crate) response: egui::Response,
    pub(crate) state: RateState,
}

/// A column of `label`, the rate knob and its readout. In synced mode the
/// knob turns continuously over the divisions while the state gets whole
/// steps (its raw position lives in `ui.memory` under `id`, lesson 4 of
/// `docs/ui-lessons.md`); in free mode it edits the free value.
pub(crate) fn rate_control(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    state: RateState,
    spec: &RateSpec,
) -> RateOutput {
    rate_control_shown(ui, id, label, state, None, spec)
}

/// The rate a parameter-backed control draws: the heard division while synced, the heard free
/// value while not (`heard_shown`, which keeps the knob repainting while a lane moves it).
pub(crate) fn heard_rate_state(
    ui: &egui::Ui,
    synced: bool,
    division: &effects::EffectControl,
    free: &effects::EffectControl,
) -> RateState {
    let (division_now, free_now) = if synced {
        (heard_shown(ui, division), free.value.get())
    } else {
        (division.value.get(), heard_shown(ui, free))
    };
    RateState {
        synced,
        division: division_now.max(0.0) as usize,
        free: free_now,
    }
}

/// A knob stepping through `labels` (a note division, a grid division): value in, value out,
/// its raw position kept in `ui.memory` under `id` so a drag glides (lesson 4 of
/// `docs/ui-lessons.md`). The state gets whole steps, the labels show on hover and drag.
pub(crate) fn division_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    division: usize,
    labels: &'static [&'static str],
    default: usize,
    size: KnobSize,
    face: KnobFace,
) -> (egui::Response, usize) {
    let last = labels.len().saturating_sub(1) as f32;
    let (response, division) =
        stepped_knob_value(ui, id, division as f32, 0.0, last, |ui, raw, min, top| {
            knob_ui_face(
                ui,
                id,
                raw,
                min,
                top,
                size,
                stepped_raw_for(default as f32),
                KnobFormat::StepLabels(labels),
                face,
            )
        });
    (response, division as usize)
}

/// `rate_control` drawing `shown` (a heard state, `heard_rate_state`) instead of `state`;
/// edits still start from `state`.
pub(crate) fn rate_control_shown(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    state: RateState,
    shown: Option<RateState>,
    spec: &RateSpec,
) -> RateOutput {
    knob_column(ui, label, spec.column_width, |ui| {
        let face = KnobFace {
            fill: PLUGIN_KNOB_FILL,
            ring_accent: Some(ui.visuals().selection.bg_fill),
            parameter: spec.parameter,
            value_in_centre: spec.readout == RateReadout::Centre,
            ..KnobFace::default()
        };
        let mut out = state;
        let response = if state.synced {
            let last = spec.labels.len().saturating_sub(1);
            let face = KnobFace {
                shown: shown.map(|s| stepped_raw_for(s.division.min(last) as f32)),
                ..face
            };
            let (response, division) = division_knob(
                ui,
                id,
                state.division,
                spec.labels,
                spec.division_default,
                spec.size,
                face,
            );
            out.division = division;
            // The readout follows the knob: the heard division unless the knob is being edited.
            let read = match shown {
                Some(s) if !response.changed() && !response.dragged() => s.division,
                _ => out.division,
            };
            let read = read.min(spec.labels.len().saturating_sub(1));
            if spec.readout == RateReadout::Under {
                ui.label(egui::RichText::new(spec.labels[read]).small());
            }
            response
        } else {
            let mut free = state.free;
            let face = KnobFace {
                shown: shown.map(|s| s.free),
                ..face
            };
            let response = knob_ui_face(
                ui,
                id,
                &mut free,
                spec.free_min,
                spec.free_max,
                spec.size,
                spec.free_default,
                if face.value_in_centre {
                    spec.free_format.unitless()
                } else {
                    spec.free_format
                },
                face,
            );
            out.free = free;
            let read = match shown {
                Some(s) if !response.changed() && !response.dragged() => s.free,
                _ => out.free,
            };
            if spec.readout == RateReadout::Under {
                ui.label(egui::RichText::new((spec.free_readout)(read)).small());
            }
            response
        };
        RateOutput {
            response,
            state: out,
        }
    })
}

/// The two pills ahead of a rate knob: Free (the knob is a plain rate) or Sync (the knob steps
/// note divisions).
pub(crate) const SYNC_LABELS: [&str; 2] = ["Free", "Sync"];

/// A large knob's column: wide enough for its widest readout ("2000 ms", "20.0 kHz").
pub(crate) const L_KNOB_COLUMN_FACTOR: f32 = 1.8;

pub(crate) fn l_knob_column_width() -> f32 {
    KnobSize::L.px() * L_KNOB_COLUMN_FACTOR
}

/// A large knob under its label for the control named `param` (none when `c` has no such
/// control), hover text `help`.
pub(crate) fn large_param_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    param: &str,
    salt: impl std::hash::Hash,
    format: KnobFormat,
    help: &str,
) {
    large_param_knob_in(ui, c, param, salt, format, help, l_knob_column_width());
}

/// `large_param_knob` in a column `column` wide (a label wider than the usual column needs it).
pub(crate) fn large_param_knob_in(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    param: &str,
    salt: impl std::hash::Hash,
    format: KnobFormat,
    help: &str,
    column: f32,
) {
    if let Some(ctrl) = effects::find_control(c, param) {
        let factor = column / KnobSize::L.px();
        labeled_knob_control_sized(ui, param, salt, ctrl, KnobSize::L, format, factor)
            .on_hover_text(crate::texts::text(help));
    }
}

/// A small frequency knob's column: fits "High Cut" and its "20.0 kHz" readout.
const CUT_KNOB_WIDTH_FACTOR: f32 = 3.7;

pub(crate) fn cut_knob_column_width() -> f32 {
    KnobSize::S.px() * CUT_KNOB_WIDTH_FACTOR
}

/// One cut (filter frequency) knob, small, its `label` above.
pub(crate) fn cut_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
) -> egui::Response {
    labeled_knob_control_sized(
        ui,
        label,
        salt,
        control,
        KnobSize::S,
        KnobFormat::Frequency,
        CUT_KNOB_WIDTH_FACTOR,
    )
}

/// The Free/Sync pills over `sync`, together `span` wide (the knob columns below them) and
/// never narrower than the labels need.
pub(crate) fn sync_pills(ui: &mut egui::Ui, sync: &effects::EffectControl, span: f32) {
    let width = ((span - PILL_SPACING) / 2.0).max(pill_width_tight(ui, &SYNC_LABELS));
    control_pill_row(ui, sync, &indexed_pills(&SYNC_LABELS), width, PILL_SPACING);
}

/// What a parameter-backed rate knob shows besides its two controls.
pub(crate) struct ParamRateLook {
    pub(crate) labels: &'static [&'static str],
    pub(crate) free_format: KnobFormat,
    pub(crate) free_readout: fn(f32) -> String,
    pub(crate) size: KnobSize,
    pub(crate) column_width: f32,
    pub(crate) readout: RateReadout,
}

/// A rate knob over two `EffectControl`s: the free one while `synced` is off, the stepped
/// division one while on, each committed the way `knob_control_ui` commits (latch, taper, link
/// marker). The knob's continuous raw position lives in `ui.memory()` (lesson 4 of
/// `docs/ui-lessons.md`).
pub(crate) fn param_rate_control(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    label: &str,
    free_control: &effects::EffectControl,
    division_control: &effects::EffectControl,
    synced: bool,
    look: &ParamRateLook,
) -> egui::Response {
    let spec = RateSpec {
        labels: look.labels,
        division_default: division_control.default() as usize,
        free_min: free_control.min(),
        free_max: free_control.max(),
        free_default: free_control.default(),
        free_format: look.free_format,
        free_readout: look.free_readout,
        size: look.size,
        column_width: look.column_width,
        readout: look.readout,
        parameter: true,
    };
    let before = RateState {
        synced,
        division: division_control.value.get() as usize,
        free: free_control.value.get(),
    };
    let active = if synced {
        (division_control, KnobFormat::StepLabels(look.labels))
    } else {
        (free_control, look.free_format)
    };
    declare_knob_taper(active.0, active.1);
    let shown = heard_rate_state(ui, synced, division_control, free_control);
    let out = rate_control_shown(ui, egui::Id::new(salt), label, before, Some(shown), &spec);
    let (control, was, now) = if synced {
        // The control's own value, not `before.division`: a fractional one (a project load) is
        // floored and written back plainly.
        (
            division_control,
            division_control.value.get(),
            out.state.division as f32,
        )
    } else {
        (free_control, before.free, out.state.free)
    };
    commit_control_edit(control, &out.response, was, now);
    draw_link_marker(
        ui,
        &out.response,
        control,
        Some(ui.visuals().selection.bg_fill),
    );
    out.response
}

#[cfg(test)]
mod tests {
    use super::*;

    const LABELS: [&str; 4] = ["1/4", "1/8", "1/16", "1/32"];

    fn spec() -> RateSpec {
        RateSpec {
            labels: &LABELS,
            division_default: 1,
            free_min: 1.0,
            free_max: 100.0,
            free_default: 10.0,
            free_format: KnobFormat::Raw {
                decimals: 0,
                suffix: " ms",
            },
            free_readout: |v| format!("{v:.0} ms"),
            size: KnobSize::L,
            column_width: 60.0,
            readout: RateReadout::Under,
            parameter: false,
        }
    }

    fn frame(ctx: &egui::Context, state: RateState) -> RateOutput {
        let mut out = None;
        let _ = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                out = Some(rate_control(
                    ui,
                    egui::Id::new("rate"),
                    "Rate",
                    state,
                    &spec(),
                ));
            });
        });
        out.unwrap()
    }

    #[test]
    fn a_synced_rate_keeps_its_raw_position_and_returns_a_whole_division() {
        let ctx = crate::fonts::context();
        let raw_id = egui::Id::new("rate").with("stepped_raw");
        ctx.memory_mut(|m| m.data.insert_temp(raw_id, 2.5_f32));
        let state = RateState {
            synced: true,
            division: 2,
            free: 10.0,
        };
        let out = frame(&ctx, state);
        assert_eq!(out.state, state);
        let raw: f32 = ctx.memory(|m| m.data.get_temp(raw_id)).unwrap();
        assert_eq!(raw, 2.5, "the knob's own position must not be rounded away");
    }

    #[test]
    fn a_synced_rate_reseeds_its_raw_position_when_the_division_changed_elsewhere() {
        let ctx = crate::fonts::context();
        let raw_id = egui::Id::new("rate").with("stepped_raw");
        ctx.memory_mut(|m| m.data.insert_temp(raw_id, 0.5_f32));
        let out = frame(
            &ctx,
            RateState {
                synced: true,
                division: 3,
                free: 10.0,
            },
        );
        assert_eq!(out.state.division, 3);
        let raw: f32 = ctx.memory(|m| m.data.get_temp(raw_id)).unwrap();
        assert_eq!(raw, 3.5);
    }

    #[test]
    fn a_free_rate_passes_its_value_through_untouched() {
        let ctx = crate::fonts::context();
        let state = RateState {
            synced: false,
            division: 0,
            free: 42.0,
        };
        assert_eq!(frame(&ctx, state).state, state);
    }
}
