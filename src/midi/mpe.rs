//! MPE on one input device (MMA RP-053): per-note bend, pressure and timbre
//! from member channels become note expressions, and a poly aftertouch key
//! becomes that key's pressure. Pure: the handler (`midi.rs`) applies the
//! output under the `LiveTargets` lock, so nothing here locks or allocates
//! beyond the returned list.

use super::ParsedMidi;
use crate::midi_clip::{brightness_from_cc74, NoteExpressionKind};

/// What the handler does for one incoming message.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MpeOut {
    /// A member channel's note: starts on the instrument channel `channel`.
    NoteOn {
        note: u8,
        velocity: u8,
        channel: u8,
    },
    NoteOff {
        note: u8,
        channel: u8,
    },
    /// A value for the note `note` held on wire channel `channel`.
    Expression {
        note: u8,
        channel: u8,
        kind: NoteExpressionKind,
        value: f32,
    },
    /// The message is not MPE's: the handler treats it as for a plain device.
    PassThrough,
    /// The device sent an MPE Configuration Message.
    Configured,
}

/// Member bend range of a zone before RPN 0 changes it.
const DEFAULT_MEMBER_RANGE: u8 = 48;
const BEND_CENTRE: u16 = 8192;
const TIMBRE_CENTRE: u8 = 64;
const MAX_TUNING: f32 = 48.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// Zone master (channel 0 lower, 15 upper): treated as a plain channel.
    Master,
    /// Member of the zone `0` = lower, `1` = upper.
    Member(usize),
    Outside,
}

/// One member channel's last values and its sounding notes.
#[derive(Clone, Debug)]
struct Member {
    bend: u16,
    pressure: u8,
    timbre: u8,
    notes: Vec<u8>,
}

impl Default for Member {
    fn default() -> Self {
        Self {
            bend: BEND_CENTRE,
            pressure: 0,
            timbre: TIMBRE_CENTRE,
            notes: Vec::new(),
        }
    }
}

impl Member {
    fn tuning(&self, range: u8) -> f32 {
        let semitones = (f32::from(self.bend) - f32::from(BEND_CENTRE)) / f32::from(BEND_CENTRE);
        (semitones * f32::from(range)).clamp(-MAX_TUNING, MAX_TUNING)
    }

    fn pressure_value(&self) -> f32 {
        f32::from(self.pressure) / 127.0
    }

    fn timbre_value(&self) -> f32 {
        brightness_from_cc74(self.timbre)
    }
}

#[derive(Clone, Copy, Default)]
struct Rpn {
    msb: u8,
    lsb: u8,
}

/// The MPE state of one device. Zone `0` is the lower zone (master channel 0,
/// members 1..=n), zone `1` the upper (master 15, members 14 downward).
pub(super) struct MpeInput {
    members: [u8; 2],
    member_range: [u8; 2],
    channels: [Member; 16],
    rpn: [Rpn; 16],
}

impl Default for MpeInput {
    fn default() -> Self {
        Self {
            // A device switched on by hand without a configuration message
            // gets the lower zone over all 15 other channels, as controllers
            // ship.
            members: [15, 0],
            member_range: [DEFAULT_MEMBER_RANGE; 2],
            channels: Default::default(),
            rpn: [Rpn { msb: 127, lsb: 127 }; 16],
        }
    }
}

impl MpeInput {
    fn role(&self, channel: u8) -> Role {
        let [lower, upper] = self.members;
        if lower > 0 && channel == 0 {
            Role::Master
        } else if channel >= 1 && channel <= lower {
            Role::Member(0)
        } else if upper > 0 && channel == 15 {
            Role::Master
        } else if upper > 0 && channel < 15 && channel >= 15 - upper {
            Role::Member(1)
        } else {
            Role::Outside
        }
    }

    /// Sets a zone's member count (0 turns it off), resets its range, and
    /// shrinks the other zone so the two never share a channel.
    fn configure(&mut self, zone: usize, members: u8) {
        let members = members.min(15);
        self.members[zone] = members;
        self.member_range[zone] = DEFAULT_MEMBER_RANGE;
        let other = 1 - zone;
        if members > 0 {
            self.members[other] = self.members[other].min(14u8.saturating_sub(members));
        }
    }

