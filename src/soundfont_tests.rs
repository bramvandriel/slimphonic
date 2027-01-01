//! The SoundFont Player in the app: loading through it and what it says.

use super::*;
use crate::app_ab_tests::app_with_engine;
use crate::audio_backend::fake::FakeDriver;
use crate::file_kind::preset_path;
use crate::param_undo::StateAccess;
use crate::plugin_source::PluginSource;
use crate::ui::effects_ui::InstrumentPresetHost;
use crate::ui::export_ui::{ExportDialog, Stage};
use crate::ui::preset_ui::PresetTarget;
use crate::ui::tracks::os_drop::DropTarget;
use crate::SlimphonicApp;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use test_tmp::TestDir;

/// Two seconds of a 16-bit square wave, so the first frame already sounds.
pub(crate) fn sound(dir: &TestDir) {
    let samples: Vec<i32> = (0..96_000)
        .map(|i| if i / 50 % 2 == 0 { 12_000 } else { -12_000 })
        .collect();
    let tags = wav_writer::WavTags::default();
    wav_writer::write_wav_pcm(&dir.join("a.wav"), 1, 48_000, 16, &samples, &tags)
        .expect("write the sound");
}

/// An app with one track playing the player, and its folder with `a.wav`.
pub(crate) fn app_with_player() -> (SlimphonicApp, FakeDriver, TestDir, usize) {
    let (mut app, driver) = app_with_engine();
    let dir = TestDir::new("soundfont-app");
    sound(&dir);
    let player = crate::plugin_library::bundled_clap("slimphonic_soundfont", "soundfont.clap");
    let source = PluginSource::clap(&player, crate::BUNDLED_SOUNDFONT_ID);
    let idx = app.add_track_with_plugin(&source, "Player");
    (app, driver, dir, idx)
}

