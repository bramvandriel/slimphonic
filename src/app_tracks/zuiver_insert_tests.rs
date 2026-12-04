//! Zuiver's Notes start from the song's key when the effect is inserted, and only then: paste,
//! duplicate, undo, redo and a project load restore the slot's own notes.

use crate::computer_keyboard::KeyboardScale;
use crate::effects::{find_control, EffectSlot};
use crate::{AnyPluginInfo, EffectChainId, InstrumentKind, SlimphonicApp};
use std::path::PathBuf;
use std::sync::Arc;

/// A temp project folder, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("slim_zuiver_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn zuiver() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_zuiver", "zuiver.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled Zuiver scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

/// An app with one track, its key set.
fn app_in(key: (u8, KeyboardScale)) -> (SlimphonicApp, usize) {
    let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    app.key = key;
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    (app, idx)
}

fn insert(app: &mut SlimphonicApp, idx: usize) -> Arc<EffectSlot> {
    let handle = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&handle.effects, &zuiver());
    handle
        .effects
        .snapshot()
        .last()
        .expect("Zuiver loaded")
        .clone()
}

/// Zuiver's Notes in its own saved state (parameter 0 after the 12-byte header of magic,
/// version and count), after the host delivered the control's value: what the plugin itself
/// holds, not only the control's mirror.
fn plugin_notes(slot: &EffectSlot) -> u32 {
    let state = slot
        .save_state(None)
        .expect("Zuiver saves")
        .into_clap()
        .expect("a CLAP state");
    f64::from_le_bytes(state[12..20].try_into().unwrap()) as u32
}

/// The control's Notes, which the plugin's own state must agree with.
fn notes(slot: &EffectSlot) -> u32 {
    let control = find_control(&slot.controls, "Notes")
        .expect("Zuiver has Notes")
        .value
        .get() as u32;
    assert_eq!(
        plugin_notes(slot),
        control,
        "the plugin holds what the control says"
    );
    control
}

/// The pitch classes as Zuiver's Notes bits, bit 0 = C.
fn mask(pitch_classes: &[u32]) -> u32 {
    pitch_classes.iter().fold(0, |m, pc| m | 1 << pc)
}

#[test]
fn inserting_zuiver_sets_notes_from_the_song_key() {
    for (key, expected) in [
        // C major: C D E F G A B.
        ((0, KeyboardScale::Major), mask(&[0, 2, 4, 5, 7, 9, 11])),
        // D minor: D E F G A Bb C.
        (
            (2, KeyboardScale::NaturalMinor),
            mask(&[2, 4, 5, 7, 9, 10, 0]),
        ),
        // A major, three sharps: A B C# D E F# G#.
        ((9, KeyboardScale::Major), mask(&[9, 11, 1, 2, 4, 6, 8])),
    ] {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_in(key);
            let slot = insert(&mut app, idx);
            assert_eq!(notes(&slot), expected, "{key:?}");
        });
    }
}

#[test]
fn inserting_zuiver_is_one_undo_step_and_redo_keeps_the_notes() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_in((0, KeyboardScale::Major));
        let handle = app.tracks[idx].track.clone();
        let mark = app.undo_mark();
        insert(&mut app, idx);
        assert!(app.made_step_since(mark));
        app.undo();
        assert!(
            handle.effects.snapshot().is_empty(),
            "one undo removes the effect"
        );
        app.redo();
        let slot = handle
            .effects
            .snapshot()
            .last()
            .expect("redo restores it")
            .clone();
        assert_eq!(notes(&slot), mask(&[0, 2, 4, 5, 7, 9, 11]));
    });
}

#[test]
fn notes_never_follow_a_later_song_key_change() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_in((0, KeyboardScale::Major));
        let slot = insert(&mut app, idx);
        app.key = (2, KeyboardScale::NaturalMinor);
        assert_eq!(notes(&slot), mask(&[0, 2, 4, 5, 7, 9, 11]));
    });
}

#[test]
fn pasting_or_duplicating_zuiver_keeps_its_own_notes() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_in((0, KeyboardScale::Major));
        let other = app.add_track(InstrumentKind::TriadicSynth);
        let slot = insert(&mut app, idx);
        let own = mask(&[0, 4, 7]);
        find_control(&slot.controls, "Notes")
            .unwrap()
            .value
            .set(own as f32);
        app.key = (2, KeyboardScale::NaturalMinor);
        let from = EffectChainId::Track(app.tracks[idx].id);
        let to = EffectChainId::Track(app.tracks[other].id);
        assert!(app.copy_effect_to(from, slot.id, to));
        let copy = app.tracks[other].track.effects.snapshot()[0].clone();
        assert_eq!(notes(&copy), own);
    });
}

#[test]
fn loading_a_project_keeps_the_saved_notes() {
    crate::settings::with_temp_config_home(|| {
        let dir = Dir::new("project");
        let (mut app, idx) = app_in((0, KeyboardScale::Major));
        let slot = insert(&mut app, idx);
        let own = mask(&[1, 3, 6, 8, 10]);
        find_control(&slot.controls, "Notes")
            .unwrap()
            .value
            .set(own as f32);
        app.save_project_as(dir.0.clone(), None).expect("saves");
        app.key = (2, KeyboardScale::NaturalMinor);
        app.open_project(dir.0.clone()).expect("reopens");
        let reopened = app.tracks[0].track.effects.snapshot()[0].clone();
        assert_eq!(notes(&reopened), own);
    });
}

#[test]
fn a_fresh_zuiver_opens_on_fixed_with_the_song_key_as_its_notes() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_in((0, KeyboardScale::Major));
        let slot = insert(&mut app, idx);
        assert_eq!(
            find_control(&slot.controls, "MIDI").unwrap().value.get(),
            0.0
        );
        assert_eq!(notes(&slot), mask(&[0, 2, 4, 5, 7, 9, 11]));
    });
}
