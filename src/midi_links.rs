//! Controller links, the pure half: how a hardware knob's CC values read
//! (absolute, or one of three relative encodings), how many knob percent a
//! message moves, and the "last moved CC" tracker the MIDI thread feeds.
//! The session glue is `app_midi_links.rs`; the diverting is `midi.rs`.

use crate::midi::DeviceId;
use crate::parameters::ParameterId;

/// How a relative encoder writes a step into the 7-bit CC value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RelativeEncoding {
    /// 1..63 up, 127..65 down.
    TwosComplement,
    /// 65.. up, 63.. down, 64 is rest.
    BinaryOffset,
    /// 1..63 up, 65..127 down (bit 6 is the sign).
    SignBit,
}

impl RelativeEncoding {
    /// The signed step `value` stands for.
    pub(crate) fn decode(self, value: u8) -> i32 {
        let v = i32::from(value.min(127));
        match self {
            RelativeEncoding::TwosComplement => {
                if v < 64 {
                    v
                } else {
                    v - 128
                }
            }
            RelativeEncoding::BinaryOffset => v - 64,
            RelativeEncoding::SignBit => {
                if v < 64 {
                    v
                } else {
                    -(v - 64)
                }
            }
        }
    }

    /// Whether `value` is a small step in this encoding. The rest value
    /// (0, or 64 for binary offset) is a step of none and is never sent by
    /// an encoder, which is what keeps an absolute knob sweeping through
    /// 64 from reading as relative.
    fn is_small_step(self, value: u8) -> bool {
        match self {
            RelativeEncoding::TwosComplement => matches!(value, 1..=3 | 124..=127),
            RelativeEncoding::BinaryOffset => matches!(value, 61..=63 | 65..=67),
            RelativeEncoding::SignBit => matches!(value, 1..=3 | 65..=67),
        }
    }