/// Runs blocks and callbacks until what the player says passes `done`.
pub(crate) fn settle(
    app: &mut SlimphonicApp,
    driver: &mut FakeDriver,
    idx: usize,
    done: impl Fn(&SoundfontInfo) -> bool,
) -> Arc<SoundfontInfo> {
    let started = std::time::Instant::now();
    loop {
        driver.pump_blocks(1, 256);
        app.service_plugin_callbacks();
        app.poll_plugin_params();
        let info = info(&app.tracks[idx].track).expect("a player");
        if info.loading.is_none() && done(&info) {
            return info;
        }
        assert!(started.elapsed().as_secs() < 10, "never heard");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn the_app_loads_a_file_and_reads_what_the_player_says_about_it() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let path = dir.file(
        "switched.sfz",
        "<control> label_cc22=Named \
         <global> sw_lokey=24 sw_hikey=25 sw_default=24 \
         <region> sample=a.wav key=60 sw_last=24 sw_label=Long made_up=1 \
         <region> sample=a.wav key=61 sw_last=25 sw_label=Short volume_oncc21=3 volume_oncc22=3 \
         <region> sample=gone.wav key=62",
    );
    load(&app.tracks[idx].track, &path).expect("asked");
    let heard = settle(&mut app, &mut driver, idx, |i| !i.missing.is_empty());
    assert_eq!(heard.path, path);
    assert_eq!(heard.missing, ["gone.wav"]);
    assert_eq!(heard.unsupported, [("made_up".to_string(), 1)]);
    assert_eq!(
        heard.switches,
        [(24, "Long".to_string()), (25, "Short".to_string())]
    );
    assert_eq!(heard.switch, Some(24));
    assert_eq!(heard.keys, [3 << 60, 0]);
    assert_eq!(heard.unnamed, [21], "used, and not labelled");
    assert!(heard.memory > 0 && heard.error.is_none());
    let again = info(&app.tracks[idx].track).expect("a player");
    assert!(Arc::ptr_eq(&heard, &again), "nothing changed");

    load(&app.tracks[idx].track, &dir.join("no.sfz")).expect("asked");
    let failed = settle(&mut app, &mut driver, idx, |i| i.error.is_some());
    assert_eq!(failed.path, path, "what plays is what is kept");
    assert_eq!(failed.switches, heard.switches, "the old sound stays");
}

/// An instrument file whose one named knob is `label` on controller `cc`, on key `cc` alone, so
/// what the player says tells which file it has taken in.
fn knobbed(dir: &TestDir, label: &str, cc: u8) -> std::path::PathBuf {
    let text = format!("<control> label_cc{cc}={label} <region> sample=a.wav key={cc}");
    dir.file(format!("{label}.sfz"), &text)
}

/// The value of the knob shown as `name`.
fn knob(app: &SlimphonicApp, idx: usize, name: &str) -> Option<f32> {
    let handle = app.tracks[idx].slot.handle().expect("an instrument");
    let control = handle.controls.iter().find(|c| c.has_name(name))?;
    Some(control.value.get())
}

#[test]
fn a_pick_is_one_undo_step_and_a_preset_over_another_file_sets_its_knobs() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let (alpha, beta) = (knobbed(&dir, "Alpha", 21), knobbed(&dir, "Beta", 22));
    let on = |path: &std::path::Path, cc: u8| {
        let path = path.to_path_buf();
        move |i: &SoundfontInfo| i.path == path && i.keys[0] == 1 << cc
    };
    load(&app.tracks[idx].track, &alpha).expect("asked");
    settle(&mut app, &mut driver, idx, on(&alpha, 21));

    let before = {
        let track = &app.tracks[idx].track;
        let host = InstrumentPresetHost::new(track, None, None);
        pick(&host, track, &beta).expect("asked");
        host.replaced.take().expect("one step")
    };
    settle(&mut app, &mut driver, idx, on(&beta, 22));
    let host = InstrumentPresetHost::new(&app.tracks[idx].track, None, None);
    let after = host.save_state().expect("a state");
    // Undo and redo are states loaded, which load as a pick does.
    for (state, path, cc) in [
        (&before, &alpha, 21),
        (&after, &beta, 22),
        (&before, &alpha, 21),
    ] {
        let track = &app.tracks[idx].track;
        assert!(InstrumentPresetHost::new(track, None, None).load_state(state));
        settle(&mut app, &mut driver, idx, on(path, cc));
    }

    let preset = crate::presets::PresetFile {
        format_version: 1,
        plugin_id: crate::BUNDLED_SOUNDFONT_ID.to_string(),
        author: String::new(),
        category: String::new(),
        comment: String::new(),
        params: [("Beta (CC 22)".to_string(), 0.75)].into(),
        state: Some(crate::presets::encode_state(&after)),
    };
    let file = dir.join("over.json");
    crate::presets::save_preset(&file, &preset).expect("written");
    let track = &app.tracks[idx].track;
    let handle = app.tracks[idx].slot.handle().expect("an instrument");
    let host = InstrumentPresetHost::new(track, None, Some(handle));
    let target = PresetTarget {
        plugin_id: crate::BUNDLED_SOUNDFONT_ID,
        controls: &handle.controls,
        host: Some(&host),
    };
    crate::ui::preset_ui::load_dropped_preset(&file, &target);
    assert_eq!(knob(&app, idx, "Beta (CC 22)"), Some(0.75));
    settle(&mut app, &mut driver, idx, on(&beta, 22));
    assert_eq!(
        knob(&app, idx, "Beta (CC 22)"),
        Some(0.75),
        "kept by the load"
    );
}

