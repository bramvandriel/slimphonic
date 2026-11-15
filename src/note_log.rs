//! A track's notes as the audio thread sends them, kept for one block so
//! other tracks' effects can receive them: `TapEvent`, the log's entry
//! (the one shape every consumer converts from), and `RecordingSink`, the
//! `Instrument` decorator that fills the log while the scheduler and the
//! live-event drain talk to it as to the instrument. Nothing here assumes
//! the reader is an effect slot: a later MIDI send track reads the same
//! log.

use crate::instrument::{Instrument, TransportInfo};
use crate::midi_clip::NoteExpressionKind;

/// Entries a track's log holds per block, allocated once. An event past it
/// is dropped and counted (`DropoutCounters::midi_events_dropped`).
pub const NOTE_OUT_CAPACITY: usize = 2048;

/// What a log (and every copy of it) is allocated for: the capacity plus the
/// room releases still get (`note_input::admit`), so none is ever dropped
/// and nothing grows.
pub const NOTE_LOG_ROOM: usize = NOTE_OUT_CAPACITY + crate::note_input::HELD_NOTE_SLOTS;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TapKind {
    /// `key`, `a` the velocity 0..127.
    NoteOn,
    /// `key`, `a` the release velocity 0..127.
    NoteOff,
    /// For the note `key` / `note_id`; `a` the value in the kind's range.
    Expression(NoteExpressionKind),
    /// `key` is the controller number, `a` the value 0..127.
    ControlChange,
    /// `a` is the 14-bit value, 8192 = centre.
    PitchBend,
}

/// One event of a block, `offset_frames` into it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TapEvent {
    pub kind: TapKind,
    pub key: u8,
    pub channel: u8,
    /// -1 for none.
    pub note_id: i32,
    pub a: f32,
    pub b: f32,
    pub offset_frames: u32,
    /// `LIVE`, `BYPASS` and `GROUP`, read by a track's MIDI effects stage;
    /// never across the sandbox wire.
    pub flags: u8,
}

impl TapEvent {
    /// Played by a person just now (`Instrument::note_on_at`'s `live`).
    pub const LIVE: u8 = 1;
    /// Goes around the track's MIDI effects chain, straight to the instrument.
    pub const BYPASS: u8 = 2;
    /// Came from the Group's output on a member (set with `BYPASS`), so the member's stage
    /// can drop what it still holds back of it when the link goes.
    pub const GROUP: u8 = 4;

    /// An event with no note id and no flags.
    pub fn new(kind: TapKind, key: u8, channel: u8, a: f32, offset_frames: u32) -> Self {
        Self {
            kind,
            key,
            channel,
            note_id: -1,
            a,
            b: 0.0,
            offset_frames,
            flags: 0,
        }
    }

    /// The event with `flag` set.
    pub fn with_flag(self, flag: u8) -> Self {
        Self {
            flags: self.flags | flag,
            ..self
        }
    }

    pub fn is_live(&self) -> bool {
        self.flags & Self::LIVE != 0
    }

    pub fn is_bypass(&self) -> bool {
        self.flags & Self::BYPASS != 0
    }

    /// The note-off that ends a held note at a block's first frame, for a note whose own
    /// note-off will not come (a muted or rerouted source, a gap in a sandboxed plugin's jobs).
    pub fn release(channel: u8, key: u8) -> Self {
        Self::new(TapKind::NoteOff, key, channel, 0.0, 0)
    }

    /// Hands the event to `instrument` as the scheduler would have; `live` as
    /// `Instrument::note_on_at`'s (a sandboxed instrument's child replays its calls so).
    pub fn replay(&self, instrument: &mut dyn Instrument, live: bool) {
        let (key, channel, at) = (self.key, self.channel, self.offset_frames);
        match self.kind {
            TapKind::NoteOn => instrument.note_on_at(key, self.a as u8, channel, at, live),
            TapKind::NoteOff => instrument.note_off_at(key, self.a as u8, channel, at, live),
            TapKind::Expression(kind) => {
                instrument.note_expression_at(key, channel, self.note_id, kind, self.a, at, live)
            }
            TapKind::ControlChange => {
                instrument.control_change_at(key, self.a as u8, channel, at, live)
            }
            TapKind::PitchBend => instrument.pitch_bend_at(self.a as u16, channel, at, live),
        }
    }

    /// Hands the event to `instrument` with its flags: `LIVE` as the call's `live`, the rest
    /// (`BYPASS`, `GROUP`) through `send_flagged`, so a `RecordingSink` keeps them.
    pub fn send(&self, instrument: &mut dyn Instrument) {
        send_flagged(instrument, self.flags & !Self::LIVE, |sink| {
            self.replay(sink, self.is_live())
        });
    }

