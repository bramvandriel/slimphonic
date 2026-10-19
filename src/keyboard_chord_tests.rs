//! The computer keyboard's chord path end to end: egui key events in,
//! live events on the target track out.

use super::*;
use crate::live_events::LiveEvent::{self, NoteOff, NoteOn};
use egui::Key;

struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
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
        app.keyboard_as_midi_enabled = true;
        app.midi.set_routes(app.live_routes());
        Rig {
            app,
            ctx,
            time: 1.0,
            idx,
        }
    }

    /// One egui frame carrying `events`, `dt` seconds after the last.
    fn frame(&mut self, dt: f64, events: Vec<egui::Event>) {
        self.time += dt;
        let raw = egui::RawInput {
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let _ = self
            .ctx
            .run(raw, |ctx| app.drive_computer_keyboard(ctx, true));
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
            computer_keyboard::note_for_physical_key(
                *k,
                rig.app.keyboard_root,
                rig.app.keyboard_scale,
            )
            .unwrap()
        })
        .collect()
}

fn offs(events: &[LiveEvent]) -> Vec<u8> {
    let mut v: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            NoteOff { note } => Some(*note),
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
