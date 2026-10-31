use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::InstrumentKind;

/// A library `Lib` at a fresh temp dir holding `Drums/Sub/kick.wav`
/// (a real WAV) and `Drums/snare.wav`, placed on a Samples track.
struct Fixture {
    root: PathBuf,
    drums: PathBuf,
    kick: PathBuf,
}

fn fixture(app: &mut SlimphonicApp, name: &str) -> Fixture {
    let root =
        std::env::temp_dir().join(format!("slimphonic_rename_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let drums = root.join("Drums");
    std::fs::create_dir_all(drums.join("Sub")).unwrap();
    let kick = drums.join("Sub").join("kick.wav");
    let wav = temp_wav(&format!("rename_{name}"), 44100, 441);
    std::fs::copy(&wav, &kick).unwrap();
    std::fs::copy(&wav, drums.join("snare.wav")).unwrap();
    let _ = std::fs::remove_file(wav);
    app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
    let idx = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(idx, &kick, 0.0).unwrap();
    assert_eq!(app.sample_library[0].path, kick);
    Fixture { root, drums, kick }
}

/// Every piece of text drawn this frame, with where it was drawn.
fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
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
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// One Browser frame `dt` seconds after the last, through the main
/// window's rename shortcut as `update` runs it.
fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    dt: f64,
    modifiers: egui::Modifiers,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    let input = egui::RawInput {
        // Tall enough that the fixture's library rows sit in the Samples list's visible
        // part below the Project and Online libraries sections.
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 1000.0),
        )),
        time: Some(ctx.input(|i| i.time) + dt),
        modifiers,
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        app.handle_rename_shortcut(ctx);
        app.draw_file_browser(ctx);
    });
    texts(&output.shapes)
}

/// Where the row whose text ends with `label` was drawn last frame.
fn row_center(drawn: &[(String, egui::Rect)], label: &str) -> egui::Pos2 {
    drawn
        .iter()
        .find(|(text, _)| text.ends_with(label))
        .unwrap_or_else(|| panic!("{label} is listed: {drawn:?}"))
        .1
        .center()
}

fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    }
}

/// Presses the row labelled `label`, holds it `hold` seconds and
/// releases it, with `modifiers` held.
fn press_row(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    label: &str,
    hold: f64,
    modifiers: egui::Modifiers,
) {
    let drawn = frame(app, ctx, 0.0, modifiers, Vec::new());
    let pos = row_center(&drawn, label);
    frame(
        app,
        ctx,
        1.0,
        modifiers,
        vec![egui::Event::PointerMoved(pos)],
    );
    frame(
        app,
        ctx,
        0.05,
        modifiers,
        vec![button(pos, true, modifiers)],
    );
    let steps = (hold / 0.1).ceil() as usize;
    for _ in 0..steps {
        frame(app, ctx, 0.1, modifiers, Vec::new());
    }
    frame(
        app,
        ctx,
        0.05,
        modifiers,
        vec![button(pos, false, modifiers)],
    );
    frame(app, ctx, 0.05, modifiers, Vec::new());
}

fn key_events(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }]
}

const RENAME_KEYS: [(egui::Key, egui::Modifiers); 2] = [
    (egui::Key::F2, egui::Modifiers::NONE),
    (egui::Key::R, egui::Modifiers::COMMAND),
];

fn none() -> egui::Modifiers {
    egui::Modifiers::NONE
}

fn shift() -> egui::Modifiers {
    egui::Modifiers::SHIFT
}

#[test]
fn renaming_a_sample_folder_moves_every_reference_under_it() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let f = fixture(&mut app, "folder_refs");
        let sub = f.drums.join("Sub");
        app.sample_libraries[0].expanded.insert(f.drums.clone());
        app.sample_libraries[0].expanded.insert(sub.clone());
        app.browser_selection.sample = Some(f.kick.clone());

        let perc = app.rename_sample_folder(&f.drums, " Perc ").unwrap();
        assert_eq!(perc, f.root.join("Perc"));
        assert!(perc.is_dir() && !f.drums.exists());
        let moved_kick = perc.join("Sub").join("kick.wav");
        assert!(moved_kick.is_file());
        assert_eq!(app.sample_library[0].path, moved_kick, "the clip follows");
        assert_eq!(app.browser_selection.sample, Some(moved_kick));
        let expanded = &app.sample_libraries[0].expanded;
        assert!(expanded.contains(&perc) && expanded.contains(&perc.join("Sub")));

        // Refused, nothing touched: a taken name, an unusable one, a
        // library root.
        std::fs::create_dir(f.root.join("Taken")).unwrap();
        let err = app.rename_sample_folder(&perc, "Taken").unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        for bad in ["", "a/b", ".."] {
            assert!(app.rename_sample_folder(&perc, bad).is_err(), "{bad:?}");
        }
        assert!(app.rename_sample_folder(&f.root, "Other").is_err());
        assert!(perc.is_dir() && f.root.is_dir());
        let _ = std::fs::remove_dir_all(&f.root);
    });
}

