use crate::lock::LockIgnorePoison;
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
    /// Every port name seen on the last `poll_hotplug` pass — compared
    /// against the current list each poll to notice what changed since.
    /// `None` until the very first poll, so that one never reads every
    /// already-present port as "just connected".
    last_seen_ports: Option<Vec<String>>,
    /// This session's connection history, oldest first — a literal stack:
    /// `select_port` pushes the newly selected device (no consecutive
    /// duplicates); losing the currently-connected device pops back down
    /// to whichever entry is both still on the stack *and* still actually
    /// present, skipping over anything else that's also since vanished.
    /// See `poll_hotplug`.
    connect_stack: Vec<String>,
    /// `ctx.input(|i| i.time)` as of the last hotplug poll — throttles how
    /// often `available_ports()` (not free — see its own doc) gets called
    /// for this, independent of the UI's own on-demand calls to it.
    last_poll_time: f64,
}

impl MidiManager {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            active_track: Arc::new(Mutex::new(None)),
            connection: None,
            connected_port_name: None,
            last_event: Arc::new(Mutex::new(None)),
            ctx,
            last_seen_ports: None,
            connect_stack: Vec::new(),
            last_poll_time: 0.0,
        }
    }

    pub fn set_active_track(&self, track: Option<Arc<TrackHandle>>) {
        *self.active_track.lock_ignore_poison() = track;
    }

    pub fn connected_port_name(&self) -> Option<&str> {
        self.connected_port_name.as_deref()
    }

    /// Connects to a device if nothing's connected yet — preferring
    /// `preferred` (the last device the user actually had selected, per
    /// `settings::load_last_midi_port`, read once at startup) if it's
    /// among the ports available right now, on the assumption that
    /// whatever they were playing with last session is still what they
    /// want; otherwise falls back to the first port whose name doesn't
    /// look like a virtual loopback ("Midi Through" and friends), never
    /// that loopback itself. No-op if already connected or nothing's
    /// available.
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

    /// Connects to `port_name` and records it in the connection-history
    /// stack (skipping a push if it's already the top entry, so
    /// re-selecting the same device twice in a row doesn't pile up
    /// duplicates) — the entry point every real "the user picked this
    /// device" path should go through, whether that's the top bar's own
    /// dropdown or hotplug auto-selection (`poll_hotplug`). Falling back
    /// to a *previous* selection after a disconnect deliberately calls
    /// the plain `connect` below instead — restoring history isn't the
    /// same event as creating new history.
    ///
    /// Also persists `port_name` as the last-selected device
    /// (`settings::save_last_midi_port`) so it's preferred again by
    /// `auto_connect` next launch, if it's still around by then. A save
    /// failure isn't surfaced here — same reasoning as the sample-
    /// library settings' own save path, no user work is at risk.
    pub fn select_port(&mut self, port_name: &str) -> Result<(), String> {
        self.connect(port_name)?;
        if self.connect_stack.last().map(String::as_str) != Some(port_name) {
            self.connect_stack.push(port_name.to_string());
        }
        let _ = crate::settings::save_last_midi_port(port_name);
        Ok(())
    }

    /// Call once a frame (cheap no-op most of the time — throttled
    /// internally) to notice MIDI devices connecting/disconnecting during
    /// the session: a newly-appeared port is auto-selected (the last one,
    /// if several showed up between polls) on the assumption that if the
    /// user just plugged something in, that's what they want to play
    /// with; losing the currently-connected port falls back to whichever
    /// device was selected before it, per `connect_stack`.
    pub fn poll_hotplug(&mut self, now: f64) {
        const POLL_INTERVAL_SECS: f64 = 1.0;
        if now - self.last_poll_time < POLL_INTERVAL_SECS {
            return;
        }
        // Otherwise this would only ever notice a hotplug on whatever
        // frame happens to run next — which, with no other activity
        // (mouse/keyboard idle), might not be for a long while, since
        // egui doesn't redraw continuously on its own. Scheduling the
        // next wake-up explicitly keeps the poll interval actually
        // meaningful without asking for a *continuous* repaint (which
        // would needlessly redraw the whole UI every frame forever just
        // for this).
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

    /// The currently-connected port just vanished — pop the connection-
    /// history stack down to whichever entry is both still on it *and*
    /// still actually present in `current_ports` (skipping over any
    /// other stale entries along the way), and connect to that. Ends up
    /// fully disconnected only if nothing usable is left in the history.
    fn fall_back_from_disconnect(&mut self, current_ports: &[String]) {
        self.connection = None;
        self.connected_port_name = None;
        if let Some(candidate) = pop_to_available(&mut self.connect_stack, current_ports) {
            let _ = self.connect(&candidate);
        }
    }

    /// The most recent note on/off, formatted in its simplest form, e.g.
    /// "C5 ↓" for a note-on or "C5 ↑" for a note-off — or, if the
    /// currently active track's own instrument implements `clap.note-
    /// name` and names this specific key, that name instead ("Kick ↓"),
    /// same override `piano_roll::draw_panel`'s own key labels use.
    /// Persists (rather than expiring) until the next event, so it
    /// always reads as "last thing that happened" instead of flickering
    /// blank between notes.
    pub fn last_event_text(&self) -> Option<String> {
        self.last_event.lock_ignore_poison().map(|(note, is_on)| {
            let overrides = self
                .active_track
                .lock_ignore_poison()
                .as_ref()
                .and_then(|t| t.with_clap_instrument_mut(|inst| inst.note_names()))
                .unwrap_or_default();
            let label = crate::piano_roll::note_name_override(note, &overrides)
                .map(str::to_string)
                .unwrap_or_else(|| crate::piano_roll::note_name(note));
            format!("{label} {}", if is_on { "↓" } else { "↑" })
        })
    }

    /// Names of all currently available MIDI input ports. Cheap to call
    /// (only opens a throwaway handle to enumerate), but not free — call it
    /// when the port list is actually being shown, not every frame.
    pub fn available_ports(&self) -> Vec<String> {
        match midir::MidiInput::new("slimphony-list") {
            Ok(input) => input
                .ports()
                .iter()
                .filter_map(|p| input.port_name(p).ok())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn connect(&mut self, port_name: &str) -> Result<(), String> {
        let input = midir::MidiInput::new("slimphony").map_err(|e| e.to_string())?;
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
                "slimphony-input",
                move |_stamp, message, _| {
                    handle_midi_message(message, &active_track, &last_event, &ctx)
                },
                (),
            )
            .map_err(|e| e.to_string())?;

        self.connection = Some(connection);
        self.connected_port_name = Some(port_name.to_string());
        Ok(())
    }
}

/// Pops `stack` down to (and returns) the first entry that's still
/// present in `current_ports`, discarding every stale entry above it
/// along the way. `None` (with the stack left empty) if nothing on it is
/// still available. A free function, not a method, purely so the
/// fallback logic itself is unit-testable without a real MIDI backend.
fn pop_to_available(stack: &mut Vec<String>, current_ports: &[String]) -> Option<String> {
    while let Some(candidate) = stack.pop() {
        if current_ports.contains(&candidate) {
            return Some(candidate);
        }
    }
    None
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
        *last_event.lock_ignore_poison() = Some((note, is_on));
        ctx.request_repaint();
    }

    let guard = active_track.lock_ignore_poison();
    let Some(track) = guard.as_ref() else { return };
    match status {
        0x90 if velocity > 0 => track.note_on(note, velocity),
        0x80 | 0x90 => track.note_off(note),
        // Pitch Bend: 2 data bytes, LSB then MSB, combined into the
        // same 14-bit range (`0..16383`, `8192` = center) `Instrument::
        // pitch_bend`/the clip-bound automation Pitch Bend lane already
        // use — `note`/`velocity` above are just this message's own
        // first two data bytes under their note-on/off names.
        0xE0 => track.pitch_bend(((velocity as u16) << 7) | note as u16),
        // A hardware controller's CC (mod wheel, expression, ...) —
        // forwarded raw, same as a clip-bound automation lane's own CC.
        0xB0 => track.control_change(note, velocity),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// Records every `pitch_bend` value it receives — just enough to
    /// verify `handle_midi_message`'s own 0xE0 parsing/forwarding
    /// without needing a real CLAP/VST3 plugin loaded.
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

    /// A real MIDI keyboard's pitch wheel — dropped entirely before this
    /// test's own fix (`handle_midi_message` only ever matched `0x90`/
    /// `0x80`) — now reaches the active track's instrument, LSB/MSB
    /// combined into the same 14-bit range (`0..16383`, `8192` = center)
    /// a clip-bound automation lane's own Pitch Bend target already uses
    /// (see `audio.rs`'s `mix_callback`).
    #[test]
    fn pitch_bend_message_forwards_to_the_active_track() {
        let bends = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(PitchBendRecordingInstrument {
            bends: bends.clone(),
        })));
        let active_track = Mutex::new(Some(track));
        let last_event = Mutex::new(None);
        let ctx = egui::Context::default();

        // Status 0xE0 (channel 0), LSB 0x00, MSB 0x40 -> (0x40 << 7) | 0x00 = 8192, dead center.
        handle_midi_message(&[0xE0, 0x00, 0x40], &active_track, &last_event, &ctx);
        // A different channel (0xE3) should still be recognized — this
        // host doesn't filter by MIDI channel for any message kind.
        handle_midi_message(&[0xE3, 0x7F, 0x7F], &active_track, &last_event, &ctx);

        // Live events are queued for the audio thread, not applied
        // synchronously — a render drains them.
        let track = active_track.lock_ignore_poison().clone().unwrap();
        track.render_for_test(&mut [0.0; 64], 2, 48_000, 1.0, 1.0);
        assert_eq!(*bends.lock_ignore_poison(), vec![8192, 16383]);
    }

    #[test]
    fn falls_back_to_the_immediately_previous_entry() {
        let mut stack = s(&["Keyboard A", "Keyboard B"]);
        // "Keyboard B" (the current top/connected device) just vanished
        // — both it and "Keyboard A" are still on the stack, but only A
        // is in `current_ports` now.
        let current = s(&["Keyboard A"]);
        assert_eq!(
            pop_to_available(&mut stack, &current),
            Some("Keyboard A".to_string())
        );
        assert!(stack.is_empty());
    }

    #[test]
    fn skips_past_stale_entries_that_are_also_gone() {
        // A, then B, then C were selected in turn; B and C are both now
        // gone at once (e.g. a hub unplugged) — falls all the way back
        // to A, not just one level down to the also-vanished B.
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
        // Selected A, then B, then A again (dedup only ever applies to
        // *consecutive* pushes — see `select_port`) — B vanishes; should
        // fall back to the most recent A, not get stuck comparing the
        // stale earlier A entry.
        let mut stack = s(&["A", "B", "A"]);
        let current = s(&["A"]);
        assert_eq!(
            pop_to_available(&mut stack, &current),
            Some("A".to_string())
        );
        // Only the top "A" got popped-and-returned; "B" beneath it was
        // never even inspected (the top entry was available, so the loop
        // stopped there) and is still on the stack.
        assert_eq!(stack, s(&["A", "B"]));
    }
}
