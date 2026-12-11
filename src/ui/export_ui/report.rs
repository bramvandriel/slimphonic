//! The measurement report in the Export dialog's done stage, after a check and after an export
//! with a master (`plans/20261123.Mastering.md`, 2.3). A read-only view of the result in, one
//! action out: a click on a value that has a position asks the app to move the playhead there
//! (`SlimphonicApp::jump_to_export_frame`). It states numbers and judges nothing.

use eframe::egui;

use super::Metrics;
use crate::audio::Overs;
use crate::export_pipeline::{ExportResult, Levels, Measured};
use crate::ui::widgets::form_row;

/// What a clicked value points at, for the Status bar's text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReportSpot {
    Loudest,
    TruePeak,
    FirstOver,
}

impl ReportSpot {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Loudest => "the loudest 3 s",
            Self::TruePeak => "the true peak",
            Self::FirstOver => "the first over",
        }
    }
}

/// A position in the render: its frame, counted from the range start at the render's rate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Jump {
    pub spot: ReportSpot,
    pub frame: u64,
}

/// The row labels, so the dialog's label column is wide enough for them.
pub(super) const LABELS: [&str; 5] = ["Loudness", "Loudest 3 s", "Range", "True peak", "Overs"];

pub(super) struct ReportView<'a> {
    measured: &'a Measured,
    overs: &'a Overs,
    after_clipping: bool,
    /// The written file's levels and the gain, when Normalise applied one.
    written: Option<(&'a Levels, f64)>,
}

impl<'a> ReportView<'a> {
    /// `None` when the run measured nothing (no master).
    pub(super) fn of(result: &'a ExportResult) -> Option<Self> {
        Some(Self {
            measured: result.measured.as_ref()?,
            overs: &result.overs,
            after_clipping: result.measured_after_clipping(),
            written: result.normalised.as_ref().map(|l| (l, result.gain_db)),
        })
    }
}

/// One line of the block.
#[derive(Debug, PartialEq)]
pub(super) struct Row {
    pub label: &'static str,
    pub text: String,
    pub jump: Option<Jump>,
}

/// The block's rows: a number with its unit, or a dash where there is none (a silent mix, under
/// 3 s of programme).
pub(super) fn rows(m: &Measured, overs: &Overs) -> Vec<Row> {
    let number = |value: f64, unit: &str| {
        if value.is_finite() {
            format!("{value:.1} {unit}")
        } else {
            "—".to_string()
        }
    };
    let at = |spot, frame: Option<u64>| frame.map(|frame| Jump { spot, frame });
    vec![
        Row {
            label: LABELS[0],
            text: number(m.lufs, "LUFS"),
            jump: None,
        },
        Row {
            label: LABELS[1],
            text: number(m.max_short_term_lufs, "LUFS"),
            jump: at(ReportSpot::Loudest, m.loudest_window_frame),
        },
        Row {
            label: LABELS[2],
            text: m
                .loudness_range_lu
                .map_or("—".to_string(), |lu| number(lu, "LU")),
            jump: None,
        },
        Row {
            label: LABELS[3],
            text: number(m.true_peak_dbtp, "dBTP"),
            jump: at(ReportSpot::TruePeak, m.true_peak_frame),
        },
        Row {
            label: LABELS[4],
            text: match overs.frames {
                0 => "none".to_string(),
                1 => "1 sample above full scale".to_string(),
                n => format!("{n} samples above full scale"),
            },
            jump: at(ReportSpot::FirstOver, overs.first_frame),
        },
    ]
}

/// "Written file: -14.0 LUFS, -1.0 dBTP (gain +2.3 dB)".
pub(super) fn written_file_line(levels: &Levels, gain_db: f64) -> String {
    format!(
        "Written file: {:.1} LUFS, {:.1} dBTP (gain {gain_db:+.1} dB)",
        levels.lufs, levels.true_peak_dbtp
    )
}

/// The block in the dialog's row style; the jump a click asked for.
pub(super) fn draw_measurement(ui: &mut egui::Ui, m: &Metrics, view: &ReportView) -> Option<Jump> {
    let mut jump = None;
    if view.written.is_some() {
        ui.label("The mix, before Normalise");
    }
    for row in rows(view.measured, view.overs) {
        form_row(
            ui,
            m.label_w,
            m.right_w,
            m.row_h,
            |ui| {
                ui.label(row.label);
            },
            |ui| match row.jump {
                Some(target) => {
                    // not a pill: a value that moves the playhead
                    let value = ui
                        .add(
                            egui::Label::new(egui::RichText::new(&row.text).underline())
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(crate::texts::text("export.jump"));
                    if value.clicked() {
                        jump = Some(target);
                    }
                }
                None => {
                    ui.label(&row.text);
                }
            },
        );
    }
    if view.after_clipping {
        ui.label("Measured after clipping.");
    }
    if let Some((levels, gain_db)) = view.written {
        ui.label(written_file_line(levels, gain_db));
    }
    jump
}