#[test]
fn a_freeze_asked_for_during_a_load_holds_the_sound_from_its_first_frame() {
    for kit in [false, true] {
        let (mut app, _driver, dir, player) = app_with_player();
        let idx = match kit {
            true => {
                let clap =
                    crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
                let source = PluginSource::clap(&clap, crate::BUNDLED_DRUMKIT_ID);
                app.add_track_with_plugin(&source, "Kit")
            }
            false => player,
        };
        let path = dir.file("one.sfz", "<region> sample=a.wav key=60");
        let clip = app.create_kept_midi_clip(Some(idx));
        let note = crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        };
        let entry = app.midi_library.iter_mut().find(|c| c.id == clip);
        entry.expect("the clip").notes_mut().push(note);
        app.create_midi_instance(idx, clip, 0.0);
        app.publish_midi_notes(4.0);
        let ask = |app: &SlimphonicApp| {
            let track = &app.tracks[idx].track;
            match kit {
                true => drop(crate::ui::drumkit_ui::import_kit(track, &path).expect("asked")),
                false => load(track, &path).expect("asked"),
            }
        };
        ask(&app);

        let info = app.export_context();
        let choices = crate::settings::load_export_settings();
        let mut dlg = ExportDialog::new(&choices, &info);
        app.begin_check_from(&mut dlg, &info);
        assert!(
            matches!(dlg.stage, Stage::Loading(_)),
            "{kit}: the export waits"
        );
        app.cancel_export_run(&mut dlg);
        app.export_dialog = Some(dlg);
        app.poll_export();
        let dlg = app.export_dialog.take().expect("still open");
        assert_eq!(dlg.notice.as_deref(), Some("Export cancelled."));

        ask(&app);
        let id = app.tracks[idx].id;
        app.begin_freeze(&[id], crate::audio::TapPoint::Dry);
        let started = std::time::Instant::now();
        while app.freeze.is_running() {
            app.service_plugin_callbacks();
            app.poll_freeze();
            assert!(started.elapsed().as_secs() < 60, "the run never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut files = std::fs::read_dir(app.frozen_dir()).expect("rendered");
        let frozen = files.next().expect("a file").expect("readable").path();
        let audio = audio_decode::decode_mono_or_stereo(&frozen).expect("decodes");
        let _ = std::fs::remove_file(&frozen);
        assert!(audio.samples[..64].iter().any(|&s| s.abs() > 0.01), "{kit}");
    }
}

#[test]
fn a_save_as_leaves_the_player_naming_the_songs_copy_without_a_load() {
    use crate::project::SamplesChoice;
    // A referenced file keeps its name; the window's undo goes all the same, as the hidden
    // folder does and an older state may name a file in it.
    for choice in SamplesChoice::ALL {
        let (mut app, mut driver, dir, idx) = app_with_player();
        let path = dir.file("one.sfz", "<region> sample=a.wav key=60");
        app.save.samples = choice;
        load(&app.tracks[idx].track, &path).expect("asked");
        settle(&mut app, &mut driver, idx, |i| i.memory > 0);
        let handle = app.tracks[idx].slot.handle().expect("a player").clone();
        let window = &mut app.tracks[idx].view.param_undo;
        window.begin_burst(&handle.controls, 0, 0.0);
        let song = dir.join("song");
        app.save_project_as_into(song.clone(), None, Some("song"))
            .expect("saved");
        let heard = info(&app.tracks[idx].track).expect("a player");
        let copied = heard.path.starts_with(crate::project::samples_dir(&song));
        assert_eq!(copied, choice == SamplesChoice::Collect, "{:?}", heard.path);
        assert!(heard.loading.is_none(), "what sounds stays");
        assert!(!app.tracks[idx].view.param_undo.can_undo(), "{copied}");
    }
}

#[test]
fn a_load_that_fails_after_a_save_leaves_the_song_changed() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let path = dir.file("one.sfz", "<region> sample=a.wav key=60");
    load(&app.tracks[idx].track, &path).expect("asked");
    settle(&mut app, &mut driver, idx, |i| i.keys[0] == 1 << 60);

    load(&app.tracks[idx].track, &dir.join("gone.sfz")).expect("asked");
    // As a save leaves it, without asking the player, which would take the failure in.
    app.mark_saved();
    assert!(!app.differs_from_saved(), "just saved");
    settle(&mut app, &mut driver, idx, |i| i.error.is_some());
    assert!(app.differs_from_saved(), "the path went back");
}

/// A save during a load writes the path without the name, size and address.
#[test]
fn a_load_that_ends_after_a_save_leaves_the_song_changed() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let short = dir.file("one.sfz", "<region> sample=a.wav key=60");
    load(&app.tracks[idx].track, &short).expect("asked");
    settle(&mut app, &mut driver, idx, |i| i.keys[0] == 1 << 60);

    // Large enough that a save right after the pick finds it still being read.
    let sound = vec![0.1f32; 4_000_000];
    wav_writer::write_wav_f32(&dir.join("long.wav"), 1, 48_000, &sound).expect("written");
    let long = dir.file("long.sfz", "<region> sample=long.wav key=60");
    load(&app.tracks[idx].track, &long).expect("asked");
    let state = app.tracks[idx].track.save_instrument_state(None);
    assert!(state.is_some(), "saved");
    app.mark_saved();
    assert!(!app.differs_from_saved(), "just saved");
    settle(&mut app, &mut driver, idx, |i| i.memory == 16_000_000);
    // Its sounds are taken by a block, its names by the callbacks after it.
    settle(&mut app, &mut driver, idx, |_| true);
    assert!(app.differs_from_saved(), "the state now says more");
}

