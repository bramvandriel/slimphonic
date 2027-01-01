//! Test-only: the Samples search through real frames: the memo, the debounce, the folder
//! sweep, Rescan and the first search's "Indexing…".

use super::navigation_tests::{frame, frame_at, lists, search_for};
use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use test_tmp::TestDir;

/// A library folder under the system temp dir, removed when the rig drops.
struct Rig(TestDir);

impl Rig {
    fn new(tag: &str) -> Self {
        Self(TestDir::new(&format!("slimphonic_sample_search_{tag}")))
    }

    fn wav(&self, name: &str) {
        write_test_wav(&self.0.join(name), 44100, 441);
    }
}

fn app_with_library(rig: &Rig, ctx: &egui::Context) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries = vec![SampleLibrary::new("Drums".into(), rig.0.to_path_buf())];
    app
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn an_unchanged_query_does_no_work_on_later_frames() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("memo");
        rig.wav("kick_drum.wav");
        let ctx = crate::fonts::context();
        let mut app = app_with_library(&rig, &ctx);
        assert!(lists(&search_for(&mut app, &ctx, "kick"), "kick_drum"));
        let ranks = app.sample_dir_cache.search.ranks;
        assert_eq!(ranks, 1, "ranked once for the one query");
        for _ in 0..5 {
            assert!(lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"));
        }
        assert_eq!(app.sample_dir_cache.search.ranks, ranks);
    });
}

#[test]
fn typing_applies_the_query_200_ms_after_the_last_key_and_at_once_on_enter() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("debounce");
        rig.wav("kick_drum.wav");
        let ctx = crate::fonts::context();
        let mut app = app_with_library(&rig, &ctx);
        let applied =
            |app: &SlimphonicApp| app.browser_filters.applied(LeftTab::Samples).to_string();

        frame_at(&mut app, &ctx, Some(1.0), Vec::new());
        app.browser_filters
            .get_mut(LeftTab::Samples)
            .push_str("kic");
        frame_at(&mut app, &ctx, Some(1.1), Vec::new());
        assert_eq!(applied(&app), "", "typed, not yet applied");
        app.browser_filters.get_mut(LeftTab::Samples).push('k');
        frame_at(&mut app, &ctx, Some(1.25), Vec::new());
        assert_eq!(applied(&app), "", "another key restarts the wait");
        frame_at(&mut app, &ctx, Some(1.4), Vec::new());
        assert_eq!(applied(&app), "", "150 ms after the last key");
        frame_at(&mut app, &ctx, Some(1.46), Vec::new());
        assert_eq!(applied(&app), "kick", "210 ms after the last key");

        app.browser_filters.get_mut(LeftTab::Samples).push('x');
        frame_at(&mut app, &ctx, Some(2.0), Vec::new());
        assert_eq!(applied(&app), "kick");
        frame_at(&mut app, &ctx, Some(2.01), vec![key(egui::Key::Enter)]);
        assert_eq!(applied(&app), "kickx", "Enter applies at once");
    });
}

#[test]
fn the_folder_sweep_runs_every_4_seconds_only_while_idle_and_only_for_tree_folders() {
    let rig = Rig::new("sweep");
    rig.wav("one.wav");
    let tree = rig.0.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let mut cache = SampleDirCache::default();
    let pause = || std::thread::sleep(std::time::Duration::from_millis(30));
    let wavs = |cache: &mut SampleDirCache, dir: &Path| cache.listing(dir).1.len();

    assert_eq!(wavs(&mut cache, &tree), 0);
    pause();
    write_test_wav(&tree.join("a.wav"), 44100, 441);
    cache.refresh(100.0, false);
    assert_eq!(wavs(&mut cache, &tree), 0, "playing: no sweep");
    cache.refresh(100.0, true);
    assert_eq!(
        wavs(&mut cache, &tree),
        1,
        "idle: the changed folder is read again"
    );

    pause();
    write_test_wav(&tree.join("b.wav"), 44100, 441);
    cache.refresh(102.0, true);
    assert_eq!(wavs(&mut cache, &tree), 1, "2 s later: too soon");
    cache.refresh(104.1, true);
    assert_eq!(wavs(&mut cache, &tree), 2, "4 s later: swept");

    // A folder listed since the last sweep is kept and read again by it.
    pause();
    write_test_wav(&tree.join("c.wav"), 44100, 441);
    cache.refresh(108.2, true);
    assert_eq!(
        wavs(&mut cache, &tree),
        3,
        "drawn since the last sweep: kept and swept"
    );
}

#[test]
fn rescan_finds_a_new_file_and_a_search_shows_it() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("rescan");
        rig.wav("kick_one.wav");
        let ctx = crate::fonts::context();
        let mut app = app_with_library(&rig, &ctx);
        assert!(lists(&search_for(&mut app, &ctx, "kick"), "kick_one"));
        rig.wav("kick_two.wav");
        assert!(
            !lists(&frame(&mut app, &ctx, Vec::new()), "kick_two"),
            "nothing watches the folder"
        );
        app.sample_dir_cache.rescan(rig.0.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut texts = frame(&mut app, &ctx, Vec::new());
        while !lists(&texts, "kick_two") && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            texts = frame(&mut app, &ctx, Vec::new());
        }
        assert!(lists(&texts, "kick_two"), "{texts:?}");
        assert!(lists(&texts, "kick_one"));
    });
}

