//! Old per-machine song folders and the takes in them are removed at startup (the 30-day rule).

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::pieces::{prune_old_machine_folders, SONG_RECORD};
use test_tmp::TestDir;

const KEY: &str = "0123456789abcdef";
const OTHER_KEY: &str = "fedcba9876543210";
const DAY: u64 = 86_400;

fn days_ago(now: SystemTime, days: u64) -> SystemTime {
    now - Duration::from_secs(days * DAY)
}

fn age(path: &Path, when: SystemTime) {
    let file = File::options().read(true).open(path).unwrap();
    file.set_modified(when).unwrap();
}

/// `projects/7/<key>/frozen/a.wav` plus `<key>.json`, every one of them stamped `when`.
fn machine(root: &Path, id: &str, key: &str, when: SystemTime) -> PathBuf {
    let folder = root.join("projects").join(id).join(key);
    fs::create_dir_all(folder.join("frozen")).unwrap();
    fs::write(folder.join("frozen").join("a.wav"), b"x").unwrap();
    fs::write(folder.with_extension("json"), b"{}").unwrap();
    for path in [
        folder.join("frozen").join("a.wav"),
        folder.join("frozen"),
        folder.clone(),
        folder.with_extension("json"),
    ] {
        age(&path, when);
    }
    folder
}

#[test]
fn a_machine_folder_unused_for_31_days_without_takes_is_removed_with_its_side_file() {
    let root = TestDir::new("prune_machine_old");
    let now = SystemTime::now();
    let folder = machine(&root, "7", KEY, days_ago(now, 31));
    assert_eq!(prune_old_machine_folders(&root, now), 1);
    assert!(!folder.exists());
    assert!(!folder.with_extension("json").exists());
}

#[test]
fn one_used_29_days_ago_is_kept() {
    let root = TestDir::new("prune_machine_recent");
    let now = SystemTime::now();
    let folder = machine(&root, "7", KEY, days_ago(now, 29));
    assert_eq!(prune_old_machine_folders(&root, now), 0);
    assert!(folder.is_dir() && folder.with_extension("json").is_file());
}

#[test]
fn the_30_day_cleanup_of_takes() {
    use crate::app_state::{SessionMarker, Stage};
    #[derive(PartialEq)]
    enum Song {
        Unnamed,
        Named,
        Unreadable,
        Gone,
    }
    #[derive(PartialEq)]
    enum Marker {
        None,
        Live,
        OldWaiting,
    }
    // (case, the song on disk, a marker naming it, the take's age in days, the take survives)
    for (name, song, marker, days, kept) in [
        (
            "old, the song does not name it",
            Song::Unnamed,
            Marker::None,
            40,
            false,
        ),
        ("young", Song::Unnamed, Marker::None, 5, true),
        (
            "old, an autosaved clip names it",
            Song::Named,
            Marker::None,
            40,
            true,
        ),
        (
            "the song cannot be read",
            Song::Unreadable,
            Marker::None,
            40,
            true,
        ),
        (
            "the song folder is gone",
            Song::Gone,
            Marker::None,
            40,
            false,
        ),
        (
            "a live marker has the song open",
            Song::Unnamed,
            Marker::Live,
            40,
            true,
        ),
        (
            "an old waiting marker",
            Song::Unnamed,
            Marker::OldWaiting,
            40,
            false,
        ),
    ] {
        crate::settings::with_temp_config_home(|| {
            let root = TestDir::new("prune_machine_takes");
            let now = SystemTime::now();
            let folder = machine(&root, "7", KEY, days_ago(now, days));
            let song_dir = root.join("song");
            if song != Song::Gone {
                fs::create_dir_all(&song_dir).unwrap();
            }
            if matches!(song, Song::Unnamed | Song::Named) {
                let text = if song == Song::Named {
                    r#"{"clip":"Take 1.wav"}"#
                } else {
                    "{}"
                };
                fs::write(song_dir.join("song.json"), text).unwrap();
            }
            let take = folder.join("takes").join("Take 1.wav");
            fs::create_dir_all(take.parent().unwrap()).unwrap();
            fs::write(&take, b"audio").unwrap();
            fs::write(
                folder.join(SONG_RECORD),
                song_dir.as_os_str().as_encoded_bytes(),
            )
            .unwrap();
            for path in [
                &take,
                &folder.join("takes"),
                &folder.join(SONG_RECORD),
                &folder,
            ] {
                age(path, days_ago(now, days));
            }
            let mut waiting = None;
            if marker != Marker::None {
                let sessions = crate::settings::sessions_dir().unwrap();
                let mut m = SessionMarker::own(song_dir.clone(), Stage::Open);
                if marker == Marker::OldWaiting {
                    (m.pid, m.process_start, m.stage) = (u32::MAX - 1, 1, Stage::Waiting);
                }
                m.write(&sessions).unwrap();
                age(&m.path_in(&sessions), days_ago(now, 31));
                waiting = Some(m.path_in(&sessions));
            }
            prune_old_machine_folders(&root, now);
            assert_eq!(take.exists(), kept, "{name}");
            if marker == Marker::OldWaiting {
                assert!(!waiting.unwrap().exists(), "{name}: the marker expired");
            }
        });
    }
}