    /// Three raw MIDI bytes at `offset_frames` as an event: a note on or off, a controller or
    /// a pitch bend; `None` for any other message.
    pub fn from_midi(data: [u8; 3], offset_frames: u32) -> Option<Self> {
        let (status, d1, d2) = (data[0] & 0xF0, data[1] & 0x7F, data[2] & 0x7F);
        let (kind, key, a) = match status {
            0x90 if d2 > 0 => (TapKind::NoteOn, d1, f32::from(d2)),
            0x80 | 0x90 => (TapKind::NoteOff, d1, f32::from(d2)),
            0xB0 => (TapKind::ControlChange, d1, f32::from(d2)),
            0xE0 => (
                TapKind::PitchBend,
                0,
                f32::from(u16::from(d1) | u16::from(d2) << 7),
            ),
            _ => return None,
        };
        Some(Self::new(kind, key, data[0] & 0x0F, a, offset_frames))
    }
}

/// Appends `event` to `events` if the log's rule admits it (`note_input::admit` at
/// `NOTE_OUT_CAPACITY`) and the storage has room, so it never allocates; `false` when refused,
/// for the caller to count.
pub fn push_admitted(events: &mut Vec<TapEvent>, event: TapEvent) -> bool {
    let class = crate::note_input::class_of_tap(&event);
    let fits = events.len() < events.capacity();
    let admitted = fits && crate::note_input::admit(events.len(), NOTE_OUT_CAPACITY, class);
    if admitted {
        events.push(event);
    }
    admitted
}

