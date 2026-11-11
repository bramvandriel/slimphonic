use super::*;

/// A scratch folder removed on drop, even when an assert fails.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_polled_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn the_polled_cache_stats_only_what_was_used() {
    let dir = Scratch::new("used");
    let (used, idle) = (dir.0.join("used.txt"), dir.0.join("idle.txt"));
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
    assert!(cache.peek(&idle).is_none() && cache.peek(&used).is_none());
    assert_eq!(cache.get_or_load(&used, || read_text(&used)), "longer");
}

#[test]
fn a_cached_value_is_read_once_until_invalidated_or_its_file_changes() {
    let dir = Scratch::new("once");
    let file = dir.0.join("f.txt");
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
    cache.invalidate(&dir.0);
    cache.get_or_load(&file, || {
        reads += 1;
        read_text(&file)
    });
    assert_eq!(reads, 2, "invalidating a folder forgets what is under it");
}

#[test]
fn a_value_built_from_several_files_is_read_again_when_any_changes() {
    let dir = Scratch::new("several");
    let (a, b) = (dir.0.join("a.txt"), dir.0.join("b.txt"));
    std::fs::write(&a, "1").unwrap();
    std::fs::write(&b, "1").unwrap();
    let key = dir.0.join("both");
    let watch = || vec![a.clone(), b.clone()];
    let mut cache = PolledCache::default();
    cache.get_or_load_watching(&key, watch, || 1);
    std::fs::write(&b, "22").unwrap();
    assert_eq!(cache.sweep(10.0), vec![key.clone()]);
    assert_eq!(*cache.get_or_load_watching(&key, watch, || 2), 2);
}
