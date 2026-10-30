//! Test-only: a download's way from `.incoming` into its service's folder.

use std::path::PathBuf;

use super::downloads::Downloads;
use super::INCOMING_DIR;

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("online_downloads_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn a_finished_download_moves_from_incoming_into_its_folder() {
    let root = temp_root("finish");
    let mut d = Downloads::new(root.clone());
    let (id, planned) = d.start("splice", "Splice", "Kick 01.wav").unwrap();
    assert!(planned.incoming.starts_with(root.join(INCOMING_DIR)));
    assert_eq!(planned.name, "Kick 01.wav");
    std::fs::write(&planned.incoming, b"RIFF").unwrap();
    assert_eq!(d.active(), 1);
    let (site, path) = d.finish(id).unwrap();
    assert_eq!(
        (site.as_str(), path),
        ("splice", root.join("Splice/Kick 01.wav"))
    );
    assert!(!planned.incoming.exists());
    assert_eq!(d.active(), 0);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn two_downloads_of_one_name_at_once_end_as_one_file() {
    let root = temp_root("same_name");
    let mut d = Downloads::new(root.clone());
    let (a, pa) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    let (b, pb) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    assert_eq!(
        (pa.name.as_str(), pb.name.as_str()),
        ("loop.wav", "loop.wav")
    );
    assert_ne!(
        pa.incoming, pb.incoming,
        "each writes its own incoming file"
    );
    std::fs::write(&pb.incoming, b"b").unwrap();
    std::fs::write(&pa.incoming, b"a").unwrap();
    assert_eq!(d.finish(b).unwrap().1, root.join("BandLab/loop.wav"));
    assert_eq!(d.finish(a).unwrap().1, root.join("BandLab/loop.wav"));
    assert_eq!(std::fs::read(root.join("BandLab/loop.wav")).unwrap(), b"a");
    assert_eq!(std::fs::read_dir(root.join("BandLab")).unwrap().count(), 1);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn downloading_a_name_again_replaces_the_file() {
    let root = temp_root("existing");
    std::fs::create_dir_all(root.join("Splice")).unwrap();
    std::fs::write(root.join("Splice/snare.wav"), b"old").unwrap();
    let mut d = Downloads::new(root.clone());
    let (id, planned) = d.start("splice", "Splice", "snare.wav").unwrap();
    assert_eq!(planned.name, "snare.wav");
    std::fs::write(&planned.incoming, b"new").unwrap();
    d.finish(id).unwrap();
    assert_eq!(
        std::fs::read(root.join("Splice/snare.wav")).unwrap(),
        b"new"
    );
    assert_eq!(std::fs::read_dir(root.join("Splice")).unwrap().count(), 1);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_download_leaves_no_file() {
    let root = temp_root("failed");
    let mut d = Downloads::new(root.clone());
    let (id, planned) = d.start("splice", "Splice", "half.wav").unwrap();
    std::fs::write(&planned.incoming, b"half").unwrap();
    assert_eq!(d.fail(id).map(|p| p.name), Some("half.wav".into()));
    assert!(!planned.incoming.exists());
    assert_eq!(std::fs::read_dir(root.join("Splice")).unwrap().count(), 0);
    assert!(d.finish(id).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stale_incoming_files_are_cleaned_at_start() {
    let root = temp_root("stale");
    std::fs::create_dir_all(root.join(INCOMING_DIR)).unwrap();
    std::fs::write(root.join(INCOMING_DIR).join("7"), b"left by a crash").unwrap();
    let _ = Downloads::new(root.clone());
    assert_eq!(
        std::fs::read_dir(root.join(INCOMING_DIR)).unwrap().count(),
        0
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_target_folder_takes_downloads_instead_of_the_services() {
    let root = temp_root("target");
    let project = root.join("for-project");
    let mut d = Downloads::new(root.clone());
    d.set_target(Some(project.clone()));
    let (id, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    std::fs::write(&planned.incoming, b"x").unwrap();
    assert_eq!(d.finish(id).unwrap().1, project.join("loop.wav"));
    d.set_target(None);
    let (_, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    assert_eq!(planned.folder, root.join("BandLab"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_hostile_suggestion_stays_in_its_folder() {
    let root = temp_root("hostile");
    let mut d = Downloads::new(root.clone());
    let (_, planned) = d.start("splice", "Splice", "../../.bashrc").unwrap();
    assert_eq!(planned.name, "bashrc");
    assert_eq!(planned.folder, root.join("Splice"));
    std::fs::remove_dir_all(&root).unwrap();
}
