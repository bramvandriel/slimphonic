//! The Meter Bridge's session side: "Add reference track" adding the plugin to Master, Follow, and
//! what is saved of it. The tap is in `audio/bus_routing_tests/pair_tap_tests.rs`, the picker in
//! `ui/effects_ui/source_pickers_tests.rs`, the file drop in `ui/tracks/actions.rs`.

use crate::app_ab_tests::app_with_engine;
use crate::audio_backend::fake::FakeDriver;
use crate::effects::{BundledEffectKind, EffectSlot, MAX_CHAIN_LEN};
use crate::SlimphonicApp;
use std::sync::Arc;
use test_tmp::TestDir;

pub(crate) fn master_slots(app: &SlimphonicApp) -> Vec<Arc<EffectSlot>> {
    app.audio.as_ref().unwrap().master_effects.snapshot()
}

pub(crate) fn bridges(app: &SlimphonicApp) -> Vec<Arc<EffectSlot>> {
    master_slots(app)
        .into_iter()
        .filter(|s| s.source.bundled_kind() == Some(BundledEffectKind::MeterBridge))
        .collect()
}

/// An app with `references` Reference tracks (the first adds the Bridge); their ids.
fn song(references: usize) -> (SlimphonicApp, FakeDriver, Vec<u64>) {
    let (mut app, driver) = app_with_engine();
    let ids = (0..references)
        .map(|_| {
            let idx = app.add_reference_track();
            app.tracks[idx].id
        })
        .collect();
    (app, driver, ids)
}

/// One frame's worth of what the session does every frame: the A/B and Follow passes, then the
/// routing's publish to the engine.
fn frame(app: &mut SlimphonicApp) {
    app.settle_ab();
    app.settle_meter_bridges();
    app.stage_routes();
}

fn select_reference(app: &mut SlimphonicApp, id: u64) {
    let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
    app.select_track(idx);
}

#[test]
fn add_reference_track_adds_the_bridge_at_the_end_of_master_and_picks_follow_in_one_undo_step() {
    let (mut app, _driver) = app_with_engine();
    let (tracks, depth) = (app.tracks.len(), app.undo.undo_stack.len());
    app.add_reference_track();
    assert_eq!(app.tracks.len(), tracks + 1);
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    let slots = master_slots(&app);
    assert_eq!(slots.len(), 1);
    let bridge = slots.last().unwrap();
    assert_eq!(
        bridge.source.bundled_kind(),
        Some(BundledEffectKind::MeterBridge)
    );
    assert_eq!(bridge.follows_reference(), Some(true));

    app.undo();
    assert_eq!(app.tracks.len(), tracks, "the track went");
    assert!(master_slots(&app).is_empty(), "and the Bridge with it");
    app.redo();
    assert_eq!(app.tracks.len(), tracks + 1);
    assert_eq!(bridges(&app).len(), 1, "both came back");
    assert_eq!(bridges(&app)[0].follows_reference(), Some(true));
}

#[test]
fn the_bridge_goes_after_the_effects_master_already_has() {
    let (mut app, _driver) = app_with_engine();
    let existing = filler_slot();
    app.audio
        .as_ref()
        .unwrap()
        .master_effects
        .edit(|chain| chain.push(existing.clone()));
    app.add_reference_track();
    let slots = master_slots(&app);
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0].id, existing.id);
    assert_eq!(slots[1].follows_reference(), Some(true));
}

fn filler_slot() -> Arc<EffectSlot> {
    crate::ui::panel_probe::probe_effect_slot("Filler", Vec::new())
}

#[test]
fn a_full_master_chain_adds_the_track_alone_and_says_so() {
    let (mut app, _driver) = app_with_engine();
    app.audio
        .as_ref()
        .unwrap()
        .master_effects
        .edit(|chain| chain.extend((0..MAX_CHAIN_LEN).map(|_| filler_slot())));
    let tracks = app.tracks.len();
    app.add_reference_track();
    assert_eq!(app.tracks.len(), tracks + 1, "the reference is there");
    assert_eq!(master_slots(&app).len(), MAX_CHAIN_LEN);
    assert!(bridges(&app).is_empty());
    assert_eq!(
        app.status.text(),
        Some("Master's effect chain is full; the reference was added without Slim Meter Bridge.")
    );
}

