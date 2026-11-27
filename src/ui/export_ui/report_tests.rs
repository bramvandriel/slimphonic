//! Test-only: the Export dialog's Check button and the measurement report, through real frames.

use super::report::{rows, written_file_line};
use super::tests::{click_event, pump, short_song_app, start_with, temp_out};
use super::*;
use crate::audio::Overs;
use crate::export_pipeline::{Levels, Measured};

const SCREEN: egui::Vec2 = egui::vec2(1024.0, 900.0);

fn measured() -> Measured {
    Measured {
        sample_peak_db: -1.5,
        true_peak_dbtp: -1.2,
        lufs: -14.04,
        max_short_term_lufs: -12.86,
        loudness_range_lu: Some(7.13),
        true_peak_frame: Some(288_000),
        loudest_window_frame: Some(96_000),
    }
}

fn texts(m: &Measured, overs: &Overs) -> Vec<(&'static str, String)> {
    rows(m, overs)
        .into_iter()
        .map(|r| (r.label, r.text))
        .collect()
}

/// Removes the folders a test made, whatever the outcome.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The dialog in its done stage on a one-bar song, at 96 kHz from beat 2.
fn done_app(result: ExportResult) -> SlimphonicApp {
    let mut app = short_song_app();
    app.open_export_dialog();
    app.export_dialog.as_mut().unwrap().stage = Stage::Done(DoneReport {
        result: Some(result),
        error: None,
        lost_blocks: 0,
        bad_audio_blocks: 0,
        folder: PathBuf::new(),
        start_beats: 2.0,
        render_rate: 96_000,
    });
    app
}

fn result_with(measured: Measured, overs: Overs) -> ExportResult {
    ExportResult {
        measured: Some(measured),
        overs,
        ..Default::default()
    }
}

/// The centre of the painted text that reads exactly `text`.
fn text_centre(out: &egui::FullOutput, text: &str) -> egui::Pos2 {
    let mut found = None;
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == text {
                    found = Some(t.pos + t.galley.rect.center().to_vec2());
                }
            }
        });
    }
    found.unwrap_or_else(|| panic!("no text {text:?} painted"))
}

fn frame(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.draw_export_dialog(ctx)
    })
}

fn click_text(ctx: &egui::Context, app: &mut SlimphonicApp, text: &str) {
    frame(ctx, app, vec![]);
    let at = text_centre(&frame(ctx, app, vec![]), text);
    let primary = egui::PointerButton::Primary;
    frame(ctx, app, vec![egui::Event::PointerMoved(at)]);
    frame(ctx, app, vec![click_event(at, primary, true)]);
    frame(ctx, app, vec![click_event(at, primary, false)]);
}

fn drawn(ctx: &egui::Context, app: &mut SlimphonicApp) -> String {
    frame(ctx, app, vec![]);
    super::tests::painted_text(&frame(ctx, app, vec![]))
}

#[test]
fn the_check_button_starts_a_job_with_no_formats_and_no_stems() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = short_song_app();
        let out = temp_out("check-job");
        let _cleanup = Cleanup(out.clone());
        start_with(&mut app, &out, &[Family::Wav]);
        app.export_dialog.as_mut().unwrap().choices.what = What::MasterAndStems;
        assert!(drawn(&ctx, &mut app).contains("Check"));
        app.export_action_for_test(Action::Check);
        let dlg = app.export_dialog.as_ref().unwrap();
        let Stage::Rendering(run) = &dlg.stage else {
            panic!("not rendering: {:?}", dlg.notice);
        };
        assert!(run.request.formats.is_empty());
        assert!(run.request.stems.is_empty());
        assert!(run.request.master);
        assert_ne!(run.request.out_dir, out);
        pump(&ctx, &mut app);
    });
}

#[test]
fn a_check_leaves_nothing_on_disk() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        for cancel in [false, true] {
            let mut app = short_song_app();
            let out = temp_out(if cancel { "check-cancel" } else { "check-disk" });
            let _cleanup = Cleanup(out.clone());
            start_with(&mut app, &out, &[Family::Wav]);
            app.export_action_for_test(Action::Check);
            let scratch = app
                .export_dialog
                .as_ref()
                .unwrap()
                .check_scratch
                .clone()
                .expect("the check has a scratch folder");
            assert!(scratch.starts_with(std::env::temp_dir()));
            if cancel {
                app.export_action_for_test(Action::CancelRun);
            }
            pump(&ctx, &mut app);
            let dlg = app.export_dialog.as_ref().unwrap();
            assert_eq!(matches!(dlg.stage, Stage::Done(_)), !cancel);
            assert!(!out.exists(), "the output folder was not made");
            assert!(!scratch.exists(), "the scratch folder is gone");
            assert!(dlg.check_scratch.is_none());
        }
    });
}

