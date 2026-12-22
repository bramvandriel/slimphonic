//! Test-only: the Browser's list navigation, ranking and file stepping helpers.

use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;

#[test]
fn prefix_matches_come_first_alphabetically_then_substring_matches() {
    // "Bram" ranks BramAaa/BramBbb/Bramsterdam ahead of "Different
    // than Bram"/"Similar to Bram", each group alphabetical.
    let items = [
        "Bramsterdam filter",
        "Different than Bram filter",
        "BramBbb filter",
        "Similar to Bram filter",
        "BramAaa filter",
    ];
    let ranked: Vec<&str> = filter_and_rank(&items, "Bram", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec![
            "BramAaa filter",
            "BramBbb filter",
            "Bramsterdam filter",
            "Different than Bram filter",
            "Similar to Bram filter"
        ]
    );
}

#[test]
fn matching_is_case_insensitive() {
    let items = ["REVERB", "delay", "Bram Reverb"];
    let ranked: Vec<&str> = filter_and_rank(&items, "reverb", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(ranked, vec!["REVERB", "Bram Reverb"]);
}

#[test]
fn empty_query_returns_everything_unranked() {
    let items = ["Zebra", "Apple", "Mango"];
    let ranked: Vec<&str> = filter_and_rank(&items, "", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Zebra", "Apple", "Mango"],
        "an empty query shouldn't reorder anything"
    );
}

#[test]
fn no_matches_returns_empty() {
    let items = ["Zebra", "Apple"];
    assert!(filter_and_rank(&items, "xyz", |s| s).is_empty());
}

/// One character behaves like an empty query; two starts filtering.
#[test]
fn a_single_character_query_does_not_filter_yet() {
    let items = ["Kick", "Snare", "Hat"];
    let ranked: Vec<&str> = filter_and_rank(&items, "K", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Kick", "Snare", "Hat"],
        "one character shouldn't filter or reorder anything yet"
    );

    let ranked: Vec<&str> = filter_and_rank(&items, "Ki", |s| s)
        .into_iter()
        .copied()
        .collect();
    assert_eq!(
        ranked,
        vec!["Kick"],
        "two characters should start filtering as usual"
    );
}

/// `active: false` must be a genuine no-op, so a stray Enter (e.g.
/// confirming a rename) never activates a stale selection.
#[test]
fn inactive_ignores_enter_and_arrows_and_leaves_selection_untouched() {
    let ctx = crate::fonts::context();
    let order = leaves(["a", "b", "c"]);
    let mut selected = Some(PathBuf::from("a"));
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut result = (false, false);
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        let ctx = &ui.ctx().clone();
        let out = handle_tree_navigation(ctx, &order, &mut selected, BrowserKeys::NONE);
        result = (out.enter, out.moved);
    });
    assert_eq!(result, (false, false), "an inactive Browser must report neither Enter nor a move, regardless of what was actually pressed");
    assert_eq!(
        selected,
        Some(PathBuf::from("a")),
        "the selection itself must stay exactly where it was"
    );
}

/// The same key event with every key allowed behaves normally.
#[test]
fn active_still_reports_enter_and_moves_the_selection() {
    let ctx = crate::fonts::context();
    let order = leaves(["a", "b", "c"]);
    let mut selected = Some(PathBuf::from("a"));
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut result = (false, false);
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        let ctx = &ui.ctx().clone();
        let out = handle_tree_navigation(ctx, &order, &mut selected, BrowserKeys::ALL);
        result = (out.enter, out.moved);
    });
    assert_eq!(result, (true, true));
    assert_eq!(selected, Some(PathBuf::from("b")));
}

/// Enter and Down in one frame, through `handle_tree_navigation` with `keys`.
fn enter_and_down(keys: BrowserKeys) -> ((bool, bool), Option<PathBuf>) {
    let ctx = crate::fonts::context();
    let order = leaves(["a", "b", "c"]);
    let mut selected = Some(PathBuf::from("a"));
    let mut raw = egui::RawInput::default();
    for key in [egui::Key::Enter, egui::Key::ArrowDown] {
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
    }
    let mut result = (false, false);
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        let ctx = &ui.ctx().clone();
        let out = handle_tree_navigation(ctx, &order, &mut selected, keys);
        result = (out.enter, out.moved);
    });
    (result, selected)
}