    /// The project file's word for this encoding.
    pub(crate) fn id(self) -> &'static str {
        match self {
            RelativeEncoding::TwosComplement => "relative-twos",
            RelativeEncoding::BinaryOffset => "relative-offset",
            RelativeEncoding::SignBit => "relative-sign",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LinkMode {
    Absolute,
    Relative(RelativeEncoding),
}

impl LinkMode {
    /// Every mode, for a picker.
    pub(crate) const ALL: [LinkMode; 4] = [
        LinkMode::Absolute,
        LinkMode::Relative(RelativeEncoding::TwosComplement),
        LinkMode::Relative(RelativeEncoding::BinaryOffset),
        LinkMode::Relative(RelativeEncoding::SignBit),
    ];

    /// The project file's word for this mode.
    pub(crate) fn id(self) -> &'static str {
        match self {
            LinkMode::Absolute => "absolute",
            LinkMode::Relative(encoding) => encoding.id(),
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<LinkMode> {
        LinkMode::ALL.into_iter().find(|mode| mode.id() == id)
    }
}

/// One hardware CC bound to one automatable parameter.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct ControllerLink {
    pub device: DeviceId,
    /// Wire channel, 0..=15.
    pub channel: u8,
    pub cc: u8,
    pub target: ParameterId,
    pub mode: LinkMode,
    /// The user picked `mode`; until then it is the detected one.
    pub mode_overridden: bool,
    /// Set by "Detect again": the next wiggle of this CC after this time
    /// (`live_events::now_ns`) sets `mode`. Not saved.
    pub redetect_after_ns: Option<u64>,
    /// False once the target's plugin was replaced or removed or its track
    /// deleted; the device being unplugged is not part of it.
    pub active: bool,
}

impl ControllerLink {
    /// An active link from its saved record, aimed at `target` (resolved by the caller).
    pub(crate) fn from_saved(
        data: &crate::project::ControllerLinkData,
        mode: LinkMode,
        target: ParameterId,
    ) -> Self {
        ControllerLink {
            device: DeviceId::new(data.device.clone()),
            channel: data.channel.min(15),
            cc: data.cc.min(127),
            target,
            mode,
            mode_overridden: data.mode_overridden,
            redetect_after_ns: None,
            active: true,
        }
    }
}

/// A linked CC message on its way from the MIDI thread to the GUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkedCcEvent {
    /// The device's registry index.
    pub device: u16,
    pub channel: u8,
    pub cc: u8,
    pub value: u8,
    pub now_ns: u64,
}

const DETECT_MIN_MESSAGES: usize = 4;
/// A step per message is limited so an absolute message on a relative link
/// cannot jump the knob.
const MAX_STEPS: i32 = 8;
const MOVED_WITHIN_NS: u64 = 1_000_000_000;
const HISTORY: usize = 8;

/// Reads a wiggle's last values: relative when at least four messages and
/// at least 75 % of them are small steps of one encoding, else absolute.
/// Two's complement wins a tie with binary offset, then sign bit.
pub(crate) fn detect_mode(last_values: &[u8]) -> LinkMode {
    if last_values.len() < DETECT_MIN_MESSAGES {
        return LinkMode::Absolute;
    }
    for encoding in [
        RelativeEncoding::TwosComplement,
        RelativeEncoding::BinaryOffset,
        RelativeEncoding::SignBit,
    ] {
        let fits = last_values
            .iter()
            .filter(|&&v| encoding.is_small_step(v))
            .count();
        if fits * 4 >= last_values.len() * 3 {
            return LinkMode::Relative(encoding);
        }
    }
    LinkMode::Absolute
}

pub(crate) fn clamp_delta(steps: i32) -> i32 {
    steps.clamp(-MAX_STEPS, MAX_STEPS)
}

/// Knob percent of an absolute CC value.
pub(crate) fn percent_for_absolute(cc: u8) -> f32 {
    100.0 * f32::from(cc.min(127)) / 127.0
}

/// Knob percent of a relative step.
pub(crate) fn step_percent(delta: i32) -> f32 {
    delta as f32 * 100.0 / 128.0
}

/// The CC the MIDI thread saw move last, with its last eight values.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LastMoved {
    device: u16,
    channel: u8,
    cc: u8,
    values: [u8; HISTORY],
    len: usize,
    last_ns: u64,
}

impl LastMoved {
    pub(crate) fn new(device: u16, channel: u8, cc: u8, value: u8, now_ns: u64) -> Self {
        let mut values = [0; HISTORY];
        values[0] = value;
        LastMoved {
            device,
            channel,
            cc,
            values,
            len: 1,
            last_ns: now_ns,
        }
    }

    pub(crate) fn is(&self, device: u16, channel: u8, cc: u8) -> bool {
        (self.device, self.channel, self.cc) == (device, channel, cc)
    }

    /// Another message of the same CC.
    pub(crate) fn push(&mut self, value: u8, now_ns: u64) {
        if now_ns.saturating_sub(self.last_ns) > MOVED_WITHIN_NS {
            *self = LastMoved::new(self.device, self.channel, self.cc, value, now_ns);
            return;
        }
        if self.len == HISTORY {
            self.values.rotate_left(1);
            self.values[HISTORY - 1] = value;
        } else {
            self.values[self.len] = value;
            self.len += 1;
        }
        self.last_ns = now_ns;
    }

    /// Two messages, the later within a second of the earlier: a knob being
    /// turned, not a stray message.
    pub(crate) fn moved(&self) -> bool {
        self.len >= 2
    }

    pub(crate) fn snapshot(&self) -> LastMovedCc {
        LastMovedCc {
            device: self.device,
            channel: self.channel,
            cc: self.cc,
            mode: detect_mode(&self.values[..self.len]),
            since_ns: self.last_ns,
        }
    }
}

