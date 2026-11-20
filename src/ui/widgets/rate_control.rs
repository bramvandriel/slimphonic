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
    /// The small value line under the knob; without it the knob shows its
    /// value only while dragged or hovered, as any knob does.
    pub(crate) readout: bool,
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
            ..KnobFace::default()
        };
        let mut out = state;
        let response = if state.synced {
            let last = spec.labels.len().saturating_sub(1) as f32;
            let face = KnobFace {
                shown: shown.map(|s| stepped_raw_for(s.division.min(last as usize) as f32)),
                ..face
            };
            let (response, division) = stepped_knob_value(
                ui,
                id,
                state.division as f32,
                0.0,
                last,
                |ui, raw, min, top| {
                    knob_ui_face(
                        ui,
                        id,
                        raw,
                        min,
                        top,
                        spec.size,
                        stepped_raw_for(spec.division_default as f32),
                        KnobFormat::StepLabels(spec.labels),
                        face,
                    )
                },
            );
            out.division = division as usize;
            // The readout follows the knob: the heard division unless the knob is being edited.
            let read = match shown {
                Some(s) if !response.changed() && !response.dragged() => s.division,
                _ => out.division,
            };
            let read = read.min(spec.labels.len().saturating_sub(1));
            if spec.readout {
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
                spec.free_format,
                face,
            );
            out.free = free;
            let read = match shown {
                Some(s) if !response.changed() && !response.dragged() => s.free,
                _ => out.free,
            };
            if spec.readout {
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
            readout: true,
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