/// F2 and Ctrl+R rename the active Browser's selected row: a sample
/// file and a folder (on disk, references updated), a MIDI clip and
/// an automation clip. A plugin tab has nothing to rename.
#[test]
fn the_rename_shortcut_renames_the_browsers_selected_row() {
    crate::settings::with_temp_config_home(|| {
        for (n, (key, mods)) in RENAME_KEYS.into_iter().enumerate() {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, &format!("shortcut_{n}"));
            app.left_tab = LeftTab::Samples;
            app.browser_active = true;
            frame(&mut app, &ctx, 0.1, none(), Vec::new());

            // A sample file, on disk.
            let snare = f.drums.join("snare.wav");
            app.browser_selection.sample = Some(snare.clone());
            frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
            assert!(app.renames.sample_rename.is(&snare), "{key:?}: the file");
            app.renames.sample_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

            // A folder, on disk, with what's under it.
            app.browser_selection.sample = Some(f.drums.clone());
            frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
            assert!(
                app.renames.sample_rename.is(&f.drums),
                "{key:?}: the folder"
            );
            *app.renames.sample_rename.buffer_mut() = "Perc".into();
            frame(
                &mut app,
                &ctx,
                0.1,
                none(),
                key_events(egui::Key::Enter, none()),
            );
            assert!(
                app.renames.sample_rename.target().is_none(),
                "{key:?}: committed"
            );
            let moved_kick = f.root.join("Perc").join("Sub").join("kick.wav");
            assert!(moved_kick.is_file(), "{key:?}: renamed on disk");
            assert_eq!(app.sample_library[0].path, moved_kick);

            // A MIDI clip, then an automation clip.
            app.left_tab = LeftTab::Clips;
            let midi = app.create_kept_midi_clip(None);
            app.browser_selection.midi_clip = Some(midi);
            frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
            assert!(app.renames.midi_rename.is(&midi), "{key:?}: the MIDI clip");
            app.renames.midi_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            let automation = app.create_automation_clip(4.0);
            app.browser_selection.midi_clip = None;
            app.browser_selection.automation_clip = Some(automation);
            frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
            assert!(app.renames.automation_rename.is(&automation), "{key:?}");
            app.renames.automation_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

            app.left_tab = LeftTab::Instruments;
            assert!(!app.rename_browser_selection());
            let _ = std::fs::remove_dir_all(&f.root);
        }
    });
}

/// Ctrl is the selection modifier; on a Browser row it's a plain click:
/// it selects and never renames.
#[test]
fn a_ctrl_click_on_a_browser_row_selects_without_renaming() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let f = fixture(&mut app, "ctrl");
        app.left_tab = LeftTab::Samples;
        let shift = egui::Modifiers::COMMAND;
        app.sample_libraries[0].expanded.insert(f.drums.clone());
        press_row(&mut app, &ctx, "snare.wav", 0.0, shift);
        let snare = f.drums.join("snare.wav");
        assert_eq!(app.browser_selection.sample, Some(snare));
        assert!(app.renames.sample_rename.target().is_none());

        app.left_tab = LeftTab::Clips;
        let midi = app.create_kept_midi_clip(None);
        // Not the default "MIDI", which the group heading also reads.
        let name = "Keys".to_string();
        app.midi_library
            .iter_mut()
            .find(|c| c.id == midi)
            .unwrap()
            .name = name.clone();
        press_row(&mut app, &ctx, &name, 0.0, shift);
        assert_eq!(app.browser_selection.midi_clip, Some(midi));
        assert!(app.renames.midi_rename.target().is_none());

        let automation = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .find(|c| c.id == automation)
            .unwrap()
            .name = "Sweep".into();
        press_row(&mut app, &ctx, "Sweep", 0.0, shift);
        assert_eq!(app.browser_selection.automation_clip, Some(automation));
        assert!(app.renames.automation_rename.target().is_none());
        let _ = std::fs::remove_dir_all(&f.root);
    });
}

