//! Tests: the export's file rules and the pan law, without a plugin (the knobs through a real
//! kit are `panel_tests.rs`'s).

use super::sfz_export::*;
use super::*;
use test_tmp::TestDir;

/// A single file on pad `index`.
fn pad(index: usize, source: &Path) -> ExportPad {
    ExportPad {
        index,
        key: 36 + index as u8,
        source: DrumSource::File(source.display().to_string()),
        name: String::new(),
    }
}

fn file(dir: &Path, rel: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, rel).unwrap();
    path
}

fn export(pads: &[ExportPad], out: &Path) -> Result<Exported, String> {
    export_kit(Path::new(""), pads, None, out, "Kit")
}

#[test]
fn two_sources_of_one_file_name_export_as_two_files_and_one_source_once() {
    let (src, out) = (TestDir::new("names_src"), TestDir::new("names_out"));
    let (a, b) = (file(src.path(), "a/hit.wav"), file(src.path(), "b/hit.wav"));
    let pads = [pad(0, &a), pad(1, &a), pad(2, &b)];
    let done = export(&pads, out.path()).unwrap();
    assert_eq!(done.samples, 2);
    let mut names: Vec<String> = std::fs::read_dir(out.join("Kit/samples"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["hit (2).wav", "hit.wav"]);
    let text = std::fs::read_to_string(out.join("Kit/Kit.sfz")).unwrap();
    assert_eq!(text.matches("samples/hit.wav").count(), 2);
    assert_eq!(text.matches("samples/hit (2).wav").count(), 1);
}

#[test]
fn a_missing_source_is_written_as_silence_and_counted_once() {
    let (src, out) = (TestDir::new("missing_src"), TestDir::new("missing_out"));
    let (real, gone) = (file(src.path(), "real.wav"), src.join("gone.wav"));
    let pads = [pad(0, &real), pad(1, &gone), pad(2, &gone)];
    let done = export(&pads, out.path()).unwrap();
    assert_eq!((done.samples, done.missing.len()), (1, 1));
    let text = std::fs::read_to_string(out.join("Kit/Kit.sfz")).unwrap();
    assert!(text.contains("*silence"), "{text}");
}

#[test]
fn a_folder_that_holds_something_is_refused_and_left_alone() {
    let (src, out) = (TestDir::new("clash_src"), TestDir::new("clash_out"));
    let a = file(src.path(), "a.wav");
    file(out.path(), "Kit/keep.txt");
    let refused = export(&[pad(0, &a)], out.path());
    assert!(refused.unwrap_err().contains("already exists"));
    assert_eq!(std::fs::read_dir(out.join("Kit")).unwrap().count(), 1);
}

/// A source that is there but cannot be read is a write error, not a missing sample: the
/// export fails whole and leaves no folder.
#[cfg(target_os = "linux")]
#[test]
fn a_copy_that_fails_reports_the_error_and_leaves_no_folder() {
    use std::os::unix::fs::PermissionsExt;
    let (src, out) = (TestDir::new("copy_src"), TestDir::new("copy_out"));
    let (fine, locked) = (file(src.path(), "fine.wav"), file(src.path(), "locked.wav"));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let failed = export(&[pad(0, &fine), pad(1, &locked)], out.path());
    let error = failed.unwrap_err();
    assert!(error.starts_with("Could not copy"), "{error}");
    assert!(!out.join("Kit").exists());
}

#[test]
fn an_empty_kit_exports_nothing() {
    let out = TestDir::new("empty_out");
    assert!(export(&[], out.path()).is_err());
    assert!(!out.join("Kit").exists());
}

/// The pan and gain written play each side as the region's constant-power pan under the pad's
/// balance does; hard opposite ones are silence, not a NaN.
#[test]
fn a_regions_pan_under_a_pads_balance_folds_to_one_pan_and_a_gain() {
    let sides = |pan: f32| {
        let at = (pan / 100.0 + 1.0) * std::f32::consts::FRAC_PI_4;
        (at.cos(), at.sin())
    };
    for (pan, knob) in [(0.0, 0.5), (50.0, -0.5), (-30.0, 0.0), (100.0, 0.25)] {
        let (folded, db) = balanced(pan, knob);
        let ((left, right), (l, r)) = (sides(pan), note_expression::balance_gains(knob));
        let gain = decibel::db_to_gain(db);
        let (now_left, now_right) = sides(folded);
        assert!((now_left * gain - left * l).abs() < 1e-4, "{pan} {knob}");
        assert!((now_right * gain - right * r).abs() < 1e-4, "{pan} {knob}");
    }
    for (pan, knob) in [(100.0, -1.0), (-100.0, 1.0)] {
        assert_eq!(balanced(pan, knob), (pan, -96.0));
    }
}
