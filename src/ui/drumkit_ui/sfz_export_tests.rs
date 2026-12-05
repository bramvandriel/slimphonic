//! Tests: the export's file rules and the pan law, without a plugin (the knobs through a real
//! kit are `panel_tests.rs`'s).

use super::sfz_export::*;
use super::sfz_import::KitPad;
use super::*;
use test_tmp::TestDir;

fn pad(index: usize, layers: &[&Path]) -> (usize, KitPad) {
    let layers = layers
        .iter()
        .map(|p| (p.display().to_string(), ClapDrumkitLayer::default()))
        .collect();
    (
        index,
        KitPad {
            key: 36 + index as u8,
            label: None,
            layers,
        },
    )
}

fn file(dir: &Path, rel: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, rel).unwrap();
    path
}

#[test]
fn two_sources_of_one_file_name_export_as_two_files_and_one_source_once() {
    let (src, out) = (TestDir::new("names_src"), TestDir::new("names_out"));
    let (a, b) = (file(src.path(), "a/hit.wav"), file(src.path(), "b/hit.wav"));
    let pads = vec![pad(0, &[&a, &a]), pad(1, &[&b])];
    let done = export_kit(pads, None, out.path(), "Kit").unwrap();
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
    let pads = vec![pad(0, &[&real, &gone, &gone])];
    let done = export_kit(pads, None, out.path(), "Kit").unwrap();
    assert_eq!((done.samples, done.missing.len()), (1, 1));
    let text = std::fs::read_to_string(out.join("Kit/Kit.sfz")).unwrap();
    assert!(text.contains("*silence"), "{text}");
}

#[test]
fn a_folder_that_holds_something_is_refused_and_left_alone() {
    let (src, out) = (TestDir::new("clash_src"), TestDir::new("clash_out"));
    let a = file(src.path(), "a.wav");
    file(out.path(), "Kit/keep.txt");
    let refused = export_kit(vec![pad(0, &[&a])], None, out.path(), "Kit");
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
    let failed = export_kit(vec![pad(0, &[&fine, &locked])], None, out.path(), "Kit");
    let error = failed.unwrap_err();
    assert!(error.starts_with("Could not copy"), "{error}");
    assert!(!out.join("Kit").exists());
}

#[test]
fn an_empty_kit_exports_nothing() {
    let out = TestDir::new("empty_out");
    assert!(export_kit(Vec::new(), None, out.path(), "Kit").is_err());
    assert!(!out.join("Kit").exists());
}

#[test]
fn opposite_pans_of_the_layer_and_the_pad_fold_to_one_balance_and_a_gain() {
    // Left 0.5 * 1, right 1 * 0.5: centred, 6 dB down.
    let (pan, db) = combine_pan(0.5, -0.5);
    assert!(pan.abs() < 1e-6);
    assert!((db - -6.0206).abs() < 1e-3, "{db}");
    let (pan, db) = combine_pan(0.0, 0.5);
    assert!((pan - 0.5).abs() < 1e-6 && db.abs() < 1e-6);
}

#[test]
fn hard_opposite_pans_fold_to_silence_not_to_a_nan() {
    assert_eq!(combine_pan(1.0, -1.0), (0.0, LAYER_SILENT_DB));
    assert_eq!(combine_pan(-1.0, 1.0), (0.0, LAYER_SILENT_DB));
}
