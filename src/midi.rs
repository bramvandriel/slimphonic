use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::audio::TrackHandle;

/// Owns the live MIDI input connection (if any) and routes incoming note
/// on/off events to whichever track the GUI has marked as "active" — today
/// that's simply the currently selected channel, kept in sync from the GUI
/// thread each frame via `set_active_track`.
pub struct MidiManager {
    active_track: Arc<Mutex<Option<Arc<TrackHandle>>>>,
    connection: Option<midir::MidiInputConnection<()>>,
    connected_port_name: Option<String>,
    /// (note, is_note_on) for the most recent message, so the top bar can
    /// show live MIDI activity in its simplest form (e.g. "C5 ↓" / "C5 ↑").
    last_event: Arc<Mutex<Option<(u8, bool)>>>,
    /// Cloned once at startup so the MIDI callback thread — which has no
    /// other way to reach the GUI — can ask for a repaint the instant a
    /// note arrives, rather than waiting for whatever next redraws the app.
    ctx: egui::Context,
}

impl MidiManager {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            active_track: Arc::new(Mutex::new(None)),
            connection: None,
            connected_port_name: None,
            last_event: Arc::new(Mutex::new(None)),
            ctx,
        }
    }

    pub fn set_active_track(&self, track: Option<Arc<TrackHandle>>) {
        *self.active_track.lock().unwrap() = track;
    }

    pub fn connected_port_name(&self) -> Option<&str> {
        self.connected_port_name.as_deref()
    }

    /// Connects to the best-guess real keyboard if nothing's connected yet:
    /// the first port whose name doesn't look like a virtual loopback
    /// ("Midi Through" and friends), never that loopback itself. No-op if
    /// already connected or nothing's available.
    pub fn auto_connect(&mut self) {
        if self.connected_port_name.is_some() {
            return;
        }
        let ports = self.available_ports();
        let best = ports
            .iter()
            .find(|p| !p.to_lowercase().contains("through"))
            .or_else(|| ports.first())
            .cloned();
        if let Some(name) = best {
            let _ = self.connect(&name);
        }
    }

    /// The most recent note on/off, formatted in its simplest form, e.g.
    /// "C5 ↓" for a note-on or "C5 ↑" for a note-off. Persists (rather than
    /// expiring) until the next event, so it always reads as "last thing
    /// that happened" instead of flickering blank between notes.
    pub fn last_event_text(&self) -> Option<String> {
        self.last_event
            .lock()
            .unwrap()
            .map(|(note, is_on)| format!("{} {}", crate::piano_roll::note_name(note), if is_on { "↓" } else { "↑" }))
    }

    /// Names of all currently available MIDI input ports. Cheap to call
    /// (only opens a throwaway handle to enumerate), but not free — call it
    /// when the port list is actually being shown, not every frame.
    pub fn available_ports(&self) -> Vec<String> {
        match midir::MidiInput::new("minimal_daw-list") {
            Ok(input) => input.ports().iter().filter_map(|p| input.port_name(p).ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn connect(&mut self, port_name: &str) -> Result<(), String> {
        let input = midir::MidiInput::new("minimal_daw").map_err(|e| e.to_string())?;
        let ports = input.ports();
        let port = ports
            .iter()
            .find(|p| input.port_name(p).map(|n| n == port_name).unwrap_or(false))
            .ok_or_else(|| format!("MIDI port '{port_name}' not found"))?
            .clone();

        let active_track = self.active_track.clone();
        let last_event = self.last_event.clone();
        let ctx = self.ctx.clone();
        let connection = input
            .connect(
                &port,
                "minimal_daw-input",
                move |_stamp, message, _| handle_midi_message(message, &active_track, &last_event, &ctx),
                (),
            )
            .map_err(|e| e.to_string())?;

        self.connection = Some(connection);
        self.connected_port_name = Some(port_name.to_string());
        Ok(())
    }
}

/// Parses a raw MIDI message, forwards note on/off to the active track, and
/// records it as the latest activity for the top bar to display. A note-on
/// with velocity 0 is conventionally a note-off (running-status keyboards
/// commonly send it that way instead of a real 0x80).
fn handle_midi_message(
    message: &[u8],
    active_track: &Mutex<Option<Arc<TrackHandle>>>,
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
        *last_event.lock().unwrap() = Some((note, is_on));
        ctx.request_repaint();
    }

    let Ok(guard) = active_track.lock() else { return };
    let Some(track) = guard.as_ref() else { return };
    match status {
        0x90 if velocity > 0 => track.note_on(note, velocity),
        0x80 | 0x90 => track.note_off(note),
        _ => {}
    }
}
