use crate::lock::LockIgnorePoison;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::audio::TrackHandle;

/// Where live input goes, and which notes it has started there. They share
/// one lock so a note-on, a note-off and a retarget can't interleave and
/// leave a note sounding on a track that no longer hears its release.
struct LiveTargets {
    tracks: Vec<Arc<TrackHandle>>,
    held: [bool; 128],
}

impl Default for LiveTargets {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            held: [false; 128],
        }
    }
}

impl LiveTargets {
    /// Sends a note-off for every held note to the current tracks.
    fn release_held(&mut self) {
        for (note, held) in self.held.iter_mut().enumerate() {
            if std::mem::take(held) {
                for track in &self.tracks {
                    track.note_off(note as u8);
                }
            }
        }
    }
}

/// Owns the live MIDI input connection and routes events to the active
/// tracks: the focus track's MIDI destination (itself, or every
/// instrument in a focused Group).
pub struct MidiManager {
    targets: Arc<Mutex<LiveTargets>>,
    connection: Option<midir::MidiInputConnection<()>>,
    connected_port_name: Option<String>,
    /// The latest note event, for the top bar's activity readout.
    last_event: Arc<Mutex<Option<(u8, bool)>>>,
    /// Lets the MIDI callback thread request a repaint.
    ctx: egui::Context,
    /// Port names seen on the last hotplug poll (`None` before the first).
    last_seen_ports: Option<Vec<String>>,
    /// Connection history, oldest first; losing the current device falls
    /// back to the most recent still-present entry.
    connect_stack: Vec<String>,
    /// Throttles `available_ports()` calls for hotplug polling.
    last_poll_time: f64,
}