#[test]
fn the_status_bar_hears_of_a_load_once() {
    let info = |path: &str, loading: Option<f32>| SoundfontInfo {
        path: path.into(),
        loading,
        memory: 3_000_000_000,
        ..Default::default()
    };
    let free = || Some(5_000_000_000u64);
    let mut said = Said::default();
    let big = info("/x/Grand.sfz", Some(0.1));
    assert_eq!(
        said.news(&big, free).as_deref(),
        Some("Grand needs 3000 MB of memory, 5000 MB is available. Loading it anyway.")
    );
    assert_eq!(said.news(&big, free), None, "once");
    let small = |free| Said::default().news(&big, move || Some(free));
    assert_eq!(small(6_000_000_000), None, "half is no more than half");
    assert_eq!(Said::default().news(&big, || None), None, "no reading");

    assert_eq!(said.news(&info("/x/Grand.sfz", None), free), None);
    assert!(said.news(&big, free).is_some(), "the next load");
}

#[test]
fn a_song_saved_during_a_load_opens_with_the_new_files_own_knobs() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let file = |name: &str, value: u8, key: u8| {
        let text =
            format!("<control> label_cc20=Air set_cc20={value} <region> sample=a.wav key={key}");
        dir.file(name, &text)
    };
    let (low, high) = (file("low.sfz", 32, 60), file("high.sfz", 127, 61));
    let on = |key: u8| move |i: &SoundfontInfo| i.keys[0] == 1 << key;
    load(&app.tracks[idx].track, &low).expect("asked");
    settle(&mut app, &mut driver, idx, on(60));

    load(&app.tracks[idx].track, &high).expect("asked");
    let song = dir.join("song");
    app.save_project_as_into(song.clone(), None, Some("song"))
        .expect("saved");
    assert!(app.open_project_reporting(song), "opened");
    settle(&mut app, &mut driver, 0, on(61));
    assert_eq!(knob(&app, 0, "Air (CC 20)"), Some(1.0));
}

/// An instrument of one key, and a drum kit, beside `a.wav`.
fn melody_and_kit(dir: &TestDir) -> (PathBuf, PathBuf) {
    let region = "<region> sample=a.wav key=60";
    (
        dir.file("Grand.sfz", region),
        dir.file("Brush Kit.sfz", region),
    )
}

/// The plugin and the loaded file of track `idx`.
fn holds(app: &SlimphonicApp, idx: usize) -> (&str, Option<PathBuf>) {
    let Some(handle) = app.tracks[idx].slot.handle() else {
        return ("", None);
    };
    let bar = handle.bar.lock_ignore_poison().clone();
    (handle.plugin_id(), bar.path().map(Path::to_path_buf))
}

#[test]
fn a_dropped_soundfont_loads_where_it_fits_and_else_makes_a_track_below() {
    const PLAYER: &str = crate::BUNDLED_SOUNDFONT_ID;
    const KIT: &str = crate::BUNDLED_DRUMKIT_ID;
    // What the row holds (none: empty space), a drum kit dropped, the instrument that takes it
    // and whether the row itself does.
    for (row, drum, taken_by, here) in [
        (None, false, PLAYER, false),
        (None, true, KIT, false),
        (Some("player"), false, PLAYER, true),
        (Some("player"), true, PLAYER, true),
        (Some("kit"), true, KIT, true),
        (Some("kit"), false, PLAYER, false),
        (Some("other"), false, PLAYER, false),
        (Some("other"), true, KIT, false),
        (Some("frozen"), false, PLAYER, false),
    ] {
        let case = format!("{row:?} drum {drum}");
        let (mut app, _driver, dir, player) = app_with_player();
        let (melody, kit) = melody_and_kit(&dir);
        let file = if drum { kit.clone() } else { melody.clone() };
        let at = match row {
            Some("kit") => {
                app.add_sound_font_track(&kit, true, None);
                Some(app.tracks.len() - 1)
            }
            Some("other") => Some(app.add_empty_instrument_track()),
            Some(_) => Some(player),
            None => None,
        };
        app.add_empty_instrument_track();
        if row == Some("frozen") {
            app.tracks[player].frozen = Some(crate::Frozen::stub());
        }
        let onto = at.map(|i| app.tracks[i].id);
        let (count, before) = (app.tracks.len(), at.map(|i| holds(&app, i).1));
        app.drop_sound_font(&file, onto);
        if row == Some("frozen") {
            assert_eq!(app.tracks.len(), count, "{case}");
            assert_eq!(holds(&app, player), (PLAYER, None), "{case}");
            continue;
        }
        let landed = match (here, at) {
            (true, Some(i)) => i,
            (_, Some(i)) => i + 1,
            (_, None) => count,
        };
        assert_eq!(app.tracks.len(), count + usize::from(!here), "{case}");
        assert_eq!(
            holds(&app, landed),
            (taken_by, Some(file.clone())),
            "{case}"
        );
        if !here {
            let stem = file.file_stem().unwrap().to_str().unwrap();
            assert!(app.tracks[landed].name.starts_with(stem), "{case}");
        }
        app.undo();
        assert_eq!(app.tracks.len(), count, "{case}: one step");
        if let (Some(i), Some(before)) = (at, before) {
            assert_eq!(holds(&app, i).1, before, "{case}: one step");
        }
    }
}

