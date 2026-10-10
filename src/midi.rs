use crate::lock::LockIgnorePoison;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::audio::TrackHandle;

/// Owns the live MIDI input connection and routes events to the active
/// tracks: the focus track, or every instrument in a focused Group.
pub struct MidiManager {
    active_tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>>,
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
            active_tracks: Arc::new(Mutex::new(Vec::new())),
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
        let mut guard = self.active_tracks.lock_ignore_poison();
        let same = guard.len() == tracks.len()
            && guard.iter().zip(&tracks).all(|(a, b)| Arc::ptr_eq(a, b));
        if !same {
            *guard = tracks;
        }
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
        self.connected_port_name = None;
        if let Some(candidate) = pop_to_available(&mut self.connect_stack, current_ports) {
            let _ = self.connect(&candidate);
        }
    }

    /// The latest note event as text ("C5 ↓"), using the active
    /// instrument's note names if it has them.
    pub fn last_event_text(&self) -> Option<String> {
        self.last_event.lock_ignore_poison().map(|(note, is_on)| {
            let overrides = self
                .active_tracks
                .lock_ignore_poison()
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

        let active_tracks = self.active_tracks.clone();
        let last_event = self.last_event.clone();
        let ctx = self.ctx.clone();
        let connection = input
            .connect(
                &port,
                "slimphonic-input",
                move |_stamp, message, _| {
                    handle_midi_message(message, &active_tracks, &last_event, &ctx)
                },
                (),
            )
            .map_err(|e| e.to_string())?;

        self.connection = Some(connection);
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

/// Parses a raw message and forwards note on/off, pitch bend and CC to
/// every active track. Note-on with velocity 0 is a note-off.
fn handle_midi_message(
    message: &[u8],
    active_tracks: &Mutex<Vec<Arc<TrackHandle>>>,
    last_event: &Mutex<Option<(u8, bool)>>,
    ctx: &egui::Context,
) {
    if message.len() < 3 {
        return;
    }
    let status = message[0] & 0xF0;
    let note = message[1];
    let velocity = message[2];

    if status == 0x90 || status == 0x80 {
        let is_on = status == 0x90 && velocity > 0;
        *last_event.lock_ignore_poison() = Some((note, is_on));
        ctx.request_repaint();
    }

    for track in active_tracks.lock_ignore_poison().iter() {
        match status {
            0x90 if velocity > 0 => track.note_on(note, velocity),
            0x80 | 0x90 => track.note_off(note),
            // Pitch bend: LSB then MSB into the 14-bit range.
            0xE0 => track.pitch_bend(((velocity as u16) << 7) | note as u16),
            // Hardware CC, forwarded raw.
            0xB0 => track.control_change(note, velocity),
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
        let active_tracks = Mutex::new(vec![track]);
        let last_event = Mutex::new(None);
        let ctx = egui::Context::default();

        // Status 0xE0 (channel 0), LSB 0x00, MSB 0x40 -> (0x40 << 7) | 0x00 = 8192, dead center.
        handle_midi_message(&[0xE0, 0x00, 0x40], &active_tracks, &last_event, &ctx);
        // A different channel (0xE3) should still be recognized — this
        // host doesn't filter by MIDI channel for any message kind.
        handle_midi_message(&[0xE3, 0x7F, 0x7F], &active_tracks, &last_event, &ctx);

        // Live events are queued for the audio thread, not applied
        // synchronously — a render drains them.
        let track = active_tracks.lock_ignore_poison()[0].clone();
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
        let active_tracks = Mutex::new(vec![a.clone(), b.clone()]);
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