impl MidiManager {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            targets: Arc::new(Mutex::new(LiveTargets::default())),
            connection: None,
            connected_port_name: None,
            last_event: Arc::new(Mutex::new(None)),
            ctx,
            last_seen_ports: None,
            connect_stack: Vec::new(),
            last_poll_time: 0.0,
        }
    }

    /// Replaces the tracks live input goes to; a no-op when they are the
    /// same, so the per-frame call costs the MIDI thread no lock churn.
    pub fn set_active_tracks(&self, tracks: Vec<Arc<TrackHandle>>) {
        set_targets(&self.targets, tracks);
    }

    /// Test hook: `message` as if a connected device sent it.
    #[cfg(test)]
    pub(crate) fn receive_for_test(&self, message: &[u8]) {
        handle_midi_message(message, &self.targets, &self.last_event, &self.ctx);
    }

    /// Ends every note a device still holds, e.g. one unplugged mid-chord,
    /// or at the top bar's Stop.
    pub(crate) fn release_held_notes(&self) {
        self.targets.lock_ignore_poison().release_held();
    }

    pub fn connected_port_name(&self) -> Option<&str> {
        self.connected_port_name.as_deref()
    }

    /// Connects if nothing is connected yet: `preferred` (last session's
    /// device) if present, else the first port that isn't a virtual
    /// loopback.
    pub fn auto_connect(&mut self, preferred: Option<&str>) {
        if self.connected_port_name.is_some() {
            return;
        }
        let ports = self.available_ports();
        let best = preferred
            .filter(|p| ports.iter().any(|port| port == p))
            .map(str::to_string)
            .or_else(|| {
                ports
                    .iter()
                    .find(|p| !p.to_lowercase().contains("through"))
                    .cloned()
            })
            .or_else(|| ports.first().cloned());
        if let Some(name) = best {
            let _ = self.select_port(&name);
        }
    }

    /// Connects to `port_name`, records it in the history and persists it
    /// as the last-selected device.
    pub fn select_port(&mut self, port_name: &str) -> Result<(), String> {
        self.connect(port_name)?;
        if self.connect_stack.last().map(String::as_str) != Some(port_name) {
            self.connect_stack.push(port_name.to_string());
        }
        let _ = crate::settings::save_last_midi_port(port_name);
        Ok(())
    }

    /// Once a frame, throttled: a newly appeared port is auto-selected;
    /// losing the current one falls back per `connect_stack`.
    pub fn poll_hotplug(&mut self, now: f64) {
        const POLL_INTERVAL_SECS: f64 = 1.0;
        if now - self.last_poll_time < POLL_INTERVAL_SECS {
            return;
        }
        // Schedule the next poll explicitly; egui doesn't redraw on its own
        // while idle.
        self.ctx
            .request_repaint_after(std::time::Duration::from_secs_f64(POLL_INTERVAL_SECS));
        self.last_poll_time = now;
        let current = self.available_ports();

        if let Some(previous) = &self.last_seen_ports {
            if let Some(newest) = current.iter().find(|p| !previous.contains(p)) {
                let _ = self.select_port(newest);
            }
            let current_vanished = self
                .connected_port_name
                .as_deref()
                .is_some_and(|c| !current.contains(&c.to_string()));
            if current_vanished {
                self.fall_back_from_disconnect(&current);
            }
        }

        self.last_seen_ports = Some(current);
    }

    /// The current port vanished: pop the history to the most recent
    /// still-present entry.
    fn fall_back_from_disconnect(&mut self, current_ports: &[String]) {
        self.connection = None;
        self.release_held_notes();
        self.connected_port_name = None;
        if let Some(candidate) = pop_to_available(&mut self.connect_stack, current_ports) {
            let _ = self.connect(&candidate);
        }
    }

    /// The latest note event as text ("C5 ↓"), using the note names of
    /// the first instrument live input reaches (the focus track's MIDI
    /// destination, `SlimphonicApp::live_input_targets`), if it has them.
    pub fn last_event_text(&self) -> Option<String> {
        self.last_event.lock_ignore_poison().map(|(note, is_on)| {
            let overrides = self
                .targets
                .lock_ignore_poison()
                .tracks
                .first()
                .map(|t| t.note_names_cached())
                .unwrap_or_default();
            let label = crate::midi_clip::note_name_override(note, &overrides)
                .map(str::to_string)
                .unwrap_or_else(|| crate::midi_clip::note_name(note));
            format!("{label} {}", if is_on { "↓" } else { "↑" })
        })
    }

    /// Every available input port name (see `input_port_names`).
    pub fn available_ports(&self) -> Vec<String> {
        input_port_names()
    }

    pub fn connect(&mut self, port_name: &str) -> Result<(), String> {
        let input =
            midir::MidiInput::new(&own_client_name("keys in")).map_err(|e| e.to_string())?;
        let ports = input.ports();
        let port = ports
            .iter()
            .find(|p| input.port_name(p).map(|n| n == port_name).unwrap_or(false))
            .ok_or_else(|| format!("MIDI port '{port_name}' not found"))?
            .clone();

        let targets = self.targets.clone();
        let last_event = self.last_event.clone();
        let ctx = self.ctx.clone();
        let connection = input
            .connect(
                &port,
                "slimphonic-input",
                move |_stamp, message, _| handle_midi_message(message, &targets, &last_event, &ctx),
                (),
            )
            .map_err(|e| e.to_string())?;

        // The replaced connection is closed by now; whatever it still held
        // would never get its note-off.
        drop(self.connection.replace(connection));
        self.release_held_notes();
        self.connected_port_name = Some(port_name.to_string());
        Ok(())
    }
}

/// The ALSA client name for one of this process's own MIDI connections.
/// The process id makes it unique, so the port lists can leave this
/// instance's own ports out (its clock-out port would otherwise show up
/// as a new input and be auto-selected for notes) while a second
/// Slimphonic's ports stay listed.
pub(crate) fn own_client_name(role: &str) -> String {
    format!("{}{role}", own_client_prefix())
}

fn own_client_prefix() -> String {
    format!("Slimphonic {} ", std::process::id())
}

/// Every input port name except this process's own. Not free: call when
/// a list is shown or on a throttled poll, not every frame.
pub(crate) fn input_port_names() -> Vec<String> {
    match midir::MidiInput::new(&own_client_name("list")) {
        Ok(input) => without_own_ports(
            &own_client_prefix(),
            input.ports().iter().filter_map(|p| input.port_name(p).ok()),
        ),
        Err(_) => Vec::new(),
    }
}

/// Every output port name except this process's own.
pub(crate) fn output_port_names() -> Vec<String> {
    match midir::MidiOutput::new(&own_client_name("list")) {
        Ok(output) => without_own_ports(
            &own_client_prefix(),
            output
                .ports()
                .iter()
                .filter_map(|p| output.port_name(p).ok()),
        ),
        Err(_) => Vec::new(),
    }
}