#[test]
fn files_from_the_system_land_as_the_browsers_do_and_several_make_a_track_each() {
    let (mut app, _driver, dir, idx) = app_with_player();
    let (melody, kit) = melody_and_kit(&dir);
    let ctx = crate::fonts::context();
    let row = DropTarget::Lane {
        idx,
        beat: 0.0,
        over: None,
    };
    let land = |app: &mut SlimphonicApp, files: Vec<PathBuf>| {
        app.land_files(&ctx, files, row);
        app.run_busy_jobs(&ctx);
    };
    land(&mut app, vec![kit.clone()]);
    assert_eq!(app.tracks.len(), 1);
    assert_eq!(
        holds(&app, idx),
        (crate::BUNDLED_SOUNDFONT_ID, Some(kit.clone()))
    );
    land(&mut app, vec![melody.clone(), kit.clone()]);
    assert_eq!(app.tracks.len(), 3);
    assert_eq!(holds(&app, idx).1, Some(kit.clone()), "not the row's");
    assert_eq!(holds(&app, 1).1, Some(melody));
    assert_eq!(holds(&app, 2), (crate::BUNDLED_DRUMKIT_ID, Some(kit)));
}

#[test]
fn an_sf2_lands_as_its_first_preset_and_a_song_keeps_the_one_picked() {
    let (mut app, mut driver, dir, _) = app_with_player();
    let file = dir.file("Two.sf2", sf2::fixture::font().bytes());
    let preset = |name: &str, number| preset_path(&file, name, number);
    let (keys, drums) = (preset("Keys", 5), preset("Drums", 128 << 16));
    assert_eq!(
        *crate::ui::sf2_presets(&file),
        [keys.clone(), drums.clone()]
    );
    let audio =
        crate::audio::load_audio_file_resampled_reporting(&drums, 48_000, &mut Default::default());
    assert!(
        audio.expect("plays").frames > 0,
        "the preset's sound is the preview"
    );

    app.drop_sound_font(&file, None);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(
        holds(&app, 1),
        (crate::BUNDLED_SOUNDFONT_ID, Some(keys.clone()))
    );
    assert_eq!(app.tracks[1].name, "Keys");
    settle(&mut app, &mut driver, 1, |i| i.path == keys);

    load(&app.tracks[1].track, &drums).expect("asked");
    settle(&mut app, &mut driver, 1, |i| i.path == drums);
    app.save.samples = crate::project::SamplesChoice::Collect;
    let song = dir.join("song");
    app.save_project_as_into(song.clone(), None, Some("song"))
        .expect("saved");
    std::fs::remove_file(&file).expect("the original is gone");
    assert!(app.open_project_reporting(song.clone()), "opened");
    let heard = settle(&mut app, &mut driver, 1, |i| i.memory > 0);
    assert!(heard.error.is_none(), "{:?}", heard.error);
    assert!(
        heard.path.starts_with(crate::project::samples_dir(&song)),
        "{:?}",
        heard.path
    );
    assert_eq!(heard.path.file_name(), drums.file_name(), "the same preset");
}