fn leaves<const N: usize>(names: [&str; N]) -> Vec<NavRow<PathBuf>> {
    names
        .iter()
        .map(|n| NavRow::new(PathBuf::from(n), 0, None))
        .collect()
}

/// The tree of the next test: an open folder `d` with a file and a closed folder `e`, a file
/// `f` beside them.
fn tree_rows() -> Vec<NavRow<PathBuf>> {
    let row = |name: &str, depth, open| NavRow::new(PathBuf::from(name), depth, open);
    vec![
        row("d", 0, Some(true)),
        row("d/a", 1, None),
        row("e", 1, Some(false)),
        row("f", 0, None),
    ]
}

/// One frame with `key` pressed over `tree_rows()`, the selection on `at`: where it ends up and
/// the fold asked for.
fn press_on_tree(key: egui::Key, at: &str) -> (Option<PathBuf>, Option<(PathBuf, bool)>) {
    let ctx = crate::fonts::context();
    let order = tree_rows();
    let mut selected = Some(PathBuf::from(at));
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut fold = None;
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        let ctx = &ui.ctx().clone();
        fold = handle_tree_navigation(ctx, &order, &mut selected, BrowserKeys::ALL).fold;
    });
    (selected, fold)
}

#[test]
fn right_and_left_open_close_and_climb_a_tree_and_the_selection_stays_on_an_opened_folder() {
    use egui::Key::{ArrowLeft as L, ArrowRight as R, Enter};
    let at = |p: &str| Some(PathBuf::from(p));
    let fold = |p: &str, open| Some((PathBuf::from(p), open));
    // (key, selected row, row after, fold asked for)
    let table = [
        (R, "e", at("e"), fold("e", true)), // a closed folder opens, the cursor stays
        (R, "d", at("d/a"), None),          // an open one steps to its first child
        (R, "f", at("f"), None),            // a leaf has no Right
        (L, "d", at("d"), fold("d", false)), // an open folder closes
        (L, "d/a", at("d"), None),          // a child steps to its parent
        (L, "e", at("d"), None),            // a closed folder too
        (Enter, "e", at("e"), fold("e", true)), // Enter on a folder folds it
        (Enter, "d", at("d"), fold("d", false)),
    ];
    for (key, from, to, expected_fold) in table {
        assert_eq!(
            press_on_tree(key, from),
            (to, expected_fold),
            "{key:?} on {from}"
        );
    }
}

#[test]
fn the_browser_keys_follow_the_text_field_that_had_the_keyboard_when_the_frame_began() {
    let filter_box = egui::Id::new("filter box");
    let elsewhere = Some(egui::Id::new("a rename field"));
    assert_eq!(
        BrowserKeys::for_frame(true, None, filter_box, false),
        BrowserKeys::ALL,
        "no field: every key"
    );
    for chosen in [false, true] {
        assert_eq!(
            BrowserKeys::for_frame(false, None, filter_box, chosen),
            BrowserKeys::NONE,
            "an inactive Browser reads nothing"
        );
        assert_eq!(
            BrowserKeys::for_frame(true, elsewhere, filter_box, chosen),
            BrowserKeys::NONE,
            "a key typed into another field is that field's"
        );
        assert_eq!(
            BrowserKeys::for_frame(true, Some(filter_box), filter_box, chosen),
            BrowserKeys {
                arrows: true,
                enter: chosen,
                sideways: false,
            },
            "the Filter box keeps the arrows; Enter only on a row chosen from it"
        );
    }
}

#[test]
fn in_the_filter_box_the_arrows_step_but_enter_waits_for_a_row_chosen_there() {
    let filter_box = egui::Id::new("filter box");
    let keys = BrowserKeys::for_frame(true, Some(filter_box), filter_box, false);
    let (result, selected) = enter_and_down(keys);
    assert_eq!(result, (false, true), "the move, not the Enter");
    assert_eq!(selected, Some(PathBuf::from("b")));

    let keys = BrowserKeys::for_frame(true, Some(filter_box), filter_box, true);
    assert_eq!(enter_and_down(keys).0, (true, true));
}

fn files() -> Vec<PathBuf> {
    ["a", "b", "c"].iter().map(PathBuf::from).collect()
}

