use super::*;
use crate::live_events::LiveEvent;
use crate::midi::routing::{Destination, LiveRoutes};
use crate::midi::{handle_midi_message, LiveTargets};
use crate::midi_clip::NoteExpressionKind::{Brightness, Pressure, Tuning};
use std::sync::{Arc, Mutex};

fn msg(status: u8, channel: u8, data1: u8, data2: u8) -> ParsedMidi {
    ParsedMidi {
        status,
        channel,
        data1,
        data2,
    }
}

fn bend(channel: u8, value: u16) -> ParsedMidi {
    msg(0xE0, channel, (value & 0x7f) as u8, (value >> 7) as u8)
}

fn cc(channel: u8, cc: u8, value: u8) -> ParsedMidi {
    msg(0xB0, channel, cc, value)
}

fn expr(note: u8, channel: u8, kind: NoteExpressionKind, value: f32) -> MpeOut {
    MpeOut::Expression {
        note,
        channel,
        kind,
        value,
    }
}

/// Selects `rpn` on `channel` and sends its data MSB.
fn rpn(mpe: &mut MpeInput, channel: u8, rpn: u8, data: u8, mpe_on: bool) -> Vec<MpeOut> {
    mpe.process(cc(channel, 101, 0), mpe_on);
    mpe.process(cc(channel, 100, rpn), mpe_on);
    mpe.process(cc(channel, 6, data), mpe_on)
}

#[test]
fn initial_values_sent_before_the_note_on_arrive_right_after_it() {
    let mut mpe = MpeInput::default();
    assert!(mpe.process(bend(2, 16383), true).is_empty());
    assert!(mpe.process(msg(0xD0, 2, 127, 0), true).is_empty());
    assert!(mpe.process(cc(2, 74, 127), true).is_empty());
    let out = mpe.process(msg(0x90, 2, 60, 100), true);
    assert_eq!(out.len(), 4);
    assert_eq!(
        out[0],
        MpeOut::NoteOn {
            note: 60,
            velocity: 100,
            channel: 2
        }
    );
    assert!(matches!(out[1], MpeOut::Expression { kind: Tuning, .. }));
    assert_eq!(out[2], expr(60, 2, Pressure, 1.0));
    assert_eq!(out[3], expr(60, 2, Brightness, 1.0));
}

#[test]
fn neutral_values_send_no_expression_with_the_note_on() {
    let mut mpe = MpeInput::default();
    let out = mpe.process(msg(0x90, 2, 60, 100), true);
    assert_eq!(out.len(), 1);
}

#[test]
fn bend_becomes_tuning_at_the_member_range_and_after_rpn_0() {
    let mut mpe = MpeInput::default();
    mpe.process(msg(0x90, 1, 60, 100), true);
    let out = mpe.process(bend(1, 16383), true);
    let [MpeOut::Expression { value, .. }] = out[..] else {
        panic!("one expression, got {out:?}");
    };
    assert!((value - 47.994).abs() < 0.01, "{value}");
    assert_eq!(rpn(&mut mpe, 1, 0, 24, true), []);
    let out = mpe.process(bend(1, 0), true);
    assert_eq!(out, [expr(60, 1, Tuning, -24.0)]);
}

#[test]
fn rpn_0_on_a_member_sets_the_range_for_the_whole_zone() {
    let mut mpe = MpeInput::default();
    rpn(&mut mpe, 1, 0, 12, true);
    mpe.process(msg(0x90, 5, 60, 100), true);
    assert_eq!(mpe.process(bend(5, 0), true), [expr(60, 5, Tuning, -12.0)]);
}

#[test]
fn rpn_0_on_the_master_leaves_the_members_alone() {
    let mut mpe = MpeInput::default();
    assert_eq!(rpn(&mut mpe, 0, 0, 2, true), [MpeOut::PassThrough]);
    mpe.process(msg(0x90, 1, 60, 100), true);
    assert_eq!(mpe.process(bend(1, 0), true), [expr(60, 1, Tuning, -48.0)]);
}

#[test]
fn two_notes_on_one_key_on_two_channels_get_separate_expressions() {
    let mut mpe = MpeInput::default();
    mpe.process(msg(0x90, 2, 60, 100), true);
    mpe.process(msg(0x90, 3, 60, 100), true);
    assert_eq!(mpe.process(msg(0xD0, 2, 64, 0), true).len(), 1);
    let out = mpe.process(msg(0xD0, 3, 127, 0), true);
    assert_eq!(out, [expr(60, 3, Pressure, 1.0)]);
}

