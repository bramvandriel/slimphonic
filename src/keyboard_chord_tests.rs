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
        app.computer_keys.keyboard_as_midi_enabled = true;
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
        let (main_focused, wrapper_focused) = (main.0, wrapper.0);
        let (main_raw, wrapper_raw) = (raw(main), raw(wrapper));
        let app = &mut self.app;
        let enabled = app.computer_keys.keyboard_as_midi_enabled;
        let _ = crate::headless_frame::run_frame(&self.ctx, main_raw, |ui| {
            let ctx = &ui.ctx().clone();
            app.computer_keys
                .keyboard_feed
                .feed(ctx, enabled, main_focused);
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
                enabled,
                wrapper_focused,
                docked,
            );
        });
        app.computer_keys.keyboard_feed.absorb(wrapper_feed);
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
        .map(|k| {
            computer_keyboard::note_for_physical_key(*k, rig.app.computer_keys.keyboard).unwrap()
        })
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
