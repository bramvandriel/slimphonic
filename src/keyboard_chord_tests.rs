//! The computer keyboard's chord path end to end: egui key events in,
//! live events on the target track out.

use super::*;
use crate::live_events::LiveEvent::{self, NoteOff, NoteOn};
use egui::Key;

struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
    /// Stands in for an instrument or effect wrapper's viewport.
    wrapper: egui::Context,
    time: f64,
    idx: usize,
}

impl Rig {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.midi.plug_for_test(&[]);
        let idx = app.add_empty_instrument_track();
        app.selection = Selection::single(app.tracks[idx].id);
        app.midi.set_routes(app.live_routes());
        Rig {
            app,
            ctx,
            wrapper: egui::Context::default(),
            time: 1.0,
            idx,
        }
    }

    /// One egui frame carrying `events`, `dt` seconds after the last: the
    /// main window (focused) feeds, then the driver applies.
    fn frame(&mut self, dt: f64, events: Vec<egui::Event>) {
        self.windows(dt, (true, events), (false, Vec::new()), false);
    }

    /// One app frame with the main window and a wrapper viewport each
    /// given (focused, events); `wrapper_text_focus` puts a focused
    /// `TextEdit` in the wrapper.
    fn windows(
        &mut self,
        dt: f64,
        main: (bool, Vec<egui::Event>),
        wrapper: (bool, Vec<egui::Event>),
        wrapper_text_focus: bool,
    ) {
        self.windows_docked(dt, main, wrapper, wrapper_text_focus, false);
    }

    /// As `windows`, the wrapper being an effect wrapper that has a native
    /// GUI docked when `docked`.
    fn windows_docked(
        &mut self,
        dt: f64,
        main: (bool, Vec<egui::Event>),
        wrapper: (bool, Vec<egui::Event>),
        wrapper_text_focus: bool,
        docked: bool,
    ) {
        self.time += dt;
        let raw = |(focused, events): (bool, Vec<egui::Event>)| egui::RawInput {
            time: Some(self.time),
            focused,
            events,
            ..Default::default()
        };
        let wrapper_focused = wrapper.0;
        let (main_raw, wrapper_raw) = (raw(main), raw(wrapper));
        let app = &mut self.app;
        let _ = crate::headless_frame::run_frame(&self.ctx, main_raw, |ui| {
            let ctx = &ui.ctx().clone();
            app.feed_main_window_keys(ctx, !crate::ui::window_placement::modal_dialog_showing(ctx));
        });
        let mut wrapper_feed = computer_keyboard::KeyboardFeed::default();
        let mut text = String::new();
        let _ = crate::headless_frame::run_frame(&self.wrapper, wrapper_raw, |ui| {
            let ctx = &ui.ctx().clone();
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let response = ui.text_edit_singleline(&mut text);
                if wrapper_text_focus {
                    response.request_focus();
                }
            });
            crate::ui::effects_ui::feed_effect_wrapper_keys(
                &mut wrapper_feed,
                ctx,
                true,
                wrapper_focused,
                docked,
            );
        });
        app.computer_keys.keyboard_feed.absorb(wrapper_feed);
        app.apply_keyboard_events(&self.ctx);
    }

    /// A rig with a piano roll open on a clip placed on the target track; its window is
    /// drawn on a context of its own (`piano_roll`), as an OS window of its own would be.
    fn with_piano_roll() -> (Self, egui::Context, u64) {
        let mut rig = Self::new();
        let clip_id = rig.app.create_kept_midi_clip(Some(rig.idx));
        rig.app.create_midi_instance(rig.idx, clip_id, 0.0);
        assert!(rig.piano_clip(clip_id).show_piano_roll);
        (rig, egui::Context::default(), clip_id)
    }

    fn piano_clip(&mut self, id: u64) -> &mut crate::midi_clip::MidiClip {
        self.app
            .midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
    }

    /// One app frame: the main window given (focused, events) feeds, the piano roll on
    /// `piano` given (focused, events, modifiers) is drawn by the app's own window loop,
    /// then the driver applies.
    fn with_piano(
        &mut self,
        piano: &egui::Context,
        dt: f64,
        main: (bool, Vec<egui::Event>),
        roll: (bool, Vec<egui::Event>, egui::Modifiers),
    ) {
        self.time += dt;
        let app = &mut self.app;
        let main_input = egui::RawInput {
            time: Some(self.time),
            focused: main.0,
            events: main.1,
            ..Default::default()
        };
        let main_focused = main.0;
        let _ = crate::headless_frame::run_frame(&self.ctx, main_input, |ui| {
            let ctx = &ui.ctx().clone();
            app.computer_keys
                .keyboard_feed
                .feed(ctx, true, main_focused);
        });
        let roll_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            time: Some(self.time),
            focused: roll.0,
            events: roll.1,
            modifiers: roll.2,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(piano, roll_input, |ui| {
            app.draw_piano_roll_windows(&ui.ctx().clone());
        });
        app.apply_keyboard_events(&self.ctx);
    }

    fn quiet_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame(0.01, Vec::new());
        }
    }

    fn drain(&self) -> Vec<LiveEvent> {
        std::iter::from_fn(|| self.app.tracks[self.idx].track.pop_live_event()).collect()
    }
}

