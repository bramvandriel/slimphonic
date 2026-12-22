use super::*;
use test_tmp::TestDir;

fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn the_polled_cache_stats_only_what_was_used() {
    let dir = TestDir::new("used");
    let (used, idle) = (dir.join("used.txt"), dir.join("idle.txt"));
    std::fs::write(&used, "a").unwrap();
    std::fs::write(&idle, "a").unwrap();
    let mut cache = PolledCache::default();
    cache.get_or_load(&used, || read_text(&used));
    cache.get_or_load(&idle, || read_text(&idle));
    assert!(cache.sweep(10.0).is_empty(), "nothing changed yet");

    // Only `used` is read again before the next sweep; both files change.
    cache.get_or_load(&used, || unreachable!("cached"));
    std::fs::write(&used, "longer").unwrap();
    std::fs::write(&idle, "longer").unwrap();
    assert!(cache.sweep(11.0).is_empty(), "too soon: nothing is statted");
    assert_eq!(
        cache.sweep(14.1),
        vec![used.clone()],
        "the unused one is dropped unseen"
    );
    assert_eq!(cache.get_or_load(&used, || read_text(&used)), "longer");
    assert_eq!(
        cache.get_or_load(&idle, || read_text(&idle)),
        "longer",
        "dropped, so read afresh"
    );
}

#[test]
fn a_cached_value_is_read_once_until_invalidated_or_its_file_changes() {
    let dir = TestDir::new("once");
    let file = dir.join("f.txt");
    std::fs::write(&file, "one").unwrap();
    let mut cache = PolledCache::default();
    let mut reads = 0;
    for _ in 0..50 {
        cache.get_or_load(&file, || {
            reads += 1;
            read_text(&file)
        });
    }
    assert_eq!(reads, 1);
    cache.invalidate(dir.path());
    cache.get_or_load(&file, || {
        reads += 1;
        read_text(&file)
    });
    assert_eq!(reads, 2, "invalidating a folder forgets what is under it");
}

#[test]
fn a_value_built_from_several_files_is_read_again_when_any_changes() {
    let dir = TestDir::new("several");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "1").unwrap();
    std::fs::write(&b, "1").unwrap();
    let key = dir.join("both");
    let watch = || vec![a.clone(), b.clone()];
    let mut cache = PolledCache::default();
    cache.get_or_load_watching(&key, watch, || 1);
    std::fs::write(&b, "22").unwrap();
    assert_eq!(cache.sweep(10.0), vec![key.clone()]);
    assert_eq!(*cache.get_or_load_watching(&key, watch, || 2), 2);
}

#[test]
fn a_folder_listing_leaves_hidden_entries_out_but_reads_a_hidden_folder_given_directly() {
    let dir = TestDir::new("hidden");
    std::fs::create_dir(dir.join(".hidden_dir")).unwrap();
    std::fs::create_dir(dir.join("seen_dir")).unwrap();
    for file in [".hidden.wav", "seen.wav", ".hidden_dir/inside.wav"] {
        std::fs::write(dir.join(file), "x").unwrap();
    }
    let names = |folder: &Path| {
        let mut names: Vec<_> = read_dir_entries(folder)
            .iter()
            .map(|(p, is_dir)| {
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    *is_dir,
                )
            })
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        names(&dir),
        [("seen.wav".into(), false), ("seen_dir".into(), true)]
    );
    assert_eq!(
        names(&dir.join(".hidden_dir")),
        [("inside.wav".into(), false)]
    );
}