#[test]
fn a_bridge_already_on_master_is_left_as_it_is() {
    let (mut app, _driver, _ids) = song(1);
    let bridge = bridges(&app).remove(0);
    bridge.set_follows_reference(Some(false));
    app.add_reference_track();
    let after = bridges(&app);
    assert_eq!(after.len(), 1, "no second Bridge");
    assert_eq!(after[0].id, bridge.id);
    assert_eq!(
        after[0].follows_reference(),
        Some(false),
        "its flag is untouched"
    );
    assert_eq!(master_slots(&app).len(), 1);
}

#[test]
fn a_following_bridge_compares_with_the_selected_and_the_ab_switched_reference() {
    let (mut app, _driver, ids) = song(2);
    let bridge = bridges(&app).remove(0);
    select_reference(&mut app, ids[0]);
    frame(&mut app);
    assert_eq!(bridge.sidechain_source(), Some(ids[0]), "the selected one");
    app.set_ab(Some(ids[1]));
    frame(&mut app);
    assert_eq!(
        bridge.sidechain_source(),
        Some(ids[1]),
        "the one switched to"
    );
    // Another row, then this one again: a new selection counts.
    app.selection = crate::Selection::None;
    frame(&mut app);
    select_reference(&mut app, ids[0]);
    frame(&mut app);
    assert_eq!(bridge.sidechain_source(), Some(ids[0]), "a click back");
}

#[test]
fn following_is_no_undo_step_and_saves_nothing_but_the_flag() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _driver, ids) = song(2);
        let rig = TestDir::new("bridge-follow-saves");
        app.save_project_as(rig.to_path_buf(), None).expect("saves");
        let bridge = bridges(&app).remove(0);
        let saved = |app: &mut SlimphonicApp| {
            app.save_project(crate::app_state::SaveTier::Manual)
                .unwrap();
            saved_bridge_text(rig.path())
        };
        let before_text = saved(&mut app);
        assert!(
            before_text.contains("\"follows_reference\":true"),
            "{before_text}"
        );
        assert!(before_text.contains("\"sidechain_source_track_id\":null"));
        let (depth, pair) = (app.undo.undo_stack.len(), app.change_pair());

        select_reference(&mut app, ids[0]);
        frame(&mut app);
        app.set_ab(Some(ids[1]));
        frame(&mut app);
        assert_eq!(bridge.sidechain_source(), Some(ids[1]), "it follows");
        assert_eq!(app.undo.undo_stack.len(), depth, "no undo step");
        assert_eq!(app.change_pair(), pair, "the song is not changed");
        assert_eq!(
            saved(&mut app),
            before_text,
            "the saved slot is the same bytes"
        );
    });
}

/// The saved JSON of the Bridge's slot, found by its flag in the project folder.
fn saved_bridge_text(dir: &std::path::Path) -> String {
    fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "versions") {
                    walk(&path, found);
                }
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                if let Some(at) = text.find("\"follows_reference\"") {
                    let start = text[..at].rfind("\"bypassed\"").unwrap_or(at);
                    found.push(text[start..].chars().take(160).collect());
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, &mut found);
    assert_eq!(found.len(), 1, "one saved Bridge: {found:?}");
    found.remove(0)
}