/// Two quick presses of the row labelled `label`, one frame apart.
fn double_click_row(app: &mut SlimphonicApp, ctx: &egui::Context, label: &str) {
    let drawn = frame(app, ctx, 0.0, none(), Vec::new());
    let pos = row_center(&drawn, label);
    frame(app, ctx, 1.0, none(), vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        frame(app, ctx, 0.05, none(), vec![button(pos, true, none())]);
        frame(app, ctx, 0.05, none(), vec![button(pos, false, none())]);
    }
    frame(app, ctx, 0.05, none(), Vec::new());
}

#[test]
fn a_double_click_on_a_sample_row_selects_it_and_adds_no_track() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let f = fixture(&mut app, "dbl_no_add");
        app.left_tab = LeftTab::Samples;
        app.sample_libraries[0].expanded.insert(f.drums.clone());
        let before = app.tracks.len();
        double_click_row(&mut app, &ctx, "snare.wav");
        assert_eq!(app.tracks.len(), before);
        assert_eq!(
            app.browser_selection.sample,
            Some(f.drums.join("snare.wav"))
        );
        let _ = std::fs::remove_dir_all(&f.root);
    });
}

#[test]
fn enter_on_a_selected_sample_adds_a_track_with_that_sample() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let f = fixture(&mut app, "enter_adds");
        app.left_tab = LeftTab::Samples;
        app.sample_libraries[0].expanded.insert(f.drums.clone());
        press_row(&mut app, &ctx, "snare.wav", 0.0, none());
        let before = app.tracks.len();
        frame(
            &mut app,
            &ctx,
            0.05,
            none(),
            key_events(egui::Key::Enter, none()),
        );
        assert_eq!(app.tracks.len(), before + 1);
        let _ = std::fs::remove_dir_all(&f.root);
    });
}

/// The rename click (Shift+click by default) renames every kind of
/// Browser row: a sample file, a folder, a library's heading (its
/// display name), a MIDI and an automation clip, and a project sample
/// clip (the clip popup, above its row).
#[test]
fn a_shift_click_renames_every_kind_of_browser_row() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let f = fixture(&mut app, "shift_click");
        app.left_tab = LeftTab::Samples;
        app.sample_libraries[0].expanded.insert(f.drums.clone());

        press_row(&mut app, &ctx, "snare.wav", 0.0, shift());
        assert!(
            app.renames.sample_rename.is(&f.drums.join("snare.wav")),
            "file"
        );
        app.renames.sample_rename.finish();
        frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
        press_row(&mut app, &ctx, "📁 Drums", 0.0, shift());
        assert!(app.renames.sample_rename.is(&f.drums), "folder");
        app.renames.sample_rename.finish();
        frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
        press_row(&mut app, &ctx, "Lib", 0.0, shift());
        assert!(
            app.renames.sample_library_rename.is(&f.root),
            "library heading"
        );
        *app.renames.sample_library_rename.buffer_mut() = "Kits".into();
        frame(&mut app, &ctx, 0.1, none(), Vec::new());
        frame(
            &mut app,
            &ctx,
            0.1,
            none(),
            key_events(egui::Key::Enter, none()),
        );
        assert_eq!(app.sample_libraries[0].name, "Kits", "display name only");
        assert_eq!(
            app.sample_libraries[0].root, f.root,
            "the folder keeps its name"
        );

        app.left_tab = LeftTab::Clips;
        let midi = app.create_kept_midi_clip(None);
        // Not the default "MIDI", which the group heading also reads.
        let name = "Keys".to_string();
        app.midi_library
            .iter_mut()
            .find(|c| c.id == midi)
            .unwrap()
            .name = name.clone();
        press_row(&mut app, &ctx, &name, 0.0, shift());
        assert!(app.renames.midi_rename.is(&midi), "MIDI clip");
        app.renames.midi_rename.finish();
        frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
        let automation = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .find(|c| c.id == automation)
            .unwrap()
            .name = "Sweep".into();
        press_row(&mut app, &ctx, "Sweep", 0.0, shift());
        assert!(
            app.renames.automation_rename.is(&automation),
            "automation clip"
        );
        app.renames.automation_rename.finish();
        frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
        app.left_tab = LeftTab::Samples;
        let sample_clip = app.sample_library[0].name.clone();
        press_row(&mut app, &ctx, &sample_clip, 0.0, shift());
        assert_eq!(
            app.renames.clip_rename.target(),
            Some(&ClipRef::Sample(app.sample_library[0].id)),
            "sample clip"
        );
        assert!(app.renames.clip_rename_anchor.is_some(), "above its row");
        let _ = std::fs::remove_dir_all(&f.root);
    });
}