#[test]
fn an_old_folder_with_an_empty_takes_folder_is_removed() {
    let root = TestDir::new("prune_machine_empty_takes");
    let now = SystemTime::now();
    let folder = machine(&root, "7", KEY, days_ago(now, 90));
    fs::create_dir(folder.join("takes")).unwrap();
    age(&folder.join("takes"), days_ago(now, 90));
    age(&folder, days_ago(now, 90));
    assert_eq!(prune_old_machine_folders(&root, now), 1);
    assert!(!folder.exists());
}

#[test]
fn a_recent_file_deep_inside_keeps_it() {
    let root = TestDir::new("prune_machine_deep");
    let now = SystemTime::now();
    let folder = machine(&root, "7", KEY, days_ago(now, 90));
    age(&folder.join("frozen").join("a.wav"), days_ago(now, 2));
    assert_eq!(prune_old_machine_folders(&root, now), 0);
    assert!(folder.is_dir());
}

#[test]
fn a_side_file_without_a_folder_is_pruned_and_a_folder_without_a_side_file_too() {
    let root = TestDir::new("prune_machine_halves");
    let now = SystemTime::now();
    let old = days_ago(now, 40);
    let only_file = machine(&root, "7", KEY, old);
    fs::remove_dir_all(&only_file).unwrap();
    let only_folder = machine(&root, "8", OTHER_KEY, old);
    fs::remove_file(only_folder.with_extension("json")).unwrap();
    assert_eq!(prune_old_machine_folders(&root, now), 2);
    assert!(!only_file.with_extension("json").exists());
    assert!(!only_folder.exists());
}

#[test]
fn an_empty_project_id_folder_is_removed_and_one_with_another_machine_folder_stays() {
    let root = TestDir::new("prune_machine_ids");
    let now = SystemTime::now();
    let old = days_ago(now, 40);
    machine(&root, "7", KEY, old);
    machine(&root, "8", KEY, old);
    let kept = machine(&root, "8", OTHER_KEY, days_ago(now, 1));
    assert_eq!(prune_old_machine_folders(&root, now), 2);
    assert!(!root.join("projects").join("7").exists());
    assert!(kept.is_dir());
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_keeps_the_folder_and_is_never_followed() {
    let root = TestDir::new("prune_machine_symlink");
    let now = SystemTime::now();
    let outside = TestDir::new("prune_machine_symlink_target");
    fs::write(outside.join("precious.txt"), b"keep").unwrap();
    let folder = machine(&root, "7", KEY, days_ago(now, 90));
    std::os::unix::fs::symlink(outside.path(), folder.join("frozen").join("link")).unwrap();
    assert_eq!(prune_old_machine_folders(&root, now), 0);
    assert!(folder.is_dir());
    assert!(outside.join("precious.txt").is_file());
}

#[test]
fn entries_that_are_not_machine_folders_are_left_alone() {
    let root = TestDir::new("prune_machine_foreign");
    let now = SystemTime::now();
    let old = days_ago(now, 90);
    let projects = root.join("projects");
    let odd_key = machine(&root, "7", "not-a-machine-key", old);
    let odd_id = machine(&root, "notes", KEY, old);
    fs::write(projects.join("stray.txt"), b"x").unwrap();
    age(&projects.join("stray.txt"), old);
    fs::write(projects.join("7").join("readme.txt"), b"x").unwrap();
    assert_eq!(prune_old_machine_folders(&root, now), 0);
    assert!(odd_key.is_dir() && odd_id.is_dir());
    assert!(projects.join("stray.txt").is_file());
    assert!(projects.join("7").join("readme.txt").is_file());
}

#[test]
fn a_missing_projects_folder_is_no_error() {
    let root = TestDir::new("prune_machine_none");
    assert_eq!(prune_old_machine_folders(&root, SystemTime::now()), 0);
}

#[test]
fn opening_a_song_keeps_its_machine_folder_from_being_pruned() {
    crate::settings::with_temp_config_home(|| {
        use super::pieces::{
            encode, machine_file, machine_folder, read_pieces, split, MASTER_FILE, SONG_FILE,
        };
        let song = TestDir::new("prune_open_song");
        let file: super::ProjectFile = serde_json::from_value(serde_json::json!({
            "daw_version": super::DAW_VERSION, "revision": 0, "project_name": "Old", "tracks": [],
            "tempo_bpm": 120.0, "time_sig_num": 4, "time_sig_den": 4, "grid_division": 16,
            "snap_enabled": true, "declick_clip_edges": true, "swing": 50.0,
            "master_volume": 100.0, "master_pan": 50.0, "midi_library": [], "sample_library": [], "automation_library": [], "master_effects": [], "master_effects_off": false,
            "samples_choice": "reference",
        }))
        .unwrap();
        let pieces = split(file, 7).unwrap();
        let write = |name: &str, bytes: Vec<u8>| {
            let path = song.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        write(SONG_FILE, encode(&pieces.song, Default::default()).unwrap());
        write(
            MASTER_FILE,
            encode(&pieces.master, Default::default()).unwrap(),
        );
        let now = SystemTime::now();
        let folder = machine_folder(song.path(), 7).unwrap();
        fs::create_dir_all(folder.join("frozen")).unwrap();
        let side = machine_file(song.path(), 7).unwrap();
        fs::write(&side, b"{}").unwrap();
        for path in [folder.join("frozen"), folder.clone(), side.clone()] {
            age(&path, days_ago(now, 40));
        }
        read_pieces(song.path(), &mut Default::default()).unwrap();
        let root = crate::settings::state_dir().unwrap();
        assert_eq!(prune_old_machine_folders(&root, now), 0);
        assert!(folder.is_dir() && side.is_file());
    });
}
