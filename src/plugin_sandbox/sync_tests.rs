//! What the app asks of a sandboxed plugin and waits for, and what the child sends unasked: a
//! Drum Kit's note names reach the piano roll's key column as in-process and follow a change,
//! the probe's value texts show in the Generic tab and a typed text sets the value, the "May be
//! put to sleep" choice reaches the child, and a child whose main thread does not answer makes
//! the first request fall back after 2 s, every later one at once, shows "not responding" in
//! the wrapper bar until a ping comes back, and is not killed. The child is this test binary
//! re-run (`tests::host_child_entry`).

use super::failure_tests::{control, find, Rig};
use super::link::Request;
use super::proxy_tests::{bundled, in_process_of, proxy, sandboxed_of, saturation};
use super::wire::CHANNELS;
use crate::clap_host::ClapNoteNameEntry;
use crate::effects::Effect;
use crate::midi_clip::MidiNote;
use crate::plugin_source::SavedPluginState;
use eframe::egui;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const DELAY: usize = 256;

/// The state of an in-process Drum Kit whose pad 1 is named `name`, and the note names it then
/// gives.
fn named_kit(name: &str) -> (SavedPluginState, Vec<ClapNoteNameEntry>) {
    let kit = bundled(
        "slimphonic_drumkit",
        "drumkit.clap",
        crate::BUNDLED_DRUMKIT_ID,
    );
    let mut loaded = kit
        .instantiate_instrument("Drum Kit", 48_000, None, None)
        .expect("the Drum Kit loads");
    let gui = loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half");
    let main = gui.as_clap_main_mut().expect("a CLAP plugin");
    assert!(main.set_drum_pad_name(0, name));
    (gui.save_state().expect("a state"), gui.note_names())
}