    /// What to do for `msg`. `mpe_on` is the device's switch; the RPN tracking
    /// runs either way so a configuration message is noticed on a device that
    /// is still off.
    pub(super) fn process(&mut self, msg: ParsedMidi, mpe_on: bool) -> Vec<MpeOut> {
        let ParsedMidi {
            status,
            channel,
            data1,
            data2,
        } = msg;
        let mut out = Vec::new();
        if status == 0xB0 {
            let on_member = mpe_on && matches!(self.role(channel), Role::Member(_));
            if self.track_rpn(channel, data1, data2, &mut out) {
                // A member channel's RPN traffic is MPE's own; elsewhere the
                // instrument hears it as today.
                if !on_member {
                    out.insert(0, MpeOut::PassThrough);
                }
                return out;
            }
        }
        let role = if mpe_on {
            self.role(channel)
        } else {
            Role::Outside
        };
        let Role::Member(zone) = role else {
            if status == 0xA0 {
                out.push(MpeOut::Expression {
                    note: data1,
                    channel,
                    kind: NoteExpressionKind::Pressure,
                    value: f32::from(data2.min(127)) / 127.0,
                });
            } else {
                out.push(MpeOut::PassThrough);
            }
            return out;
        };
        let range = self.member_range[zone];
        let state = &mut self.channels[usize::from(channel)];
        let each = |state: &Member, kind: NoteExpressionKind, value: f32, out: &mut Vec<MpeOut>| {
            for &note in &state.notes {
                out.push(MpeOut::Expression {
                    note,
                    channel,
                    kind,
                    value,
                });
            }
        };
        match status {
            0x90 if data2 > 0 => {
                if !state.notes.contains(&data1) {
                    state.notes.push(data1);
                }
                out.push(MpeOut::NoteOn {
                    note: data1,
                    velocity: data2,
                    channel,
                });
                let initial = [
                    (NoteExpressionKind::Tuning, state.tuning(range)),
                    (NoteExpressionKind::Pressure, state.pressure_value()),
                    (NoteExpressionKind::Brightness, state.timbre_value()),
                ];
                for (kind, value) in initial {
                    if value != kind.default_value() {
                        out.push(MpeOut::Expression {
                            note: data1,
                            channel,
                            kind,
                            value,
                        });
                    }
                }
            }
            0x80 | 0x90 => {
                state.notes.retain(|&n| n != data1);
                out.push(MpeOut::NoteOff {
                    note: data1,
                    channel,
                });
                if state.notes.is_empty() {
                    *state = Member::default();
                }
            }
            0xE0 => {
                state.bend = (u16::from(data2) << 7) | u16::from(data1);
                each(
                    state,
                    NoteExpressionKind::Tuning,
                    state.tuning(range),
                    &mut out,
                );
            }
            0xD0 => {
                state.pressure = data1;
                each(
                    state,
                    NoteExpressionKind::Pressure,
                    state.pressure_value(),
                    &mut out,
                );
            }
            0xB0 if data1 == 74 => {
                state.timbre = data2;
                each(
                    state,
                    NoteExpressionKind::Brightness,
                    state.timbre_value(),
                    &mut out,
                );
            }
            0xB0 => out.push(MpeOut::PassThrough),
            // Poly aftertouch and program change mean nothing on a member channel.
            _ => {}
        }
        out
    }

    /// Follows the RPN select and data CCs of `channel`; true for those four
    /// CCs. Applies RPN 6 (a configuration message) and RPN 0 (a member
    /// range) when their data arrives.
    fn track_rpn(&mut self, channel: u8, cc: u8, value: u8, out: &mut Vec<MpeOut>) -> bool {
        let rpn = &mut self.rpn[usize::from(channel)];
        match cc {
            101 => rpn.msb = value,
            100 => rpn.lsb = value,
            38 => {}
            6 => match (rpn.msb, rpn.lsb) {
                (0, 6) if channel == 0 || channel == 15 => {
                    self.configure(usize::from(channel == 15), value);
                    out.push(MpeOut::Configured);
                }
                (0, 0) => {
                    // The master's own range is the instrument's business: its
                    // bend passes through as raw MIDI.
                    if let Role::Member(zone) = self.role(channel) {
                        self.member_range[zone] = value.min(48);
                    }
                }
                _ => {}
            },
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests;