#[test]
fn a_member_bend_reaches_every_note_sounding_on_its_channel() {
    let mut mpe = MpeInput::default();
    mpe.process(msg(0x90, 2, 60, 100), true);
    mpe.process(msg(0x90, 2, 64, 100), true);
    let out = mpe.process(bend(2, 8192), true);
    assert_eq!(out, [expr(60, 2, Tuning, 0.0), expr(64, 2, Tuning, 0.0)]);
}

#[test]
fn note_off_resets_the_channel_to_neutral() {
    let mut mpe = MpeInput::default();
    mpe.process(msg(0x90, 2, 60, 100), true);
    mpe.process(bend(2, 16383), true);
    mpe.process(msg(0xD0, 2, 100, 0), true);
    let out = mpe.process(msg(0x80, 2, 60, 0), true);
    assert_eq!(
        out,
        [MpeOut::NoteOff {
            note: 60,
            channel: 2
        }]
    );
    let out = mpe.process(msg(0x90, 2, 62, 90), true);
    assert_eq!(out.len(), 1, "the next note starts neutral: {out:?}");
}

#[test]
fn a_note_on_with_velocity_zero_releases() {
    let mut mpe = MpeInput::default();
    mpe.process(msg(0x90, 2, 60, 100), true);
    assert_eq!(
        mpe.process(msg(0x90, 2, 60, 0), true),
        [MpeOut::NoteOff {
            note: 60,
            channel: 2
        }]
    );
}

#[test]
fn a_configuration_message_is_reported_and_zero_members_turn_the_zone_off() {
    let mut mpe = MpeInput::default();
    let out = rpn(&mut mpe, 0, 6, 15, false);
    assert!(out.contains(&MpeOut::Configured), "{out:?}");
    assert_eq!(mpe.members, [15, 0]);
    rpn(&mut mpe, 0, 6, 0, true);
    assert_eq!(mpe.members, [0, 0]);
    assert_eq!(
        mpe.process(msg(0x90, 1, 60, 100), true),
        [MpeOut::PassThrough],
        "no zone, no member channels"
    );
}

#[test]
fn an_upper_zone_takes_channels_from_the_top_and_shrinks_the_lower() {
    let mut mpe = MpeInput::default();
    rpn(&mut mpe, 15, 6, 4, true);
    assert_eq!(mpe.members, [10, 4]);
    assert_eq!(mpe.role(15), Role::Master);
    assert_eq!(mpe.role(14), Role::Member(1));
    assert_eq!(mpe.role(11), Role::Member(1));
    assert_eq!(mpe.role(10), Role::Member(0));
    assert_eq!(mpe.role(0), Role::Master);
}

#[test]
fn poly_aftertouch_on_a_plain_device_is_that_keys_pressure() {
    let mut mpe = MpeInput::default();
    let out = mpe.process(msg(0xA0, 0, 60, 127), false);
    assert_eq!(out, [expr(60, 0, Pressure, 1.0)]);
}

#[test]
fn a_plain_device_passes_everything_else_through() {
    let mut mpe = MpeInput::default();
    assert_eq!(
        mpe.process(msg(0x90, 1, 60, 100), false),
        [MpeOut::PassThrough]
    );
    assert_eq!(mpe.process(bend(1, 0), false), [MpeOut::PassThrough]);
    assert_eq!(mpe.process(cc(1, 74, 9), false), [MpeOut::PassThrough]);
}

#[test]
fn master_channel_bend_and_ccs_pass_through() {
    let mut mpe = MpeInput::default();
    assert_eq!(mpe.process(bend(0, 100), true), [MpeOut::PassThrough]);
    assert_eq!(mpe.process(cc(0, 74, 9), true), [MpeOut::PassThrough]);
    assert_eq!(mpe.process(cc(0, 64, 127), true), [MpeOut::PassThrough]);
}

// The handler: one MPE device against a recording track.

const PAD: u16 = 2;