#[test]
fn the_report_shows_after_a_check_and_after_a_normal_export() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = short_song_app();
        let out = temp_out("report-both");
        let _cleanup = Cleanup(out.clone());
        start_with(&mut app, &out, &[Family::Wav]);
        app.export_action_for_test(Action::Check);
        pump(&ctx, &mut app);
        let after_check = drawn(&ctx, &mut app);
        for label in ["Loudness", "Loudest 3 s", "Range", "True peak", "Overs"] {
            assert!(after_check.contains(label), "{label}: {after_check}");
        }

        app.export_dialog.as_mut().unwrap().stage = Stage::Setup;
        app.export_action_for_test(Action::Export);
        pump(&ctx, &mut app);
        let after_export = drawn(&ctx, &mut app);
        assert!(after_export.contains("True peak"), "{after_export}");
        assert!(out.join("short.wav").is_file());
    });
}

#[test]
fn the_report_rows_read_the_measurement() {
    let texts = texts(&measured(), &Overs::default());
    assert_eq!(
        texts,
        [
            ("Loudness", "-14.0 LUFS".to_string()),
            ("Loudest 3 s", "-12.9 LUFS".to_string()),
            ("Range", "7.1 LU".to_string()),
            ("True peak", "-1.2 dBTP".to_string()),
            ("Overs", "none".to_string()),
        ]
    );
}

#[test]
fn a_short_or_silent_mix_shows_dashes_and_nothing_clickable() {
    let silent = Measured {
        sample_peak_db: f64::NEG_INFINITY,
        true_peak_dbtp: f64::NEG_INFINITY,
        lufs: f64::NEG_INFINITY,
        max_short_term_lufs: f64::NEG_INFINITY,
        loudness_range_lu: None,
        true_peak_frame: None,
        loudest_window_frame: None,
    };
    let rows = rows(&silent, &Overs::default());
    let shown: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(shown, ["—", "—", "—", "—", "none"]);
    assert!(rows.iter().all(|r| r.jump.is_none()));
}

#[test]
fn overs_show_the_count_and_the_after_clipping_line() {
    let ctx = crate::fonts::context();
    let overs = Overs {
        frames: 12,
        first_frame: Some(48_000),
        worst_frame: Some(50_000),
        worst_peak: 1.4,
    };
    assert_eq!(
        texts(&measured(), &overs)[4].1,
        "12 samples above full scale"
    );
    let one = Overs { frames: 1, ..overs };
    assert_eq!(texts(&measured(), &one)[4].1, "1 sample above full scale");
    let mut app = done_app(result_with(measured(), overs));
    assert!(drawn(&ctx, &mut app).contains("Measured after clipping."));
    let mut clean = done_app(result_with(measured(), Overs::default()));
    assert!(!drawn(&ctx, &mut clean).contains("Measured after clipping."));
}

#[test]
fn normalise_adds_the_heading_and_the_written_file_line() {
    let ctx = crate::fonts::context();
    let levels = Levels {
        sample_peak_db: -1.0,
        true_peak_dbtp: -1.0,
        lufs: -14.0,
        max_short_term_lufs: -12.0,
    };
    assert_eq!(
        written_file_line(&levels, 2.3),
        "Written file: -14.0 LUFS, -1.0 dBTP (gain +2.3 dB)"
    );
    let mut result = result_with(measured(), Overs::default());
    result.normalised = Some(levels);
    result.gain_db = 2.3;
    let text = drawn(&ctx, &mut done_app(result));
    assert!(text.contains("The mix, before Normalise"), "{text}");
    assert!(text.contains("Written file: -14.0 LUFS, -1.0 dBTP (gain +2.3 dB)"));
    let plain = drawn(
        &ctx,
        &mut done_app(result_with(measured(), Overs::default())),
    );
    assert!(!plain.contains("before Normalise") && !plain.contains("Written file"));
}

#[test]
fn clicking_the_true_peak_seeks_to_range_start_plus_frame() {
    let ctx = crate::fonts::context();
    let overs = Overs {
        frames: 3,
        first_frame: Some(48_000),
        worst_frame: Some(48_100),
        worst_peak: 1.2,
    };
    // The render began at beat 2 (1 s at 120 bpm) and ran at 96 kHz; the engine runs at 48 kHz.
    let cases = [
        ("-1.2 dBTP", 8.0, "Playhead at the true peak, bar 3, beat 1"),
        (
            "-12.9 LUFS",
            4.0,
            "Playhead at the loudest 3 s, bar 2, beat 1",
        ),
        (
            "3 samples above full scale",
            3.0,
            "Playhead at the first over, bar 1, beat 4",
        ),
    ];
    for (text, beat, status) in cases {
        let mut app = done_app(result_with(measured(), overs));
        click_text(&ctx, &mut app, text);
        assert!(
            (app.playhead_beats - beat).abs() < 1e-3,
            "{text}: {}",
            app.playhead_beats
        );
        assert_eq!(app.status.notice().expect("a status line").text, status);
        let dlg = app.export_dialog.as_ref().expect("the dialog stays open");
        assert!(matches!(dlg.stage, Stage::Done(_)));
    }
}