/// Puts `log` in time order, events at one frame keeping the order they
/// were sent in (an off before the on that follows it). Insertion sort:
/// the log is nearly sorted already and this allocates nothing, which a
/// stable `sort_by_key` would.
pub fn sort_by_offset(log: &mut [TapEvent]) {
    for i in 1..log.len() {
        let mut j = i;
        while j > 0 && log[j - 1].offset_frames > log[j].offset_frames {
            log.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// A block's notes handed from one holder to the next on the audio thread
/// (`Effect::take_notes`). Admitted by the log's rule (`note_input::admit` at
/// `NOTE_OUT_CAPACITY`) and never past the storage it was built with, so a
/// push never allocates; what it refuses is counted in `dropped`, for the
/// reader to add to `DropoutCounters::midi_events_dropped`. `Default` holds
/// nothing and refuses everything.
#[derive(Default)]
pub struct NoteList {
    events: Vec<TapEvent>,
    dropped: u32,
}

impl NoteList {
    /// Storage for `NOTE_LOG_ROOM` events, allocated once.
    pub fn preallocated() -> Self {
        Self {
            events: Vec::with_capacity(NOTE_LOG_ROOM),
            dropped: 0,
        }
    }

    /// Appends `event`, or counts it dropped when the list is full.
    pub fn push(&mut self, event: TapEvent) {
        if !push_admitted(&mut self.events, event) {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    pub fn events(&self) -> &[TapEvent] {
        &self.events
    }

    /// Empties the events; the drop count stays until `take_dropped`.
    pub fn clear(&mut self) {
        self.events.clear();
    }

    /// Counts `n` events dropped before they reached this list (a sandboxed
    /// plugin's, refused on their way back from its child).
    pub fn add_dropped(&mut self, n: u64) {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        self.dropped = self.dropped.saturating_add(n);
    }

    /// Events refused since the last call.
    pub fn take_dropped(&mut self) -> u32 {
        std::mem::take(&mut self.dropped)
    }

    /// Moves `other`'s events, put in time order, and its drop count onto
    /// the end of this list, leaving `other` empty.
    pub fn append_from(&mut self, other: &mut NoteList) {
        sort_by_offset(&mut other.events);
        for event in other.events.drain(..) {
            self.push(event);
        }
        self.dropped = self.dropped.saturating_add(other.take_dropped());
    }
}

/// Sends what `send` sends to `instrument` flagged `TapEvent::BYPASS` when `bypass` (a note of
/// a clip whose "MIDI effects" box is off), so a track's MIDI effects stage plays it around the
/// chain. Only a `RecordingSink` records the flag; anything else is called unchanged.
pub fn send_bypassing(
    instrument: &mut dyn Instrument,
    bypass: bool,
    send: impl FnOnce(&mut dyn Instrument),
) {
    send_flagged(instrument, if bypass { TapEvent::BYPASS } else { 0 }, send);
}

/// Sends what `send` sends to `instrument` with `flags` (`TapEvent::BYPASS`, `GROUP`), recorded
/// by a `RecordingSink`; with none, `instrument` is called unchanged.
pub fn send_flagged(
    instrument: &mut dyn Instrument,
    flags: u8,
    send: impl FnOnce(&mut dyn Instrument),
) {
    if flags != 0 {
        instrument.set_event_flags(flags);
        send(instrument);
        instrument.set_event_flags(0);
    } else {
        send(instrument);
    }
}

/// Forwards every note call to the instrument (when there is one) and
/// appends it to the log. With no instrument (an empty slot, or its lock
/// missed this block) the song's notes still reach the log, so a receiver
/// never diverges from the song.
pub struct RecordingSink<'a> {
    inner: Option<&'a mut dyn Instrument>,
    log: &'a mut Vec<TapEvent>,
    /// Events the full log refused this block.
    pub dropped: u32,
    /// ORed into every event recorded (`Instrument::set_event_flags`).
    flags: u8,
    no_instrument: (),
}

impl<'a> RecordingSink<'a> {
    /// `log` must have been allocated with `NOTE_LOG_ROOM`, so a push
    /// the admission rule accepts never allocates.
    pub fn new(inner: Option<&'a mut dyn Instrument>, log: &'a mut Vec<TapEvent>) -> Self {
        RecordingSink {
            inner,
            log,
            dropped: 0,
            flags: 0,
            no_instrument: (),
        }
    }

    fn push(&mut self, event: TapEvent) {
        if !push_admitted(self.log, event.with_flag(self.flags)) {
            self.dropped += 1;
        }
    }

    /// `push`, flagged `LIVE` when the call was.
    fn push_from(&mut self, event: TapEvent, live: bool) {
        self.push(if live {
            event.with_flag(TapEvent::LIVE)
        } else {
            event
        });
    }
}

impl Instrument for RecordingSink<'_> {
    fn set_event_flags(&mut self, flags: u8) {
        self.flags = flags;
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.note_on(note, velocity);
        }
        self.push(TapEvent::new(TapKind::NoteOn, note, 0, velocity as f32, 0));
    }

    fn note_off(&mut self, note: u8) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.note_off(note);
        }
        self.push(TapEvent::new(TapKind::NoteOff, note, 0, 0.0, 0));
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.note_on_at(note, velocity, channel, offset_frames, live);
        }
        self.push_from(
            TapEvent::new(
                TapKind::NoteOn,
                note,
                channel,
                velocity as f32,
                offset_frames,
            ),
            live,
        );
    }

    fn note_off_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.note_off_at(note, velocity, channel, offset_frames, live);
        }
        self.push_from(
            TapEvent::new(
                TapKind::NoteOff,
                note,
                channel,
                velocity as f32,
                offset_frames,
            ),
            live,
        );
    }

    fn note_expression_at(
        &mut self,
        note: u8,
        channel: u8,
        note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        offset_frames: u32,
        live: bool,
    ) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.note_expression_at(note, channel, note_id, kind, value, offset_frames, live);
        }
        let mut event = TapEvent::new(
            TapKind::Expression(kind),
            note,
            channel,
            value,
            offset_frames,
        );
        event.note_id = note_id;
        self.push_from(event, live);
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.control_change(cc, value);
        }
        self.push(TapEvent::new(
            TapKind::ControlChange,
            cc,
            0,
            value as f32,
            0,
        ));
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.pitch_bend(value_14bit);
        }
        self.push(TapEvent::new(
            TapKind::PitchBend,
            0,
            0,
            value_14bit as f32,
            0,
        ));
    }

    fn control_change_at(
        &mut self,
        cc: u8,
        value: u8,
        channel: u8,
        offset_frames: u32,
        live: bool,
    ) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.control_change_at(cc, value, channel, offset_frames, live);
        }
        self.push_from(
            TapEvent::new(
                TapKind::ControlChange,
                cc,
                channel,
                value as f32,
                offset_frames,
            ),
            live,
        );
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, channel: u8, offset_frames: u32, live: bool) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.pitch_bend_at(value_14bit, channel, offset_frames, live);
        }
        self.push_from(
            TapEvent::new(
                TapKind::PitchBend,
                0,
                channel,
                value_14bit as f32,
                offset_frames,
            ),
            live,
        );
    }

    /// Not a renderer: the engine renders the real instrument itself.
    fn render(&mut self, _: &mut [f32], _: usize, _: u32, _: f32, _: f32, _: &TransportInfo) {}

    fn reset(&mut self) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.reset();
        }
    }

    /// The instrument's own type when there is one (the scheduler's
    /// Sampler downcast must find it); otherwise a unit, which matches no
    /// downcast (the sink itself borrows, so it cannot be `Any`).
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        if self.inner.is_some() {
            return self.inner.as_deref_mut().unwrap().as_any_mut();
        }
        &mut self.no_instrument
    }
}