fn key(key: Key, pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat,
        modifiers: egui::Modifiers::NONE,
    }
}

fn notes(rig: &Rig, keys: &[Key]) -> Vec<u8> {
    keys.iter()
        .map(|k| computer_keyboard::note_for_physical_key(*k, rig.app.keyboard_layout()).unwrap())
        .collect()
}

fn offs(events: &[LiveEvent]) -> Vec<u8> {
    let mut v: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            NoteOff { note, .. } => Some(*note),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

fn ons(events: &[LiveEvent]) -> Vec<u8> {
    let mut v: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            NoteOn { note, .. } => Some(*note),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

const CHORD: [Key; 3] = [Key::A, Key::D, Key::G];

fn sorted(mut v: Vec<u8>) -> Vec<u8> {
    v.sort_unstable();
    v
}

#[test]
fn a_chord_pressed_over_three_frames_and_released_in_one_frame_ends_all_three_notes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        for k in CHORD {
            rig.frame(0.016, vec![key(k, true, false)]);
        }
        rig.quiet_frames(10);
        rig.frame(0.016, CHORD.iter().map(|k| key(*k, false, false)).collect());
        rig.quiet_frames(10);
        let events = rig.drain();
        let expected = sorted(notes(&rig, &CHORD));
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn a_chord_released_one_key_per_frame_ends_all_three_notes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.frame(0.016, CHORD.iter().map(|k| key(*k, true, false)).collect());
        rig.quiet_frames(10);
        for k in CHORD {
            rig.frame(0.016, vec![key(k, false, false)]);
        }
        rig.quiet_frames(10);
        let events = rig.drain();
        let expected = sorted(notes(&rig, &CHORD));
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn a_chord_whose_last_key_autorepeats_ends_all_three_notes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        for k in CHORD {
            rig.frame(0.016, vec![key(k, true, false)]);
        }
        // X11 auto-repeat without detectable repeat: release+press pairs
        // of the last key, then plain repeats.
        for _ in 0..5 {
            rig.frame(
                0.033,
                vec![key(Key::G, false, false), key(Key::G, true, false)],
            );
            rig.frame(0.033, vec![key(Key::G, true, true)]);
        }
        for k in CHORD {
            rig.frame(0.016, vec![key(k, false, false)]);
        }
        rig.quiet_frames(10);
        let events = rig.drain();
        let expected = sorted(notes(&rig, &CHORD));
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn a_chord_released_with_shift_held_ends_all_three_notes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.frame(0.016, CHORD.iter().map(|k| key(*k, true, false)).collect());
        rig.quiet_frames(5);
        let shifted = |k: Key| egui::Event::Key {
            key: k,
            physical_key: Some(k),
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        };
        rig.frame(0.016, CHORD.iter().map(|k| shifted(*k)).collect());
        rig.quiet_frames(10);
        let events = rig.drain();
        let expected = sorted(notes(&rig, &CHORD));
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn keys_pressed_in_a_focused_wrapper_play_and_end_notes_while_the_main_window_is_unfocused() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.windows(
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)]),
            false,
        );
        rig.windows(
            0.3,
            (false, vec![]),
            (true, vec![key(Key::A, false, false)]),
            false,
        );
        rig.windows(0.1, (false, vec![]), (true, vec![]), false);
        let events = rig.drain();
        let expected = notes(&rig, &[Key::A]);
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn a_focused_text_field_in_the_wrapper_blocks_its_keys() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        // The first frame gives the field focus; the key comes on the next.
        rig.windows(0.016, (false, vec![]), (true, vec![]), true);
        rig.windows(
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)]),
            true,
        );
        assert!(ons(&rig.drain()).is_empty());
    });
}

#[test]
fn a_key_pressed_in_the_main_window_and_released_in_the_wrapper_still_gets_its_note_off() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.frame(0.016, vec![key(Key::A, true, false)]);
        rig.windows(
            0.1,
            (false, vec![]),
            (true, vec![key(Key::A, false, false)]),
            false,
        );
        rig.windows(0.1, (false, vec![]), (true, vec![]), false);
        let events = rig.drain();
        assert_eq!(ons(&events), notes(&rig, &[Key::A]));
        assert_eq!(offs(&events), notes(&rig, &[Key::A]));
    });
}

#[test]
fn a_key_pressed_in_the_wrapper_and_released_in_the_main_window_still_gets_its_note_off() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.windows(
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)]),
            false,
        );
        rig.frame(0.1, vec![key(Key::A, false, false)]);
        rig.quiet_frames(5);
        let events = rig.drain();
        assert_eq!(ons(&events), notes(&rig, &[Key::A]));
        assert_eq!(offs(&events), notes(&rig, &[Key::A]));
    });
}