#[test]
fn the_first_search_shows_indexing_and_then_the_results() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("indexing");
        rig.wav("kick_drum.wav");
        let ctx = crate::fonts::context();
        let mut app = app_with_library(&rig, &ctx);
        *app.browser_filters.get_mut(LeftTab::Samples) = "kick".into();
        app.browser_filters.settle_samples(&ctx, 0.0, true);
        let first = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&first, "Indexing"), "{first:?}");
        assert!(!lists(&first, "kick_drum"));
        let done = search_for(&mut app, &ctx, "kick");
        assert!(!lists(&done, "Indexing"));
        assert!(lists(&done, "kick_drum"));
        assert!(!app.sample_dir_cache.search.is_indexing());
    });
}

#[cfg(unix)]
/// The scroll to a file renamed during a search waits until the rebuilt index lists it.
#[test]
fn a_rename_during_a_search_scrolls_once_the_new_name_is_listed() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("rename");
        rig.wav("kick a.wav");
        let ctx = crate::fonts::context();
        let mut app = app_with_library(&rig, &ctx);
        search_for(&mut app, &ctx, "kick");
        let old = rig.0.join("kick a.wav");
        app.browser_selection.sample = Some(old.clone());
        app.rename_sample_file(&old, "kick z.wav").unwrap();
        for _ in 0..200 {
            let listed = lists(&frame(&mut app, &ctx, Vec::new()), "kick z");
            assert_eq!(app.browser_selection.scroll_to_selection, !listed);
            if listed {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the new name was never listed");
    });
}

#[cfg(unix)]
#[test]
fn a_symlink_back_up_the_tree_is_indexed_once_and_the_walk_ends() {
    let rig = Rig::new("loop");
    std::fs::create_dir_all(rig.0.join("a")).unwrap();
    rig.wav("a/kick.wav");
    std::os::unix::fs::symlink(rig.0.path(), rig.0.join("a/up")).unwrap();
    let audio: super::FileTest = std::sync::Arc::new(|path: &Path| FileKind::Audio.is(path));
    let files = super::sample_search::scan(rig.0.path(), &audio).files;
    assert_eq!(files.len(), 1, "the looped folder is walked once");
}

/// A file list costs what is in view, not what matched or what the folder holds.
#[test]
fn twenty_thousand_hits_or_files_lay_out_only_the_visible_rows() {
    let rig = Rig::new("many_hits");
    for i in 0..20_000 {
        std::fs::File::create(rig.0.join(format!("kick_{i:05}.wav"))).unwrap();
    }
    let ctx = crate::fonts::context();
    let mut app = app_with_library(&rig, &ctx);
    // A label out of view paints nothing but is still laid out: count the laid-out texts.
    let laid_out = |what: &str, texts: Vec<(String, egui::Rect)>| {
        assert!(lists(&texts, "kick_00000"), "{what}: {texts:?}");
        let galleys = ctx.fonts(|fonts| fonts.num_galleys_in_cache());
        assert!(
            galleys < 500,
            "only the rows in view, got {galleys} ({what})"
        );
    };
    laid_out("search", search_for(&mut app, &ctx, "kick"));
    app.browser_filters.get_mut(LeftTab::Samples).clear();
    app.browser_filters.settle_samples(&ctx, 0.0, true);
    frame(&mut app, &ctx, Vec::new());
    laid_out("folder", frame(&mut app, &ctx, Vec::new()));
}

/// The keyboard order holds every hit, laid out or not, and the view follows the selection.
#[test]
fn arrow_keys_still_step_through_every_hit() {
    let rig = Rig::new("arrow_hits");
    for i in 0..200 {
        rig.wav(&format!("kick_{i:03}.wav"));
    }
    let ctx = crate::fonts::context();
    let mut app = app_with_library(&rig, &ctx);
    app.browser_active = true;
    search_for(&mut app, &ctx, "kick");
    for _ in 0..200 {
        frame(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
    }
    let selected = app.browser_selection.sample.clone().expect("a selection");
    assert!(
        selected.ends_with("kick_199.wav"),
        "reached the last hit: {selected:?}"
    );
    // The scroll request lands a frame or two after the last step.
    let mut texts = Vec::new();
    for _ in 0..3 {
        texts = frame(&mut app, &ctx, Vec::new());
    }
    assert!(lists(&texts, "kick_199"), "scrolled the last hit into view");
    assert!(
        !lists(&texts, "kick_005"),
        "and the top rows out of the laid-out range"
    );
}

#[test]
fn a_long_library_name_stays_on_one_line_in_the_search_results() {
    let rig = Rig::new("long_name");
    rig.wav("kick_drum.wav");
    let ctx = crate::fonts::context();
    let mut heading_heights = Vec::new();
    // The long name is far wider than the Browser, whatever its width.
    for name in ["Drums", &"Ultrasonic - Oxygen EDM Sample Pack ".repeat(4)] {
        let mut app = app_with_library(&rig, &ctx);
        app.sample_libraries[0].name = name.to_string();
        let texts = search_for(&mut app, &ctx, "kick");
        let heading = texts
            .iter()
            .find(|(t, _)| t.starts_with(&name[..5]))
            .expect("heading");
        heading_heights.push(heading.1.height());
    }
    assert_eq!(heading_heights[0], heading_heights[1]);
}