/// ALSA port names read "client:port client_id:port_id"; drops those
/// whose client is one of `own_prefix`'s.
fn without_own_ports(own_prefix: &str, names: impl Iterator<Item = String>) -> Vec<String> {
    names.filter(|n| !n.starts_with(own_prefix)).collect()
}

/// Pops `stack` to the first entry still in `current_ports`. A free
/// function so it's testable without a MIDI backend.
fn pop_to_available(stack: &mut Vec<String>, current_ports: &[String]) -> Option<String> {
    while let Some(candidate) = stack.pop() {
        if current_ports.contains(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Swaps in new live-input tracks. When they differ, the tracks about to
/// stop being the target own whatever notes are still held, so they get
/// their note-offs first; the same tracks again is a no-op.
fn set_targets(targets: &Mutex<LiveTargets>, tracks: Vec<Arc<TrackHandle>>) {
    let mut guard = targets.lock_ignore_poison();
    let same = guard.tracks.len() == tracks.len()
        && guard
            .tracks
            .iter()
            .zip(&tracks)
            .all(|(a, b)| Arc::ptr_eq(a, b));
    if !same {
        guard.release_held();
        guard.tracks = tracks;
    }
}

/// A channel-voice message split into its status class, channel and two
/// data bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParsedMidi {
    /// The status byte without its channel nibble (0x80, 0x90, 0xB0, 0xE0, ...).
    status: u8,
    /// Wire channel, 0..=15.
    channel: u8,
    data1: u8,
    data2: u8,
}

/// `None` for a message shorter than the three bytes every handled kind has.
fn parse_message(message: &[u8]) -> Option<ParsedMidi> {
    if message.len() < 3 {
        return None;
    }
    Some(ParsedMidi {
        status: message[0] & 0xF0,
        channel: message[0] & 0x0F,
        data1: message[1],
        data2: message[2],
    })
}

/// Where `msg` goes, each destination with the source tag its events carry.
/// Today every current target hears everything and nothing is recordable
/// (`LiveSource::NONE`); this is the one place a per-device or per-channel
/// destination is decided.
fn route<'a>(
    targets: &'a LiveTargets,
    _msg: &ParsedMidi,
) -> impl Iterator<Item = (Arc<TrackHandle>, crate::live_events::LiveSource)> + 'a {
    targets
        .tracks
        .iter()
        .map(|track| (track.clone(), crate::live_events::LiveSource::NONE))
}

