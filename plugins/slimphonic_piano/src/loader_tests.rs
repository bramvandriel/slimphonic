//! The loader: the cache's sharing, freeing and retry rules, the failure report, the folder
//! rule. Every set here is a small synthetic one in a `TestDir`.

use crate::loader::{decode_count, load, load_counted, load_sets_in, sounds_dir, KINDS, SET_DIRS};
use crate::test_set::write_set;
use piano_core::SetKind;
use std::sync::Arc;
use test_tmp::TestDir;

fn set_dir(name: &str) -> TestDir {
    let dir = TestDir::new(name);
    write_set(dir.path());
    dir
}

#[test]
fn a_set_of_the_wrong_kind_fails_to_load_like_a_missing_one() {
    let dir = set_dir("piano-loader-kind");
    load(dir.path(), &KINDS).expect("the piano plays it");
    // The kind comes from the manifest: the audio is never opened (it is gone here).
    std::fs::remove_file(dir.join("r0l0.wav")).expect("remove");
    let failure = load(dir.path(), &[SetKind::Wind]).expect_err("a grand is no wind set");
    assert_eq!(failure.path, dir.path());
    assert_eq!(
        failure.reason,
        "a grand set, which this plugin does not play"
    );
    assert_eq!(
        failure.status(),
        format!("Not a wind sound set: {}", dir.path().display())
    );
}

#[test]
fn a_second_instance_takes_the_first_ones_set() {
    let dir = set_dir("piano-loader-share");
    let (first, decoded) = load_counted(dir.path(), &KINDS).expect("loads");
    let (second, decoded_again) = load_counted(dir.path(), &KINDS).expect("loads");
    assert!(decoded && !decoded_again);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(decode_count(dir.path()), 1);
}

#[test]
fn the_set_is_freed_with_its_last_holder_and_the_next_load_decodes_again() {
    let dir = set_dir("piano-loader-free");
    let first = load(dir.path(), &KINDS).expect("loads");
    let weak = Arc::downgrade(&first);
    let other = first.clone();
    drop(first);
    assert!(weak.upgrade().is_some(), "one holder is left");
    drop(other);
    assert!(weak.upgrade().is_none(), "the cache keeps nothing alive");
    let again = load(dir.path(), &KINDS).expect("loads");
    assert_eq!(decode_count(dir.path()), 2);
    drop(again);
}

#[test]
fn two_threads_asking_for_one_folder_decode_it_once() {
    let dir = set_dir("piano-loader-race");
    let barrier = std::sync::Barrier::new(2);
    let sets: Vec<_> = std::thread::scope(|s| {
        let asks: Vec<_> = (0..2)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    load(dir.path(), &KINDS).expect("loads")
                })
            })
            .collect();
        asks.into_iter().map(|a| a.join().expect("joins")).collect()
    });
    assert!(Arc::ptr_eq(&sets[0], &sets[1]));
    assert_eq!(decode_count(dir.path()), 1);
}

#[test]
fn a_missing_folder_reports_its_path_and_a_later_load_finds_the_files() {
    let parent = TestDir::new("piano-loader-missing");
    let dir = parent.join("grand");
    let failure = load(&dir, &KINDS).expect_err("nothing is there");
    assert_eq!(failure.path, dir);
    assert_eq!(
        failure.status(),
        format!("Sound files missing: {}", dir.display())
    );
    std::fs::create_dir(&dir).expect("folder");
    write_set(&dir);
    load(&dir, &KINDS).expect("the files are back");
}

#[test]
fn a_corrupt_set_fails_with_its_path_is_not_cached_and_the_next_load_retries() {
    let dir = set_dir("piano-loader-corrupt");
    let file = dir.join("r0l0.wav");
    let good = std::fs::read(&file).expect("read");
    std::fs::write(&file, &good[..good.len() / 3]).expect("truncate");
    let failure = load(dir.path(), &KINDS).expect_err("a cut file fails");
    assert_eq!(failure.path, dir.path());
    assert!(failure.reason.contains("r0l0.wav"), "{}", failure.reason);
    std::fs::write(&file, good).expect("repair");
    load(dir.path(), &KINDS).expect("loads once repaired");
    assert_eq!(decode_count(dir.path()), 2);
}

#[test]
fn all_four_sets_load_and_the_time_to_playable_is_logged_once_per_decode() {
    let sounds = TestDir::new("piano-loader-all");
    for name in SET_DIRS {
        std::fs::create_dir(sounds.join(name)).expect("folder");
        write_set(&sounds.join(name));
    }
    let first = load_sets_in(sounds.path());
    let grand = first.sets[0].as_ref().unwrap();
    assert!(first.sets[1..]
        .iter()
        .all(|set| !Arc::ptr_eq(grand, set.as_ref().unwrap())));
    let line = first.timing.as_deref().expect("a decode is logged");
    assert!(
        line.starts_with("Slim Piano: grand+upright+electric+harpsichord playable in ")
            && line.ends_with(" MB"),
        "{line}"
    );
    let second = load_sets_in(sounds.path());
    assert!(second.timing.is_none(), "a cache hit decodes nothing");
    assert!(Arc::ptr_eq(grand, second.sets[0].as_ref().unwrap()));
}

#[test]
fn a_missing_set_is_reported_apart_and_the_others_still_load() {
    for gone in SET_DIRS {
        let sounds = TestDir::new("piano-loader-one-gone");
        for name in SET_DIRS.into_iter().filter(|name| *name != gone) {
            std::fs::create_dir(sounds.join(name)).expect("folder");
            write_set(&sounds.join(name));
        }
        let sets = load_sets_in(sounds.path());
        let failures: Vec<_> = sets
            .sets
            .iter()
            .zip(SET_DIRS)
            .filter_map(|(r, name)| r.as_ref().err().map(|f| (name, f.path.clone())))
            .collect();
        assert_eq!(failures, [(gone, sounds.join(gone))]);
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_clap_finds_the_sounds_beside_the_real_file() {
    let real = TestDir::new("piano-loader-real");
    std::fs::create_dir(real.join("x86_64")).expect("folder");
    std::fs::write(real.join("x86_64/piano.clap"), b"").expect("file");
    let links = TestDir::new("piano-loader-links");
    std::os::unix::fs::symlink(real.join("x86_64/piano.clap"), links.join("piano.clap"))
        .expect("link");
    let expected = std::fs::canonicalize(real.path())
        .expect("real")
        .join("sounds");
    assert_eq!(sounds_dir(&links.join("piano.clap")), Some(expected));
}

#[test]
fn in_the_repository_layout_the_sounds_sit_beside_the_clap_folder() {
    let plugin = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR")).expect("plugin folder");
    let clap = plugin.join("x86_64-unknown-linux-gnu/piano.clap");
    assert_eq!(sounds_dir(&clap), Some(plugin.join("sounds")));
    assert_eq!(sounds_dir(&plugin.join("no/such.clap")), None);
}