#[test]
fn a_part_of_an_instrument_is_refused_with_the_whole_it_belongs_to() {
    let (mut app, _driver, dir, _) = app_with_player();
    let part = dir.file("keys.sfz", "<region> sample=a.wav key=60");
    dir.file("Piano.sfz", "#include \"keys.sfz\"\n");
    app.drop_sound_font(&part, None);
    assert_eq!(app.tracks.len(), 1);
    let said = app.status.text().expect("a reason");
    assert!(
        said.contains("keys.sfz") && said.contains("Piano.sfz"),
        "{said}"
    );
}

#[test]
fn open_in_swaps_the_instrument_and_keeps_the_track_and_the_file() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let (melody, _) = melody_and_kit(&dir);
    assert_eq!(sound_font_of(&app.tracks[idx]), None, "nothing loaded");
    app.drop_sound_font(&melody, Some(app.tracks[idx].id));
    settle(&mut app, &mut driver, idx, |i| i.path == melody);
    let (id, name) = (app.tracks[idx].id, app.tracks[idx].name.clone());
    for plugin in [crate::BUNDLED_DRUMKIT_ID, crate::BUNDLED_SOUNDFONT_ID] {
        app.open_in_other(id);
        assert_eq!(holds(&app, idx), (plugin, Some(melody.clone())));
        assert_eq!(app.tracks[idx].name, name);
    }
    app.undo();
    assert_eq!(holds(&app, idx).0, crate::BUNDLED_DRUMKIT_ID, "one step");
}

#[test]
fn a_lane_and_a_link_on_a_knob_the_file_does_not_name_wait_until_one_does() {
    const PAD: &str = "Pad:Pad MIDI 1 20:0";
    let (mut app, mut driver, dir, idx) = app_with_player();
    let (alpha, beta) = (knobbed(&dir, "Alpha", 21), knobbed(&dir, "Beta", 22));
    let mut pick = |app: &mut SlimphonicApp, path: &Path, key: u8| {
        load(&app.tracks[idx].track, path).expect("asked");
        settle(app, &mut driver, idx, |i| i.keys[0] == 1 << key);
    };
    pick(&mut app, &alpha, 21);
    let handle = app.tracks[idx].slot.handle().unwrap().clone();
    let at = handle
        .controls
        .iter()
        .position(|c| c.has_name("Alpha (CC 21)"));
    let target = ParameterId::PluginParam(
        ParameterOwner::Instrument(app.tracks[idx].id),
        at.expect("the knob"),
    );
    let control = handle.controls[at.unwrap()].clone();
    let lane = app.add_automation_track();
    assert!(app.add_automation_target(lane, target));
    let clip = app.create_automation_clip(4.0);
    app.create_automation_instance(lane, clip, 0.0);
    app.midi.plug_for_test(&[PAD]);
    app.add_link(app.link_on("Pad:Pad MIDI 1", target, 74));
    app.midi.set_routes(app.live_routes());
    let turn = |app: &mut SlimphonicApp, value: u8| {
        let device = app
            .midi
            .devices()
            .present_index_of(&crate::midi::DeviceId::new("Pad:Pad MIDI 1"));
        app.midi
            .receive_from_for_test(device.expect("plugged"), &[0xB0, 74, value]);
        app.update_links();
    };
    let driven = |app: &SlimphonicApp| {
        let lanes = app.resolve_automation_tracks();
        lanes.iter().any(|l| l.target == Some(target))
    };
    assert!(driven(&app) && app.unused_targets().is_empty());

    pick(&mut app, &beta, 22);
    let rest = control.value.get();
    assert!(!driven(&app));
    turn(&mut app, 100);
    assert_eq!(control.value.get(), rest, "the link moves nothing");
    let lane_id = app.tracks[lane].id;
    assert_eq!(app.unused_targets().len(), 1);
    assert_eq!(app.unused_targets()[0].0, lane_id);
    assert!(app.links_view().rows[0].unused);

    pick(&mut app, &alpha, 21);
    assert!(driven(&app) && app.unused_targets().is_empty());
    turn(&mut app, 100);
    assert_ne!(control.value.get(), rest, "and the link works again");

    // Used without a name: the knob is hidden and the lane works.
    let gamma = dir.file("Gamma.sfz", "<region> sample=a.wav key=23 volume_oncc21=3");
    pick(&mut app, &gamma, 23);
    assert!(control.flags().hidden());
    assert!(driven(&app) && app.unused_targets().is_empty());
}