#[test]
fn every_held_note_is_released_when_no_window_is_focused() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.frame(0.016, CHORD.iter().map(|k| key(*k, true, false)).collect());
        rig.windows(0.016, (false, vec![]), (false, vec![]), false);
        let events = rig.drain();
        let expected = sorted(notes(&rig, &CHORD));
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn an_effect_wrapper_with_a_docked_native_gui_feeds_no_keys_of_its_own() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.windows_docked(
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)]),
            false,
            true,
        );
        assert!(ons(&rig.drain()).is_empty());
    });
}

#[test]
fn keys_pressed_in_a_focused_piano_roll_play_and_end_notes_while_the_main_window_is_unfocused() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, piano, _) = Rig::with_piano_roll();
        let none = egui::Modifiers::NONE;
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        rig.with_piano(
            &piano,
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)], none),
        );
        rig.with_piano(
            &piano,
            0.3,
            (false, vec![]),
            (true, vec![key(Key::A, false, false)], none),
        );
        rig.with_piano(&piano, 0.1, (false, vec![]), (true, vec![], none));
        let events = rig.drain();
        let expected = notes(&rig, &[Key::A]);
        assert_eq!(ons(&events), expected);
        assert_eq!(offs(&events), expected);
    });
}

#[test]
fn a_held_key_survives_frames_in_which_the_piano_roll_stays_focused() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, piano, _) = Rig::with_piano_roll();
        let none = egui::Modifiers::NONE;
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        rig.with_piano(
            &piano,
            0.016,
            (false, vec![]),
            (true, vec![key(Key::A, true, false)], none),
        );
        for _ in 0..20 {
            rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        }
        let events = rig.drain();
        assert_eq!(ons(&events), notes(&rig, &[Key::A]));
        assert!(offs(&events).is_empty(), "{events:?}");
    });
}

#[test]
fn ctrl_z_in_the_piano_roll_is_still_undo_and_plays_no_note() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, piano, clip_id) = Rig::with_piano_roll();
        let none = egui::Modifiers::NONE;
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        let clip = rig.piano_clip(clip_id);
        let before = clip.history_entry();
        clip.history.push(before);
        clip.performance.vary_per_pass = !clip.performance.vary_per_pass;
        let changed = clip.performance.vary_per_pass;
        let ctrl_z = egui::Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        rig.with_piano(
            &piano,
            0.016,
            (false, vec![]),
            (true, vec![ctrl_z], egui::Modifiers::COMMAND),
        );
        assert_ne!(
            rig.piano_clip(clip_id).performance.vary_per_pass,
            changed,
            "Ctrl+Z undid the edit"
        );
        assert!(ons(&rig.drain()).is_empty());
    });
}

#[test]
fn a_new_clips_piano_roll_plays_at_once_and_its_focused_name_field_plays_no_note() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, piano, clip_id) = Rig::with_piano_roll();
        let none = egui::Modifiers::NONE;
        let typed_a = |rig: &mut Rig| {
            let events = vec![key(Key::A, true, false), egui::Event::Text("a".into())];
            rig.with_piano(&piano, 0.016, (false, vec![]), (true, events, none));
            ons(&rig.drain())
        };
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        assert_eq!(typed_a(&mut rig), notes(&rig, &[Key::A]));
        // The rig draws the roll on a context of its own; the app's shares the main one.
        let window = crate::editor_window::EditorWindow::PianoRoll(clip_id);
        let field = crate::ui::widgets::name_field_id(window);
        piano.memory_mut(|m| m.request_focus(field));
        let release = vec![key(Key::A, false, false)];
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, release, none));
        rig.drain();
        assert!(typed_a(&mut rig).is_empty());
        let name = rig.piano_clip(clip_id).name.clone();
        let typed = crate::ui::widgets::TypedNames::new(&piano).take(window);
        assert_eq!(typed, Some(name + "a"), "the field took only the second");
    });
}

#[test]
fn a_letter_typed_over_a_dialog_of_the_piano_roll_plays_no_note() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, piano, _) = Rig::with_piano_roll();
        let none = egui::Modifiers::NONE;
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, vec![], none));
        // What Quantize's `modal_window` notes in every pass it draws.
        crate::ui::window_placement::note_modal_dialog(&piano);
        let events = vec![key(Key::A, true, false)];
        rig.with_piano(&piano, 0.016, (false, vec![]), (true, events, none));
        assert!(ons(&rig.drain()).is_empty());
    });
}

#[test]
fn a_modal_dialog_gates_the_computer_keyboard_but_not_midi_devices() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new();
        // A dialog noted in the last pass is showing for this frame.
        crate::ui::window_placement::note_modal_dialog(&rig.ctx);
        rig.frame(0.016, vec![key(Key::A, true, false)]);
        rig.app.midi.receive_for_test(&[0x90, 60, 100]);
        crate::ui::window_placement::note_modal_dialog(&rig.ctx);
        rig.frame(0.016, vec![key(Key::A, false, false)]);
        let events = rig.drain();
        assert_eq!(
            ons(&events),
            vec![60],
            "only the MIDI device's note: {events:?}"
        );

        // With the dialog answered the same key plays.
        rig.quiet_frames(3);
        rig.frame(0.016, vec![key(Key::A, true, false)]);
        let after = ons(&rig.drain());
        assert_eq!(after, notes(&rig, &[Key::A]), "the key plays again");
    });
}
