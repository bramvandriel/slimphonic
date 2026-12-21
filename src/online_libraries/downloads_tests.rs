//! Test-only: a download's way from `.incoming` into its service's folder.

use std::path::PathBuf;

use super::downloads::{is_day_folder, Downloads};
use super::INCOMING_DIR;

/// The day every test downloads on.
fn day() -> String {
    "2026-10-30".to_string()
}

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("online_downloads_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn a_finished_download_moves_from_incoming_into_its_folder() {
    let root = temp_root("finish");
    let mut d = Downloads::with_today(root.clone(), day);
    let (id, planned) = d.start("splice", "Splice", "Kick 01.wav").unwrap();
    assert!(planned.incoming.starts_with(root.join(INCOMING_DIR)));
    assert_eq!(planned.name, "Kick 01.wav");
    std::fs::write(&planned.incoming, b"RIFF").unwrap();
    assert_eq!(d.active(), 1);
    let (site, _, path) = d.finish(id).unwrap();
    assert_eq!(
        (site.as_str(), path),
        ("splice", root.join("Splice/2026-10-30/Kick 01.wav"))
    );
    assert!(!planned.incoming.exists());
    assert_eq!(d.active(), 0);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn two_downloads_of_one_name_at_once_end_as_one_file() {
    let root = temp_root("same_name");
    let mut d = Downloads::with_today(root.clone(), day);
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
    assert_eq!(
        d.finish(b).unwrap().2,
        root.join("BandLab/2026-10-30/loop.wav")
    );
    assert_eq!(
        d.finish(a).unwrap().2,
        root.join("BandLab/2026-10-30/loop.wav")
    );
    assert_eq!(
        std::fs::read(root.join("BandLab/2026-10-30/loop.wav")).unwrap(),
        b"a"
    );
    assert_eq!(
        std::fs::read_dir(root.join("BandLab/2026-10-30"))
            .unwrap()
            .count(),
        1
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// A name downloaded again replaces the file: today's, an earlier day's and one from
/// before the day folders; another day's other files and a folder that is no day stay.
#[test]
fn downloading_a_name_again_replaces_the_file_whichever_day_it_came() {
    let root = temp_root("existing");
    for dir in ["Splice/2026-10-29", "Splice/2026-10-30", "Splice/Packs"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in [
        "Splice/snare.wav",
        "Splice/2026-10-29/snare.wav",
        "Splice/2026-10-30/snare.wav",
        "Splice/Packs/snare.wav",
    ] {
        std::fs::write(root.join(file), b"old").unwrap();
    }
    std::fs::write(root.join("Splice/2026-10-29/kick.wav"), b"kept").unwrap();
    let mut d = Downloads::with_today(root.clone(), day);
    let (id, planned) = d.start("splice", "Splice", "snare.wav").unwrap();
    assert_eq!(planned.name, "snare.wav");
    std::fs::write(&planned.incoming, b"new").unwrap();
    d.finish(id).unwrap();
    assert_eq!(
        std::fs::read(root.join("Splice/2026-10-30/snare.wav")).unwrap(),
        b"new"
    );
    assert!(!root.join("Splice/snare.wav").exists());
    assert!(!root.join("Splice/2026-10-29/snare.wav").exists());
    assert!(root.join("Splice/2026-10-29/kick.wav").exists());
    assert!(
        root.join("Splice/Packs/snare.wav").exists(),
        "not a day folder"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// Downloads go into a folder named for the day they start; the next day, a new one.
#[test]
fn each_day_gets_a_folder_of_its_own() {
    let root = temp_root("days");
    let mut first = Downloads::with_today(root.clone(), day);
    let (_, planned) = first.start("splice", "Splice", "a.wav").unwrap();
    assert_eq!(planned.folder, root.join("Splice/2026-10-30"));
    let mut next = Downloads::with_today(root.clone(), || "2026-10-31".to_string());
    let (_, planned) = next.start("splice", "Splice", "b.wav").unwrap();
    assert_eq!(planned.folder, root.join("Splice/2026-10-31"));
    assert!(is_day_folder("2026-10-31"));
    assert!(!is_day_folder("Packs") && !is_day_folder("2026-1-031"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_download_leaves_no_file() {
    let root = temp_root("failed");
    let mut d = Downloads::with_today(root.clone(), day);
    let (id, planned) = d.start("splice", "Splice", "half.wav").unwrap();
    std::fs::write(&planned.incoming, b"half").unwrap();
    assert_eq!(d.fail(id).map(|p| p.name), Some("half.wav".into()));
    assert!(!planned.incoming.exists());
    assert_eq!(
        std::fs::read_dir(root.join("Splice/2026-10-30"))
            .unwrap()
            .count(),
        0
    );
    assert!(d.finish(id).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stale_incoming_files_are_cleaned_at_start() {
    let root = temp_root("stale");
    std::fs::create_dir_all(root.join(INCOMING_DIR)).unwrap();
    std::fs::write(root.join(INCOMING_DIR).join("7"), b"left by a crash").unwrap();
    let _ = Downloads::with_today(root.clone(), day);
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
    let mut d = Downloads::with_today(root.clone(), day);
    d.set_target(Some(project.clone()));
    let (id, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    std::fs::write(&planned.incoming, b"x").unwrap();
    assert_eq!(d.finish(id).unwrap().2, project.join("loop.wav"));
    d.set_target(None);
    let (_, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    assert_eq!(planned.folder, root.join("BandLab/2026-10-30"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn two_downloads_of_one_name_to_the_project_keep_both_files() {
    let root = temp_root("project_twice");
    let project = root.join("for-project");
    let mut d = Downloads::with_today(root.clone(), day);
    d.set_target(Some(project.clone()));
    let mut paths = Vec::new();
    for content in ["first", "second"] {
        let (id, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
        std::fs::write(&planned.incoming, content).unwrap();
        let (_, name, path) = d.finish(id).unwrap();
        assert_eq!(
            name, "loop.wav",
            "the planned name stays, the file is numbered"
        );
        paths.push(path);
    }
    assert_eq!(
        paths,
        [project.join("loop.wav"), project.join("loop (2).wav")]
    );
    assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "first");
    assert_eq!(std::fs::read_to_string(&paths[1]).unwrap(), "second");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_move_to_the_project_leaves_no_reserved_file_behind() {
    let root = temp_root("project_failed_move");
    let project = root.join("for-project");
    let mut d = Downloads::with_today(root.clone(), day);
    d.set_target(Some(project.clone()));
    let (id, _) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    assert!(d.finish(id).is_err(), "nothing was written to incoming");
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
    let (id, planned) = d.start("bandlab", "BandLab", "loop.wav").unwrap();
    std::fs::write(&planned.incoming, b"x").unwrap();
    assert_eq!(d.finish(id).unwrap().2, project.join("loop.wav"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_hostile_suggestion_stays_in_its_folder() {
    let root = temp_root("hostile");
    let mut d = Downloads::with_today(root.clone(), day);
    let (_, planned) = d.start("splice", "Splice", "../../.bashrc").unwrap();
    assert_eq!(planned.name, "bashrc");
    assert_eq!(planned.folder, root.join("Splice/2026-10-30"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_pack_named_like_a_day_leaves_that_days_folder_standing() {
    let root = temp_root("day_named_pack");
    let service = root.join("Splice");
    let today = service.join("2026-10-30");
    let earlier = service.join("2026-10-29");
    std::fs::create_dir_all(earlier.join("2026-10-30")).unwrap();
    std::fs::create_dir_all(&today).unwrap();
    std::fs::write(today.join("kick.wav"), b"RIFF").unwrap();
    super::downloads::remove_earlier_copies(&today, "2026-10-30");
    assert!(today.join("kick.wav").exists(), "today's folder survives");
    assert!(
        !earlier.join("2026-10-30").exists(),
        "the earlier copy goes"
    );
    std::fs::remove_dir_all(&root).unwrap();
}