#[test]
fn the_follow_flag_round_trips() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _driver, ids) = song(1);
        let rig = TestDir::new("bridge-follow-round-trip");
        let bridge = bridges(&app).remove(0);
        bridge.set_follows_reference(Some(false));
        bridge.set_source(crate::effects::SlotInput::Sidechain, Some(ids[0]));
        app.save_project_as(rig.to_path_buf(), None).expect("saves");
        app.open_project(rig.to_path_buf()).expect("reopens");
        let bridge = bridges(&app).remove(0);
        assert_eq!(bridge.follows_reference(), Some(false), "fixed");
        assert_eq!(
            bridge.chosen(crate::effects::SlotInput::Sidechain),
            Some(ids[0])
        );

        bridge.set_follows_reference(Some(true));
        bridge.set_source(crate::effects::SlotInput::Sidechain, None);
        app.save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        app.open_project(rig.to_path_buf()).expect("reopens");
        let bridge = bridges(&app).remove(0);
        assert_eq!(bridge.follows_reference(), Some(true), "following");
        assert_eq!(bridge.chosen(crate::effects::SlotInput::Sidechain), None);
    });
}

#[test]
fn after_reopening_a_following_bridge_shows_the_song_alone() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _driver, ids) = song(1);
        let rig = TestDir::new("bridge-follow-reopen");
        select_reference(&mut app, ids[0]);
        frame(&mut app);
        assert_eq!(bridges(&app)[0].sidechain_source(), Some(ids[0]));
        app.save_project_as(rig.to_path_buf(), None).expect("saves");
        app.open_project(rig.to_path_buf()).expect("reopens");
        frame(&mut app);
        let bridge = bridges(&app).remove(0);
        assert_eq!(bridge.follows_reference(), Some(true));
        assert_eq!(bridge.sidechain_source(), None, "the song alone");
        // The first click on a reference after opening points it again.
        select_reference(&mut app, ids[0]);
        frame(&mut app);
        assert_eq!(bridge.sidechain_source(), Some(ids[0]));
    });
}

#[test]
fn settling_the_bridges_allocates_nothing_without_a_bridge() {
    let (mut app, _driver) = app_with_engine();
    let idx = app.add_track_with_name("Bass".into());
    app.tracks[idx]
        .track
        .effects
        .edit(|s| s.push(filler_slot()));
    app.audio
        .as_ref()
        .unwrap()
        .master_effects
        .edit(|s| s.push(filler_slot()));
    app.settle_meter_bridges();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    app.settle_meter_bridges();
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
}

/// Saves a song with a Bridge on Master (and a Gate after it when `with_gate`), lets `edit`
/// change the saved text, reopens it; the app and the status line's text.
fn reopened_with(
    with_gate: bool,
    edit: impl FnOnce(&mut serde_json::Value),
) -> (SlimphonicApp, String) {
    let (mut app, _driver, _) = song(1);
    if with_gate {
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(Arc::new(info)));
    }
    let rig = TestDir::new("bridge-load-edit");
    app.save_project_as(rig.to_path_buf(), None).expect("saves");
    crate::project::edit_piece(&rig.path().join(crate::project::pieces::MASTER_FILE), edit);
    app.open_project(rig.to_path_buf()).expect("reopens");
    let text = app.status.text().unwrap_or_default().to_string();
    (app, text)
}

#[test]
fn a_follow_flag_with_a_saved_pick_loads_as_follow_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let (app, text) = reopened_with(false, |json| {
            let slot = &mut json["master_effects"][0];
            slot["follows_reference"] = true.into();
            slot["sidechain_source_track_id"] = 5.into();
        });
        let bridge = bridges(&app).remove(0);
        assert_eq!(bridge.follows_reference(), Some(true));
        assert_eq!(bridge.chosen(crate::effects::SlotInput::Sidechain), None);
        assert_eq!(text.matches("follows the reference").count(), 1, "{text}");
    });
}

#[test]
fn a_follow_flag_on_another_effect_is_dropped_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let (app, text) = reopened_with(true, |json| {
            json["master_effects"][1]["follows_reference"] = true.into();
        });
        assert_eq!(master_slots(&app)[1].follows_reference(), None);
        assert_eq!(text.matches("without being one").count(), 1, "{text}");
    });
}