struct Rig {
    targets: Mutex<LiveTargets>,
    track: Arc<crate::audio::TrackHandle>,
    last_events: crate::midi::LastEvents,
    ctx: eframe::egui::Context,
}

impl Rig {
    fn new(mpe_on: bool) -> Self {
        let track = crate::audio::TrackHandle::new(1);
        let targets = LiveTargets {
            routes: LiveRoutes {
                pool: vec![Destination::recordable(track.clone(), None)],
                mpe_devices: if mpe_on { vec![PAD] } else { Vec::new() },
                ..LiveRoutes::default()
            },
            ..LiveTargets::default()
        };
        Self {
            targets: Mutex::new(targets),
            track,
            last_events: Default::default(),
            ctx: eframe::egui::Context::default(),
        }
    }

    fn send(&self, message: &[u8]) {
        handle_midi_message(PAD, message, &self.targets, &self.last_events, &self.ctx);
    }

    fn events(&self) -> Vec<LiveEvent> {
        std::iter::from_fn(|| self.track.pop_live_event()).collect()
    }
}

#[test]
fn an_mpe_note_reaches_the_track_on_its_member_channel_with_its_expressions() {
    let rig = Rig::new(true);
    rig.send(&[0xE2, 0x7f, 0x7f]);
    rig.send(&[0x92, 60, 100]);
    rig.send(&[0xE2, 0x00, 0x40]);
    rig.send(&[0x82, 60, 0]);
    let events = rig.events();
    assert!(
        matches!(
            events[0],
            LiveEvent::NoteOn {
                note: 60,
                channel: 2,
                ..
            }
        ),
        "{events:?}"
    );
    assert!(matches!(
        events[1],
        LiveEvent::NoteExpression {
            note: 60,
            channel: 2,
            kind: Tuning,
            ..
        }
    ));
    assert!(matches!(
        events[2],
        LiveEvent::NoteExpression { note: 60, channel: 2, kind: Tuning, value, .. } if value == 0.0
    ));
    assert!(matches!(
        events[3],
        LiveEvent::NoteOff {
            note: 60,
            channel: 2
        }
    ));
    assert_eq!(events.len(), 4);
}

#[test]
fn a_member_cc74_does_not_move_a_controller_link() {
    let rig = Rig::new(true);
    rig.targets.lock().unwrap().routes.links.push((PAD, 2, 74));
    rig.send(&[0x92, 60, 100]);
    rig.send(&[0xB2, 74, 100]);
    assert!(rig.targets.lock().unwrap().inbox.queue.pop().is_none());
    assert!(rig.targets.lock().unwrap().last_moved.is_none());
    let events = rig.events();
    assert!(events.iter().any(|e| matches!(
        e,
        LiveEvent::NoteExpression {
            kind: Brightness,
            channel: 2,
            ..
        }
    )));
}

#[test]
fn an_mpe_note_on_a_plain_device_is_an_ordinary_channel_zero_note() {
    let rig = Rig::new(false);
    rig.send(&[0x92, 60, 100]);
    rig.send(&[0x82, 60, 0]);
    let events = rig.events();
    assert!(matches!(events[0], LiveEvent::NoteOn { channel: 0, .. }));
    assert!(matches!(events[1], LiveEvent::NoteOff { channel: 0, .. }));
}

#[test]
fn poly_aftertouch_on_a_plain_device_reaches_the_held_notes_track() {
    let rig = Rig::new(false);
    rig.send(&[0x90, 60, 100]);
    rig.send(&[0xA0, 60, 127]);
    rig.send(&[0xA0, 61, 127]);
    let events = rig.events();
    assert_eq!(
        events.len(),
        2,
        "the unheld key has nowhere to go: {events:?}"
    );
    assert!(matches!(
        events[1],
        LiveEvent::NoteExpression {
            note: 60,
            channel: 0,
            kind: Pressure,
            ..
        }
    ));
}

#[test]
fn a_configuration_message_lands_in_the_inbox_once() {
    let rig = Rig::new(false);
    for _ in 0..2 {
        rig.send(&[0xB0, 101, 0]);
        rig.send(&[0xB0, 100, 6]);
        rig.send(&[0xB0, 6, 15]);
    }
    let inbox = rig.targets.lock().unwrap().inbox.clone();
    assert_eq!(*inbox.mpe_configured.lock().unwrap(), vec![PAD]);
}