#[test]
fn steps_down_and_up_and_stops_at_the_ends() {
    let f = files();
    let at = |p: &str| Some(PathBuf::from(p));
    assert_eq!(step_file_selection(&f, Some(Path::new("a")), true), at("b"));
    assert_eq!(
        step_file_selection(&f, Some(Path::new("b")), false),
        at("a")
    );
    assert_eq!(step_file_selection(&f, Some(Path::new("c")), true), at("c"));
    assert_eq!(
        step_file_selection(&f, Some(Path::new("a")), false),
        at("a")
    );
}

#[test]
fn with_nothing_listed_selected_starts_at_the_near_end() {
    let f = files();
    assert_eq!(
        step_file_selection(&f, None, true),
        Some(PathBuf::from("a"))
    );
    assert_eq!(
        step_file_selection(&f, Some(Path::new("elsewhere")), false),
        Some(PathBuf::from("c"))
    );
    assert_eq!(step_file_selection(&[], None, true), None);
}

/// Every text the Browser draws this frame, with where.
pub(super) fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    frame_at(app, ctx, None, events)
}

/// `frame` at the clock time `time` (seconds), for what depends on it (the search debounce,
/// the folder sweep).
pub(super) fn frame_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: Option<f64>,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        time,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_file_browser(ui);
        // What the frame queued behind the busy cursor runs at the start of the next.
        app.run_busy_jobs(&ui.ctx().clone());
    });
    let mut texts = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts));
    texts
}

pub(super) fn lists(texts: &[(String, egui::Rect)], needle: &str) -> bool {
    texts.iter().any(|(text, _)| text.contains(needle))
}