/// The text of every shape a frame painted, joined by lines.
fn texts(out: &egui::FullOutput) -> String {
    out.shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One block and one frame of the open piano rolls, until `shown` holds for what they painted
/// (at most 5 s).
fn piano_roll_until(rig: &mut Rig, what: &str, shown: impl Fn(&str) -> bool) {
    let started = Instant::now();
    loop {
        rig.block();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        let app = &mut rig.app;
        let out = crate::headless_frame::run_frame(&rig.ctx, input, |ui| {
            app.draw_piano_roll_windows(&ui.ctx().clone());
        });
        if shown(&texts(&out)) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "never {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A state that names a pad loads into the Drum Kit in its child, which then sends the names it
/// has unasked: the piano roll's key column shows them through the app's own frames, the same
/// list the in-process Drum Kit gives, and another state's names replace them.
#[test]
fn a_sandboxed_drum_kit_s_note_names_show_in_the_piano_roll_as_in_process_and_follow_a_change() {
    crate::settings::with_temp_config_home(|| {
        let (kick, kick_names) = named_kit("Kick");
        let (snare, snare_names) = named_kit("Snare");
        assert!(
            kick_names.iter().any(|n| n.name == "Kick"),
            "{kick_names:?}"
        );
        let mut rig = Rig::with_drum_kit("note-names");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let idx = rig.track_index();
        let track = rig.app.tracks[idx].track.clone();
        assert!(
            track
                .with_native_gui_mut(|gui| gui.as_sandboxed_mut().is_some())
                .unwrap(),
            "the pref sends it out of process"
        );
        let id = rig.app.create_kept_midi_clip(Some(idx));
        let clip = rig
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        clip.notes_mut().push(MidiNote {
            id: 1,
            note: 36,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        clip.show_piano_roll = true;
        rig.app.create_midi_instance(idx, id, 0.0);

        assert!(track.load_instrument_state(&kick));
        piano_roll_until(&mut rig, "named Kick", |t| t.contains("Kick"));
        assert_eq!(track.note_names_cached(), kick_names, "as in-process");

        assert!(track.load_instrument_state(&snare));
        piano_roll_until(&mut rig, "renamed Snare", |t| {
            t.contains("Snare") && !t.contains("Kick")
        });
        assert_eq!(track.note_names_cached(), snare_names);
    });
}

/// The probe's Shape is an enum: the Generic tab shows the plugin's own text for its value,
/// asked of the child, and a text typed into its value box is read by the plugin.
#[test]
fn a_sandboxed_plugin_s_value_text_shows_in_the_generic_tab_and_a_typed_text_sets_the_value() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("text");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let slot = rig.slot();
        let shape = control(&slot.controls, "Shape");
        shape.value.set(1.0);
        slot.show_editor.store(true, Ordering::Relaxed);
        rig.frame(true, Vec::new());
        let window = rig.frame(true, Vec::new());
        let saw = find(&window, "Saw")
            .expect("the plugin's text for 1")
            .center();
        let click = |pressed| egui::Event::PointerButton {
            pos: saw,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        rig.frame(true, vec![egui::Event::PointerMoved(saw), click(true)]);
        rig.frame(true, vec![click(false)]);
        let typed = vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text("square".to_string()),
            egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        rig.frame(true, typed);
        rig.frame(true, Vec::new());
        assert_eq!(shape.value.get(), 2.0, "the plugin read \"square\" as 2");
        let window = rig.frame(true, Vec::new());
        assert!(find(&window, "Square").is_some(), "and shows its text");
    });
}

/// The child's main thread asleep (a plugin stuck in its own code): the first text asked for
/// falls back after about 2 s and leaves the plugin not responding; every request after answers
/// at once with its fallback; the wrapper bar says so; once the child wakes, the ping the app's
/// frames send comes back and clears it, and the text is asked again. Nothing is killed.
#[test]
fn a_child_whose_main_thread_does_not_answer_falls_back_once_then_at_once_until_a_ping_clears_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("unresponsive");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let slot = rig.slot();
        let shape = slot
            .controls
            .iter()
            .position(|c| c.has_name("Shape"))
            .unwrap();
        for _ in 0..4 {
            rig.block();
        }
        let asleep = Request::SleepMainThread(4_000);
        let told = slot
            .with_native_gui_mut(|gui| gui.as_sandboxed_mut().unwrap().host_mut().tell(&asleep));
        assert!(told.unwrap().unwrap());
        let ask = |value: f32| {
            let started = Instant::now();
            let text = slot
                .with_native_gui_mut(|gui| gui.param_text(shape, value))
                .unwrap();
            (text, started.elapsed())
        };

        let (text, took) = ask(1.0);
        assert_eq!(text, None, "the fallback");
        assert!(
            (Duration::from_millis(1900)..Duration::from_millis(3000)).contains(&took),
            "{took:?}"
        );
        assert!(slot.not_responding());
        let (text, took) = ask(2.0);
        assert_eq!(text, None);
        assert!(took < Duration::from_millis(100), "at once: {took:?}");
        let started = Instant::now();
        assert!(slot.save_state(None).is_some(), "the last good state");
        let typed = slot.with_native_gui_mut(|gui| gui.param_value_from_text(shape, "Saw"));
        assert_eq!(typed, Some(None));
        assert!(started.elapsed() < Duration::from_millis(100), "at once");

        let notice = format!(
            "{} {} not responding",
            crate::ui::icons::WARNING,
            slot.display_name
        );
        slot.show_editor.store(true, Ordering::Relaxed);
        rig.frame(true, Vec::new());
        let window = rig.frame(true, Vec::new());
        assert!(find(&window, &notice).is_some(), "in the wrapper bar");

        let started = Instant::now();
        while slot.not_responding() {
            assert!(
                started.elapsed() < Duration::from_secs(6),
                "the ping never came back"
            );
            rig.block();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(slot.failure(), None, "not killed");
        assert_eq!(ask(2.0).0.as_deref(), Some("Square"), "asked again");
        let window = rig.frame(true, Vec::new());
        assert!(find(&window, &notice).is_none(), "cleared");
    });
}

/// The user's "May be put to sleep" reaches the child, whose plugin's sleep reads it: a
/// sandboxed effect asleep on silence wakes once the app's readouts say keep it awake, and
/// stays awake, as in-process.
#[test]
fn the_may_sleep_choice_reaches_the_child_and_keeps_a_silent_plugin_awake() {
    let silence = vec![0.0; DELAY * CHANNELS];
    let mut loaded = sandboxed_of(&saturation(), DELAY as u32, None);
    let readouts = loaded.facts.readouts.clone();
    let call = |loaded: &mut crate::plugin_source::Instantiated<Box<dyn Effect>>| {
        proxy(&mut loaded.plugin).settle();
        let mut buffer = silence.clone();
        crate::lock::as_audio_thread(|| loaded.plugin.process(&mut buffer, CHANNELS, 48_000));
    };
    let mut reference = in_process_of(&saturation(), None);
    let started = Instant::now();
    while !readouts.is_asleep() {
        assert!(started.elapsed() < Duration::from_secs(10), "never slept");
        call(&mut loaded);
    }
    let mut buffer = silence.clone();
    for _ in 0..400 {
        reference.plugin.process(&mut buffer, CHANNELS, 48_000);
    }
    assert!(reference.facts.readouts.is_asleep(), "as in-process");

    readouts.set_may_sleep(false);
    let gui = loaded.native_gui.as_deref_mut().unwrap();
    gui.tick();
    let started = Instant::now();
    while readouts.is_asleep() {
        assert!(started.elapsed() < Duration::from_secs(5), "never woken");
        call(&mut loaded);
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..400 {
        call(&mut loaded);
    }
    assert!(!readouts.is_asleep(), "kept awake");
}