/// Parses a raw message and forwards note on/off, pitch bend and CC to
/// every active track. Note-on with velocity 0 is a note-off.
fn handle_midi_message(
    message: &[u8],
    targets: &Mutex<LiveTargets>,
    last_event: &Mutex<Option<(u8, bool)>>,
    ctx: &egui::Context,
) {
    let Some(msg) = parse_message(message) else {
        return;
    };
    let ParsedMidi {
        status,
        data1: note,
        data2: velocity,
        ..
    } = msg;

    if status == 0x90 || status == 0x80 {
        let is_on = status == 0x90 && velocity > 0;
        *last_event.lock_ignore_poison() = Some((note, is_on));
        ctx.request_repaint();
    }

    let mut targets = targets.lock_ignore_poison();
    if status == 0x90 || status == 0x80 {
        if let Some(held) = targets.held.get_mut(note as usize) {
            *held = status == 0x90 && velocity > 0;
        }
    }
    for (track, source) in route(&targets, &msg) {
        match status {
            0x90 if velocity > 0 => track.note_on_from(source, note, velocity),
            0x80 | 0x90 => track.note_off_from(source, note),
            // Pitch bend: LSB then MSB into the 14-bit range.
            0xE0 => track.pitch_bend_from(source, ((velocity as u16) << 7) | note as u16),
            // Hardware CC, forwarded raw.
            0xB0 => track.control_change_from(source, note, velocity),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn targets_of(tracks: Vec<Arc<TrackHandle>>) -> LiveTargets {
        LiveTargets {
            tracks,
            ..LiveTargets::default()
        }
    }

    /// Records every note-off.
    struct NoteOffRecordingInstrument {
        offs: Arc<Mutex<Vec<u8>>>,
    }
    impl crate::instrument::Instrument for NoteOffRecordingInstrument {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, note: u8) {
            self.offs.lock_ignore_poison().push(note);
        }
        fn render(
            &mut self,
            _output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn recording_track() -> (Arc<TrackHandle>, Arc<Mutex<Vec<u8>>>) {
        let offs = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(NoteOffRecordingInstrument {
            offs: offs.clone(),
        })));
        (track, offs)
    }

    fn offs_after_render(track: &TrackHandle, offs: &Mutex<Vec<u8>>) -> Vec<u8> {
        track.render_for_test(&mut [0.0; 64], 2, 48_000, 1.0, 1.0);
        offs.lock_ignore_poison().clone()
    }

    fn send(targets: &Mutex<LiveTargets>, message: &[u8]) {
        let last_event = Mutex::new(None);
        handle_midi_message(message, targets, &last_event, &egui::Context::default());
    }

    #[test]
    fn route_yields_every_target_with_no_source() {
        let (a, _) = recording_track();
        let (b, _) = recording_track();
        let targets = targets_of(vec![a.clone(), b.clone()]);
        let msg = parse_message(&[0x93, 60, 100]).unwrap();
        assert_eq!(
            msg,
            ParsedMidi {
                status: 0x90,
                channel: 3,
                data1: 60,
                data2: 100
            }
        );
        let routed: Vec<_> = route(&targets, &msg).collect();
        assert_eq!(routed.len(), 2);
        assert!(Arc::ptr_eq(&routed[0].0, &a) && Arc::ptr_eq(&routed[1].0, &b));
        assert!(routed
            .iter()
            .all(|(_, source)| *source == crate::live_events::LiveSource::NONE));
        assert_eq!(parse_message(&[0x90, 60]), None, "too short");
    }

    /// A key held across a retarget is released on the track that started
    /// it, and its later note-off goes to the new target only.
    #[test]
    fn a_held_note_is_released_on_the_old_track_when_the_target_changes() {
        let ((a, offs_a), (b, offs_b)) = (recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        set_targets(&targets, vec![b.clone()]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
        assert!(offs_after_render(&b, &offs_b).is_empty());

        send(&targets, &[0x80, 60, 0]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
        assert_eq!(offs_after_render(&b, &offs_b), vec![60]);
    }

    /// Every instrument of a focused Group is released on a switch.
    #[test]
    fn a_group_target_releases_on_every_track() {
        let ((a, offs_a), (b, offs_b), (c, _)) =
            (recording_track(), recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone(), b.clone()]));
        send(&targets, &[0x90, 64, 90]);
        set_targets(&targets, vec![c]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![64]);
        assert_eq!(offs_after_render(&b, &offs_b), vec![64]);
    }

    /// A note-on with velocity 0 is a note-off, so nothing is left to
    /// release.
    #[test]
    fn velocity_zero_note_on_clears_the_held_mark() {
        let ((a, offs_a), (b, _)) = (recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        send(&targets, &[0x90, 60, 0]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
        set_targets(&targets, vec![b]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
    }

    /// The per-frame call with unchanged tracks releases nothing.
    #[test]
    fn the_same_targets_release_nothing() {
        let (a, offs_a) = recording_track();
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        set_targets(&targets, vec![a.clone()]);
        assert!(offs_after_render(&a, &offs_a).is_empty());
    }

    /// A lost connection ends the notes it held.
    #[test]
    fn releasing_held_notes_ends_them_once() {
        let (a, offs_a) = recording_track();
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        targets.lock_ignore_poison().release_held();
        targets.lock_ignore_poison().release_held();
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
    }

    /// Records every pitch-bend value.
    struct PitchBendRecordingInstrument {
        bends: Arc<Mutex<Vec<u16>>>,
    }
    impl crate::instrument::Instrument for PitchBendRecordingInstrument {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, value_14bit: u16) {
            self.bends.lock_ignore_poison().push(value_14bit);
        }
        fn render(
            &mut self,
            _output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// A hardware pitch wheel reaches the active track's instrument,
    /// LSB/MSB combined.
    #[test]
    fn pitch_bend_message_forwards_to_the_active_track() {
        let bends = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(PitchBendRecordingInstrument {
            bends: bends.clone(),
        })));
        let active_tracks = Mutex::new(targets_of(vec![track]));
        let last_event = Mutex::new(None);
        let ctx = egui::Context::default();

        // Status 0xE0 (channel 0), LSB 0x00, MSB 0x40 -> (0x40 << 7) | 0x00 = 8192, dead center.
        handle_midi_message(&[0xE0, 0x00, 0x40], &active_tracks, &last_event, &ctx);
        // A different channel (0xE3) should still be recognized — this
        // host doesn't filter by MIDI channel for any message kind.
        handle_midi_message(&[0xE3, 0x7F, 0x7F], &active_tracks, &last_event, &ctx);

        // Live events are queued for the audio thread, not applied
        // synchronously — a render drains them.
        let track = active_tracks.lock_ignore_poison().tracks[0].clone();
        track.render_for_test(&mut [0.0; 64], 2, 48_000, 1.0, 1.0);
        assert_eq!(*bends.lock_ignore_poison(), vec![8192, 16383]);
    }

    /// A message reaches every active track (a focused Group's
    /// instruments), each on its own instrument.
    #[test]
    fn a_message_reaches_every_active_track() {
        let make = || {
            let bends = Arc::new(Mutex::new(Vec::new()));
            let track = TrackHandle::new(1);
            track.set_instrument(Some(Box::new(PitchBendRecordingInstrument {
                bends: bends.clone(),
            })));
            (track, bends)
        };
        let ((a, bends_a), (b, bends_b)) = (make(), make());
        let active_tracks = Mutex::new(targets_of(vec![a.clone(), b.clone()]));
        let last_event = Mutex::new(None);
        handle_midi_message(
            &[0xE0, 0x00, 0x40],
            &active_tracks,
            &last_event,
            &egui::Context::default(),
        );
        for (track, bends) in [(a, bends_a), (b, bends_b)] {
            track.render_for_test(&mut [0.0; 64], 2, 48_000, 1.0, 1.0);
            assert_eq!(*bends.lock_ignore_poison(), vec![8192]);
        }
    }

    /// Our own clock-out port must never be listed (hotplug would pick it
    /// as the note input); another instance's must, for instance-to-
    /// instance sync.
    #[test]
    fn port_lists_leave_out_only_this_process_own_ports() {
        let own = own_client_prefix();
        let other = format!(
            "Slimphonic {}0 clock out:clock out 131:0",
            std::process::id()
        );
        let through = "Midi Through:Midi Through Port-0 14:0".to_string();
        let names = vec![
            format!("{own}clock out:clock out 130:0"),
            other.clone(),
            through.clone(),
        ];
        assert_eq!(
            without_own_ports(&own, names.into_iter()),
            vec![other, through]
        );
        assert!(own_client_name("clock out").starts_with(&own));
    }

    #[test]
    fn falls_back_to_the_immediately_previous_entry() {
        let mut stack = s(&["Keyboard A", "Keyboard B"]);
        // B (the connected device) vanished; A is still present.
        let current = s(&["Keyboard A"]);
        assert_eq!(
            pop_to_available(&mut stack, &current),
            Some("Keyboard A".to_string())
        );
        assert!(stack.is_empty());
    }

    #[test]
    fn skips_past_stale_entries_that_are_also_gone() {
        // B and C vanished at once: fall back to A.
        let mut stack = s(&["A", "B", "C"]);
        let current = s(&["A"]);
        assert_eq!(
            pop_to_available(&mut stack, &current),
            Some("A".to_string())
        );
        assert!(stack.is_empty());
    }

    #[test]
    fn empty_when_nothing_in_history_is_still_available() {
        let mut stack = s(&["A", "B"]);
        let current: Vec<String> = Vec::new();
        assert_eq!(pop_to_available(&mut stack, &current), None);
        assert!(stack.is_empty());
    }

    #[test]
    fn duplicate_non_consecutive_history_entries_dont_confuse_it() {
        // A, B, A selected in turn; B vanishes: the top A wins.
        let mut stack = s(&["A", "B", "A"]);
        let current = s(&["A"]);
        assert_eq!(
            pop_to_available(&mut stack, &current),
            Some("A".to_string())
        );
        // Only the top entry was popped.
        assert_eq!(stack, s(&["A", "B"]));
    }
}