/// Types `query` into the Samples filter, applies it at once (Enter's rule) and draws frames
/// until the libraries' indexes have arrived; returns the last frame's texts.
pub(super) fn search_for(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    query: &str,
) -> Vec<(String, egui::Rect)> {
    *app.browser_filters.get_mut(LeftTab::Samples) = query.to_string();
    app.browser_filters.settle_samples(ctx, 0.0, true);
    // Generous: a large library on a busy disk can take many seconds to index, and a timeout
    // fails here rather than handing the caller a half-built list.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let texts = frame(app, ctx, Vec::new());
        if !lists(&texts, "Indexing") && !app.sample_dir_cache.search.is_indexing() {
            return texts;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the sample index did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The search covers a library the user collapsed (its
/// `CollapsingHeader` body never runs while collapsed, so the search
/// skips the header rather than forcing it open), and once the query
/// clears the library is collapsed again, as the user left it.
#[test]
fn a_search_lists_a_collapsed_librarys_samples_and_leaves_it_collapsed() {
    let root =
        std::env::temp_dir().join(format!("slimphonic_browser_search_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    write_test_wav(&root.join("kick_drum.wav"), 44100, 441);
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries = vec![SampleLibrary::new("Drums".into(), root.clone())];

    let texts = frame(&mut app, &ctx, Vec::new());
    assert!(lists(&texts, "kick_drum"), "open by default: {texts:?}");
    let (_, header) = texts
        .iter()
        .find(|(text, _)| text == "Drums")
        .expect("the library's header")
        .clone();
    let press = |pressed| egui::Event::PointerButton {
        pos: header.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(header.center()), press(true)],
    );
    frame(&mut app, &ctx, vec![press(false)]);
    // Past the collapse animation.
    for _ in 0..30 {
        frame(&mut app, &ctx, Vec::new());
    }
    assert!(
        !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
        "collapsed by the click"
    );

    assert!(
        lists(&search_for(&mut app, &ctx, "kick"), "kick_drum"),
        "the search lists the collapsed library's sample"
    );

    app.browser_filters.get_mut(LeftTab::Samples).clear();
    for _ in 0..30 {
        frame(&mut app, &ctx, Vec::new());
    }
    assert!(
        !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
        "collapsed again once the query clears"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// `<parent>/Kicks/kick.wav` for the keyboard walk, `root` (holding `parent`) removed on drop.
struct KeyTree {
    root: PathBuf,
    folder: PathBuf,
    file: PathBuf,
}

impl KeyTree {
    fn new(root: PathBuf, parent: &Path) -> Self {
        let _ = std::fs::remove_dir_all(&root);
        let folder = parent.join("Kicks");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("kick.wav");
        write_test_wav(&file, 44100, 441);
        KeyTree { root, folder, file }
    }
}

impl Drop for KeyTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// One key press, two frames later: the browser's selected sample.
fn press_key(app: &mut SlimphonicApp, ctx: &egui::Context, key: egui::Key) -> Option<PathBuf> {
    let event = egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![event]);
    frame(app, ctx, Vec::new());
    app.browser_selection.sample.clone()
}

/// Right and Enter open `tree.folder` with the cursor staying on it, Right again, Up and Down
/// step between it and its file, Left steps out of the file and folds the folder, and Enter
/// on the file adds a track with it, as the
/// Samples tab's rows do wherever the tree lives. `open` reads whether the folder is open.
fn walk_folder_by_keys(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    tree: &KeyTree,
    open: impl Fn(&SlimphonicApp) -> bool,
) {
    let press = |app: &mut SlimphonicApp, key| press_key(app, ctx, key);
    frame(app, ctx, Vec::new());
    app.browser_active = true;
    app.browser_selection.sample = Some(tree.folder.clone());
    frame(app, ctx, Vec::new());
    let (folder, file) = (Some(tree.folder.clone()), Some(tree.file.clone()));

    assert_eq!(
        press(app, egui::Key::ArrowRight),
        folder,
        "Right opens the folder and the cursor stays on it"
    );
    assert!(open(app));
    assert_eq!(
        press(app, egui::Key::ArrowRight),
        file,
        "Right again steps in"
    );
    assert_eq!(press(app, egui::Key::ArrowUp), folder, "Up steps out");
    assert_eq!(press(app, egui::Key::ArrowDown), file, "Down steps in");
    assert_eq!(
        press(app, egui::Key::ArrowLeft),
        folder,
        "Left on the file steps out"
    );
    assert!(open(app));
    assert_eq!(
        press(app, egui::Key::ArrowLeft),
        folder,
        "Left on the folder folds it"
    );
    assert!(!open(app));
    assert_eq!(
        press(app, egui::Key::ArrowLeft),
        folder
            .as_ref()
            .and_then(|f| f.parent())
            .map(Path::to_path_buf),
        "Left on a top-level folder climbs to its library's heading"
    );
    assert_eq!(press(app, egui::Key::ArrowDown), folder);
    press(app, egui::Key::ArrowRight);
    press(app, egui::Key::ArrowRight);
    let tracks = app.tracks.len();
    assert_eq!(press(app, egui::Key::Enter), None, "the Enter is used up");
    assert_eq!(
        app.tracks.len(),
        tracks + 1,
        "Enter on the file adds a track with it"
    );
}

#[test]
fn the_keys_open_and_walk_a_folder_in_a_sample_library() {
    crate::settings::with_temp_config_home(|| {
        let root =
            std::env::temp_dir().join(format!("slimphonic_keys_library_{}", std::process::id()));
        let tree = KeyTree::new(root.clone(), &root);
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Drums".into(), tree.root.clone())];
        let folder = tree.folder.clone();
        walk_folder_by_keys(&mut app, &ctx, &tree, |app| {
            app.sample_libraries[0].expanded.contains(&folder)
        });
        app.browser_active = true;
        app.browser_selection.sample = Some(tree.root.clone());
        press_key(&mut app, &ctx, egui::Key::ArrowLeft);
        let texts = frame_at(&mut app, &ctx, Some(50.0), Vec::new());
        assert!(
            !lists(&texts, "Kicks"),
            "Left on the library heading folds it"
        );
    });
}

/// A service's downloads in the Online libraries section: `KeyTree` in its download folder.
fn service_app(tag: &str) -> (SlimphonicApp, egui::Context, KeyTree) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries.clear();
    let root = std::env::temp_dir().join(format!("slimphonic_keys_{tag}_{}", std::process::id()));
    app.online().download_root = root.clone();
    let folder = app.online().folder(0);
    let tree = KeyTree::new(root, &folder);
    // The service's own row open, as a click on its name leaves it.
    app.online().reveal = Some(0);
    (app, ctx, tree)
}

#[test]
fn the_keys_open_and_walk_a_folder_in_an_online_librarys_downloads() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, tree) = service_app("service");
        let folder = tree.folder.clone();
        walk_folder_by_keys(&mut app, &ctx, &tree, |app| {
            app.online().expanded[0].contains(&folder)
        });
    });
}

#[test]
fn a_search_lists_a_file_in_an_online_librarys_downloads() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx, tree) = service_app("search");
        assert!(lists(&search_for(&mut app, &ctx, "kick"), "kick.wav"));
        drop(tree);
    });
}