/// What the GUI reads of the tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LastMovedCc {
    pub device: u16,
    pub channel: u8,
    pub cc: u8,
    pub mode: LinkMode,
    /// When it last moved (`live_events::now_ns`).
    pub since_ns: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1_000_000_000;

    #[test]
    fn relative_encodings_decode() {
        use RelativeEncoding::*;
        assert_eq!([1, 2, 63].map(|v| TwosComplement.decode(v)), [1, 2, 63]);
        assert_eq!(
            [127, 126, 65].map(|v| TwosComplement.decode(v)),
            [-1, -2, -63]
        );
        assert_eq!(TwosComplement.decode(0), 0);
        assert_eq!([65, 66, 127].map(|v| BinaryOffset.decode(v)), [1, 2, 63]);
        assert_eq!([63, 62, 1].map(|v| BinaryOffset.decode(v)), [-1, -2, -63]);
        assert_eq!(BinaryOffset.decode(64), 0);
        assert_eq!([1, 2, 63].map(|v| SignBit.decode(v)), [1, 2, 63]);
        assert_eq!([65, 66, 127].map(|v| SignBit.decode(v)), [-1, -2, -63]);
    }

    #[test]
    fn detect_mode_prefers_relative_for_centre_clusters() {
        use RelativeEncoding::*;
        assert_eq!(
            detect_mode(&[1, 1, 127, 2, 1, 126]),
            LinkMode::Relative(TwosComplement)
        );
        assert_eq!(
            detect_mode(&[65, 66, 63, 65, 65, 62]),
            LinkMode::Relative(BinaryOffset)
        );
        assert_eq!(
            detect_mode(&[1, 2, 65, 66, 1, 65]),
            LinkMode::Relative(SignBit)
        );
        // Three of four is the threshold; two of four is not enough.
        assert_eq!(
            detect_mode(&[1, 1, 2, 90]),
            LinkMode::Relative(TwosComplement)
        );
        assert_eq!(detect_mode(&[1, 1, 50, 90]), LinkMode::Absolute);
        // Too few messages to tell.
        assert_eq!(detect_mode(&[1, 1, 1]), LinkMode::Absolute);
        assert_eq!(detect_mode(&[10, 40, 90, 120, 3, 100]), LinkMode::Absolute);
    }

    #[test]
    fn absolute_knob_near_64_is_not_relative() {
        assert_eq!(detect_mode(&[60, 61, 62, 63, 64, 65]), LinkMode::Absolute);
    }

    #[test]
    fn clamp_delta_bounds_steps() {
        assert_eq!(clamp_delta(100), 8);
        assert_eq!(clamp_delta(-100), -8);
        assert_eq!(clamp_delta(3), 3);
        assert_eq!(percent_for_absolute(127), 100.0);
        assert_eq!(percent_for_absolute(0), 0.0);
        assert_eq!(step_percent(8), 6.25);
        assert_eq!(step_percent(-1), -100.0 / 128.0);
    }

    #[test]
    fn moved_needs_two_messages_within_a_second() {
        let mut cc = LastMoved::new(2, 0, 74, 10, 5 * SECOND);
        assert!(!cc.moved());
        cc.push(11, 5 * SECOND + SECOND / 2);
        assert!(cc.moved());
        // A gap of over a second restarts: one message is not a move.
        cc.push(12, 8 * SECOND);
        assert!(!cc.moved());
        cc.push(13, 8 * SECOND + 10);
        assert!(cc.moved());
    }

    #[test]
    fn the_last_moved_cc_is_recognised_by_its_address() {
        let mut cc = LastMoved::new(2, 0, 74, 10, 0);
        cc.push(11, 100);
        assert!(cc.is(2, 0, 74) && !cc.is(2, 1, 74));
    }

    #[test]
    fn the_history_keeps_the_last_eight_values() {
        let mut cc = LastMoved::new(2, 0, 7, 0, 0);
        for i in 1..=12u8 {
            cc.push(i, u64::from(i));
        }
        assert_eq!(&cc.values, &[5, 6, 7, 8, 9, 10, 11, 12]);
    }
}
