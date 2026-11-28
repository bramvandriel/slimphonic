mod devices;
mod held;
mod mpe;
pub(crate) mod note_sender;
pub(crate) mod routing;

use crate::lock::LockIgnorePoison;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;

#[cfg(test)]
use crate::audio::TrackHandle;
use crate::computer_keyboard::{HeldKeys, KeyPress};
use crate::live_events::{LiveEvent, LiveSource};
use crate::settings::WriteKind;
pub(crate) use devices::{
    device_id_from_port_name, DeviceEntry, DeviceId, DeviceRegistry, Direction,
};
use devices::{PortSource, KEYBOARD_INDEX};
use held::{DownKeys, Released};
use mpe::{MpeInput, MpeOut};
use routing::{LiveRoutes, LiveTarget};

use crate::midi_links::{LastMoved, LastMovedCc, LinkedCcEvent};
use rt_handoff::BoundedMpsc;

/// Where live input goes, and which notes it has started there. They share
/// one lock so a note-on, a note-off and a retarget can't interleave and
/// leave a note sounding on a track that no longer hears its release.
#[derive(Default)]
struct LiveTargets {
    routes: LiveRoutes,
    held: DownKeys,
    /// The CC that moved last, linked or not: the Link button's pending
    /// half (`midi_links`).
    last_moved: Option<LastMoved>,
    inbox: Arc<LinkInbox>,
    /// Per device index, created on its first message.
    mpe: HashMap<u16, MpeInput>,
}

/// The note-ons of one device while a latency measurement listens (`hardware_latency`): the
/// MIDI thread stamps each with the time it arrived.
#[derive(Default)]
pub(crate) struct NoteOnTap {
    listening: Mutex<Option<(u16, Vec<u64>)>>,
}

/// Note-ons kept per measurement; more are ignored.
const NOTE_ON_TAP_CAPACITY: usize = 64;

impl NoteOnTap {
    fn observe(&self, device: u16, now_ns: u64) {
        if let Some((listened, ons)) = self.listening.lock_ignore_poison().as_mut() {
            if *listened == device && ons.len() < ons.capacity() {
                ons.push(now_ns);
            }
        }
    }
}

/// Where the MIDI thread leaves what the GUI reads about controller links.
#[derive(Default)]
struct LinkInbox {
    /// Listening for a measurement's replies.
    note_on_tap: NoteOnTap,
    /// Linked CC messages, drained once per frame.
    queue: BoundedMpsc<LinkedCcEvent, 1024>,
    /// Messages the full queue refused, since the start.
    dropped: AtomicU64,
    moved: Mutex<Option<LastMovedCc>>,
    /// Devices that sent an MPE configuration message, until the GUI reads
    /// them (a device appears once).
    mpe_configured: Mutex<Vec<u16>>,
}

impl LinkInbox {
    /// A linked message for the GUI; a full queue drops it and counts.
    fn push(&self, event: LinkedCcEvent) {
        if !self.queue.try_push(event) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl LiveTargets {
    /// Feeds the last-moved tracker with a CC message and publishes it
    /// once it counts as moved.
    fn track_cc(&mut self, device: u16, channel: u8, cc: u8, value: u8) {
        let now_ns = crate::live_events::now_ns();
        match &mut self.last_moved {
            Some(moved) if moved.is(device, channel, cc) => moved.push(value, now_ns),
            other => *other = Some(LastMoved::new(device, channel, cc, value, now_ns)),
        }
        if let Some(moved) = self.last_moved.as_ref().filter(|m| m.moved()) {
            *self.inbox.moved.lock_ignore_poison() = Some(moved.snapshot());
        }
    }
}

impl LiveTargets {
    /// Sends the note-offs for `released` to the tracks each note went to:
    /// every note-off of live input, a key's own or a release's, goes here.
    fn send_offs(released: impl IntoIterator<Item = Released>) {
        for note in released {
            for (track, source) in &note.copies {
                let source = source.for_held_note(note.latch_release);
                track.push_live(
                    LiveEvent::note_off(note.note, note.instrument_channel),
                    source,
                );
            }
        }
    }

    /// Ends every held note, on the tracks it went to.
    fn release_held(&mut self) {
        Self::send_offs(self.held.release_all());
    }

    /// Ends the notes of devices no claim covers: a claimed chord keeps
    /// sounding through a focus change.
    fn release_pool_notes(&mut self) {
        let Self { routes, held, .. } = self;
        Self::send_offs(held.release_where(|key| !routes.is_claimed(key.0)));
    }

    /// Ends every note `device` holds, and nobody else's.
    fn release_device(&mut self, device: u16) {
        Self::send_offs(self.held.release_device(device));
    }

    /// A key down: records it, ends the latched notes it replaces, and returns
    /// where its note-on goes, each target tagged with its source.
    fn start_note(
        &mut self,
        device: u16,
        channel: u8,
        note: u8,
        instrument_channel: u8,
    ) -> Vec<(LiveTarget, LiveSource)> {
        let routed: Vec<_> = routing::route(&self.routes, device, channel).collect();
        Self::send_offs(
            self.held
                .note_on(device, channel, note, instrument_channel, &routed),
        );
        routed
    }

    /// A key up: its note ends where it started, unless Latch keeps it.
    fn end_note(&mut self, device: u16, channel: u8, note: u8) {
        Self::send_offs(self.held.note_off(device, channel, note));
    }

    /// Switches Latch; off ends the latched notes.
    fn set_latch(&mut self, on: bool) {
        Self::send_offs(self.held.set_latch(on));
    }
}

/// How fast the hotplug poll runs while idle, and while a take runs (a
/// device that drops out mid-take must be noticed soon).
const POLL_SECS_IDLE: f64 = 1.0;
const POLL_SECS_RECORDING: f64 = 0.25;

/// The computer keyboard's way into the held table (device 1): a note goes
/// to the tracks it started on, whatever the focus did meanwhile.
#[derive(Clone)]
pub struct KeyboardNotes {
    targets: Arc<Mutex<LiveTargets>>,
}

impl KeyboardNotes {
    /// A key down, routed as device 1: to the pool, or to the tracks that
    /// claim the computer keyboard.
    pub fn note_on(&self, note: u8, velocity: u8) {
        let routed = self
            .targets
            .lock_ignore_poison()
            .start_note(KEYBOARD_INDEX, 0, note, 0);
        crate::keys_trace!("KeyboardNotes::note_on {note} to {} track(s)", routed.len());
        for (track, source) in routed {
            track.push_live(LiveEvent::note_on(note, velocity, 0), source);
        }
    }

    /// What a key press would reach now: tracks, or an open effect's note input.
    pub(crate) fn targets(&self) -> Vec<LiveTarget> {
        let targets = self.targets.lock_ignore_poison();
        routing::route(&targets.routes, KEYBOARD_INDEX, 0)
            .map(|(track, _)| track)
            .collect()
    }

    /// A key's note-off is due (its release grace is over, or the keyboard
    /// lets go of every key): ends the note unless Latch keeps it.
    pub fn note_off(&self, note: u8) {
        let mut targets = self.targets.lock_ignore_poison();
        crate::keys_trace!(
            "KeyboardNotes::note_off {note}{}",
            match targets.held.copies_of(KEYBOARD_INDEX, 0, note) {
                None => " (no held record: dropped)",
                Some(_) => "",
            }
        );
        targets.end_note(KEYBOARD_INDEX, 0, note);
    }

    /// A computer key went down on a path that tracks its keys in `held`: starts
    /// its note, or keeps the one an auto-repeat pair would have cut.
    pub fn press(&self, held: &mut HeldKeys, key: egui::Key, note: Option<u8>) {
        match held.press(key, note) {
            KeyPress::Start(note) => self.note_on(note, 100),
            KeyPress::Resume(note) => {
                self.targets
                    .lock_ignore_poison()
                    .held
                    .key_down_again(KEYBOARD_INDEX, 0, note)
            }
            KeyPress::Ignored => {}
        }
    }

    /// A computer key went up at `now`: its note-off waits out the release
    /// grace (`HeldKeys::due_offs`), but the key stops counting as down at
    /// once, so a press inside the grace replaces a latched chord.
    pub fn release(&self, held: &mut HeldKeys, key: egui::Key, now: f64) {
        if let Some(note) = held.release(key, now) {
            self.targets
                .lock_ignore_poison()
                .held
                .key_up(KEYBOARD_INDEX, 0, note);
        }
    }
}

/// The latest note event per device index, for the activity readouts.
type LastEvents = Mutex<HashMap<u16, (u8, bool, Instant)>>;

/// Owns one live MIDI input connection per enabled device and routes
/// events to the active tracks: the focus track's MIDI destination (itself,
/// or every instrument in a focused Group).
pub struct MidiManager {
    targets: Arc<Mutex<LiveTargets>>,
    inbox: Arc<LinkInbox>,
    /// Open connections by device index.
    connections: HashMap<u16, midir::MidiInputConnection<()>>,
    devices: DeviceRegistry,
    /// Why a device did not connect, by index.
    connect_errors: HashMap<u16, String>,
    last_events: Arc<LastEvents>,
    /// Lets the MIDI callback thread request a repaint.
    ctx: egui::Context,
    /// Port names seen on the last hotplug poll (`None` before the first).
    last_seen_ports: Option<Vec<String>>,
    /// Throttles `input_port_names()` calls for hotplug polling.
    last_poll_time: f64,
    keyboard: KeyboardNotes,
}

impl MidiManager {
    pub fn new(ctx: egui::Context) -> Self {
        let targets = Arc::new(Mutex::new(LiveTargets::default()));
        let inbox = targets.lock_ignore_poison().inbox.clone();
        Self {
            inbox,
            keyboard: KeyboardNotes {
                targets: targets.clone(),
            },
            targets,
            connections: HashMap::new(),
            devices: DeviceRegistry::from_settings(&crate::settings::load_midi_devices()),
            connect_errors: HashMap::new(),
            last_events: Arc::new(Mutex::new(HashMap::new())),
            ctx,
            last_seen_ports: None,
            last_poll_time: 0.0,
        }
    }

    /// Replaces the table live input is routed by; a no-op when it is the
    /// same, so the per-frame call costs the MIDI thread no lock churn.
    pub fn set_routes(&self, routes: LiveRoutes) {
        set_routes(&self.targets, routes);
    }

    /// The devices that sent an MPE configuration message since the last call.
    /// Starts recording the arrival time of every note-on from `device`.
    pub(crate) fn listen_for_note_ons(&self, device: u16) {
        *self.inbox.note_on_tap.listening.lock_ignore_poison() =
            Some((device, Vec::with_capacity(NOTE_ON_TAP_CAPACITY)));
    }

    /// Stops listening and returns the arrival times (`live_events::now_ns`) so far.
    pub(crate) fn stop_listening_for_note_ons(&self) -> Vec<u64> {
        self.inbox
            .note_on_tap
            .listening
            .lock_ignore_poison()
            .take()
            .map(|(_, ons)| ons)
            .unwrap_or_default()
    }

    pub(crate) fn take_mpe_configured(&self) -> Vec<u16> {
        std::mem::take(&mut *self.inbox.mpe_configured.lock_ignore_poison())
    }

    /// The next linked CC message the MIDI thread diverted, oldest first.
    pub(crate) fn pop_linked_cc(&self) -> Option<LinkedCcEvent> {
        self.inbox.queue.pop()
    }

    /// Linked CC messages lost to a full mailbox since the start.
    pub(crate) fn linked_cc_dropped(&self) -> u64 {
        self.inbox.dropped.load(Ordering::Relaxed)
    }

    /// The CC that moved last, for the session; the pending pair's CC half.
    pub(crate) fn last_moved_cc(&self) -> Option<LastMovedCc> {
        *self.inbox.moved.lock_ignore_poison()
    }

    /// Test hook: `tracks` as the whole pool, no claims.
    #[cfg(test)]
    pub(crate) fn set_active_tracks(&self, tracks: Vec<Arc<TrackHandle>>) {
        self.set_routes(LiveRoutes {
            pool: tracks
                .into_iter()
                .map(|t| routing::Destination::recordable(t, None))
                .collect(),
            claims: Vec::new(),
            links: Vec::new(),
            mpe_devices: Vec::new(),
        });
    }

    /// Test hook: these ALSA port names are now the present ports.
    #[cfg(test)]
    pub(crate) fn plug_for_test(&mut self, ports: &[&str]) {
        let ports: Vec<String> = ports.iter().map(|p| p.to_string()).collect();
        self.sync_ports(&ports, 100);
    }

    pub fn keyboard(&self) -> &KeyboardNotes {
        &self.keyboard
    }

    /// Test hook: `message` as if device `device` sent it.
    #[cfg(test)]
    pub(crate) fn receive_from_for_test(&self, device: u16, message: &[u8]) {
        handle_midi_message(device, message, &self.targets, &self.last_events, &self.ctx);
    }

    /// Test hook: a note-on from `device` heard at `now_ns`, for a measurement listening.
    #[cfg(test)]
    pub(crate) fn tap_note_on_for_test(&self, device: u16, now_ns: u64) {
        self.inbox.note_on_tap.observe(device, now_ns);
    }

    /// Test hook: `message` as if a hardware device (index 2) sent it.
    #[cfg(test)]
    pub(crate) fn receive_for_test(&self, message: &[u8]) {
        self.receive_from_for_test(2, message);
    }

    /// Ends every note a device still holds, at the top bar's Stop.
    pub(crate) fn release_held_notes(&self) {
        self.targets.lock_ignore_poison().release_held();
    }

    /// The Play helpers' Latch (`PlayHelpersAction::Latch`): taken by the MIDI
    /// thread under the same lock as its notes; off ends the latched notes.
    pub(crate) fn set_latch(&self, on: bool) {
        self.targets.lock_ignore_poison().set_latch(on);
    }

    /// Test hook: the MIDI thread's Latch.
    #[cfg(test)]
    pub(crate) fn latch(&self) -> bool {
        self.targets.lock_ignore_poison().held.latch()
    }

    pub(crate) fn devices(&self) -> &DeviceRegistry {
        &self.devices
    }

    /// Drops an absent device from the registry (after Reassign moved its
    /// claims); a present one and the keyboard stay.
    pub(crate) fn forget_device(&mut self, id: &DeviceId) -> Result<(), String> {
        if self.devices.remove_absent(id) {
            return self.persist(WriteKind::User);
        }
        Ok(())
    }

    pub(crate) fn connect_error(&self, index: u16) -> Option<&str> {
        self.connect_errors.get(&index).map(String::as_str)
    }

    /// Once a frame, throttled: connects every enabled device that is
    /// present, drops the ones that vanished (ending their held notes), and
    /// remembers what it saw. `fast` while a take runs.
    pub fn poll_hotplug(&mut self, now: f64, fast: bool) {
        let interval = if fast {
            POLL_SECS_RECORDING
        } else {
            POLL_SECS_IDLE
        };
        if now - self.last_poll_time < interval {
            return;
        }
        // Schedule the next poll explicitly; egui doesn't redraw on its own
        // while idle.
        self.ctx
            .request_repaint_after(std::time::Duration::from_secs_f64(interval));
        self.last_poll_time = now;
        if self.sync_ports(&devices::SystemPorts, unix_now()) {
            // Automatic: a damaged settings file is left for the user's next choice to replace.
            let _ = self.persist(WriteKind::Automatic);
        }
    }

    /// Applies the current ports; true when the registry changed and wants
    /// saving.
    fn sync_ports(&mut self, source: &dyn PortSource, unix: u64) -> bool {
        let ports = source.input_port_names();
        let first = self.last_seen_ports.is_none();
        let (added, removed) =
            devices::hotplug_diff(self.last_seen_ports.as_deref().unwrap_or(&[]), &ports);
        self.last_seen_ports = Some(ports.clone());
        if !first && added.is_empty() && removed.is_empty() {
            return false;
        }
        let (came, went) = self.devices.observe_ports(&ports);
        for index in &went {
            self.devices.mark_seen(*index, unix);
            self.drop_connection(*index);
        }
        for index in &came {
            self.devices.mark_seen(*index, unix);
        }
        let wanted: Vec<u16> = self
            .devices
            .inputs()
            .filter(|e| e.present && e.enabled && e.index != KEYBOARD_INDEX)
            .map(|e| e.index)
            .filter(|i| !self.connections.contains_key(i))
            .collect();
        for index in wanted {
            self.connect_device(index);
        }
        first || !came.is_empty() || !went.is_empty()
    }

    /// Closes `index`'s connection and ends its held notes on the tracks
    /// they went to; nobody else's notes are touched.
    fn drop_connection(&mut self, index: u16) {
        self.connections.remove(&index);
        self.targets.lock_ignore_poison().release_device(index);
    }

    fn connect_device(&mut self, index: u16) {
        let Some(port_name) = self.devices.entry(index).and_then(|e| e.port_name.clone()) else {
            return;
        };
        match self.connect(index, &port_name) {
            Ok(()) => {
                self.connect_errors.remove(&index);
            }
            Err(e) => {
                self.connect_errors.insert(index, e);
            }
        }
    }

    fn connect(&mut self, index: u16, port_name: &str) -> Result<(), String> {
        let input =
            midir::MidiInput::new(&own_client_name("keys in")).map_err(|e| e.to_string())?;
        let ports = input.ports();
        let port = ports
            .iter()
            .find(|p| input.port_name(p).map(|n| n == port_name).unwrap_or(false))
            .ok_or_else(|| format!("MIDI port '{port_name}' not found"))?
            .clone();

        let targets = self.targets.clone();
        let last_events = self.last_events.clone();
        let ctx = self.ctx.clone();
        let connection = input
            .connect(
                &port,
                "slimphonic-input",
                move |_stamp, message, _| {
                    handle_midi_message(index, message, &targets, &last_events, &ctx)
                },
                (),
            )
            .map_err(|e| e.to_string())?;
        self.connections.insert(index, connection);
        Ok(())
    }

    /// The device list's checkbox: connects or disconnects at once, and
    /// remembers the choice.
    pub fn set_enabled(&mut self, index: u16, enabled: bool) -> Result<(), String> {
        let Some(entry) = self.devices.entry_mut(index) else {
            return Ok(());
        };
        entry.enabled = enabled;
        let present = entry.present;
        if !enabled {
            self.connect_errors.remove(&index);
            self.drop_connection(index);
        } else if present && !self.connections.contains_key(&index) {
            self.connect_device(index);
        }
        self.persist(WriteKind::User)
    }

    /// The device list's MPE toggle; remembered.
    pub(crate) fn set_mpe(&mut self, index: u16, on: bool) -> Result<(), String> {
        let Some(entry) = self.devices.entry_mut(index) else {
            return Ok(());
        };
        entry.mpe = on;
        self.persist(WriteKind::User)
    }

    fn persist(&self, kind: WriteKind) -> Result<(), String> {
        crate::settings::save_midi_devices(&self.devices.to_settings(), kind).map(|_| ())
    }

    /// Every device that has played a note, the most recent first, as
    /// `(index, short label, "C5 ↓")`. Note names are the first
    /// instrument live input reaches (the focus track's MIDI destination,
    /// `SlimphonicApp::live_input_targets`), if it has them.
    pub fn device_activity(
        &self,
        key: Option<crate::midi_clip::NoteKey>,
    ) -> Vec<(u16, String, String)> {
        let events = self.last_events.lock_ignore_poison().clone();
        let overrides = self
            .targets
            .lock_ignore_poison()
            .routes
            .pool
            .first()
            .and_then(|d| match &d.target {
                LiveTarget::Track(track) => Some(track.note_names_cached()),
                LiveTarget::Slot(_) => None,
            })
            .unwrap_or_default();
        activity_order(&events)
            .into_iter()
            .map(|(index, note, is_on)| {
                let label = crate::midi_clip::note_name_override(note, &overrides)
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::midi_clip::note_name_in_key(note, key));
                let text = format!(
                    "{label} {}",
                    if is_on {
                        crate::ui::icons::KEY_DOWN
                    } else {
                        crate::ui::icons::KEY_UP
                    }
                );
                let device = self
                    .devices
                    .entry(index)
                    .map(|e| e.id.short_label().to_string())
                    .unwrap_or_default();
                (index, device, text)
            })
            .collect()
    }

    /// The most recent device's readout ("Port-0 C5 ↓").
    pub fn last_event_text(&self, key: Option<crate::midi_clip::NoteKey>) -> Option<String> {
        self.device_activity(key)
            .into_iter()
            .next()
            .map(|(_, device, text)| format!("{device} {text}").trim_start().to_string())
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `(device, note, is_on)` for each device's latest event, newest first.
fn activity_order(events: &HashMap<u16, (u8, bool, Instant)>) -> Vec<(u16, u8, bool)> {
    let mut all: Vec<_> = events.iter().collect();
    all.sort_by(|a, b| b.1 .2.cmp(&a.1 .2).then(a.0.cmp(b.0)));
    all.into_iter()
        .map(|(device, (note, is_on, _))| (*device, *note, *is_on))
        .collect()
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

/// Every port of `direction` as `(stable id, current port name)`, this process's own
/// excluded. The id survives a replug on another ALSA client number.
pub(crate) fn ports(direction: devices::Direction) -> Vec<(DeviceId, String)> {
    let names = match direction {
        devices::Direction::Input => input_port_names(),
        devices::Direction::Output => output_port_names(),
    };
    devices::ids_for_ports(&names)
        .into_iter()
        .map(|(id, name, _)| (id, name))
        .collect()
}

/// The one place a saved device id becomes today's port name: for MIDI Output Buses,
/// the clock sender and the clock follower.
pub(crate) fn resolve_port(direction: devices::Direction, id: &DeviceId) -> Result<String, String> {
    find_port(&ports(direction), id)
}

/// `resolve_port` against a given port list.
fn find_port(ports: &[(DeviceId, String)], id: &DeviceId) -> Result<String, String> {
    ports
        .iter()
        .find(|(port_id, _)| port_id == id)
        .map(|(_, name)| name.clone())
        .ok_or_else(|| format!("MIDI port '{}' not found", id.short_label()))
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

/// Swaps in a new routing table. When the pool's tracks differ, the tracks
/// about to stop being the target still hold the notes they started, so
/// those end first (on the tracks they went to), except a claimed device's,
/// which no focus change touches. The same table again is a no-op.
fn set_routes(targets: &Mutex<LiveTargets>, routes: LiveRoutes) {
    let mut guard = targets.lock_ignore_poison();
    if guard.routes == routes {
        return;
    }
    if guard.routes.pool_handles_differ(&routes) {
        guard.release_pool_notes();
    }
    guard.routes = routes;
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

/// `None` for a system message or one cut short. Program change (0xC0) and
/// channel pressure (0xD0) have one data byte, which `data2` repeats as 0.
fn parse_message(message: &[u8]) -> Option<ParsedMidi> {
    let status = *message.first()?;
    if !(0x80..0xF0).contains(&status) {
        return None;
    }
    let one_byte = matches!(status & 0xF0, 0xC0 | 0xD0);
    if message.len() < if one_byte { 2 } else { 3 } {
        return None;
    }
    Some(ParsedMidi {
        status: status & 0xF0,
        channel: status & 0x0F,
        data1: message[1],
        data2: if one_byte { 0 } else { message[2] },
    })
}

/// Parses a raw message from `device` and forwards note on/off, pitch bend
/// and CC to every active track. Note-on with velocity 0 is a note-off, and
/// a note-off goes to the tracks its note-on went to.
fn handle_midi_message(
    device: u16,
    message: &[u8],
    targets: &Mutex<LiveTargets>,
    last_events: &LastEvents,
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
        last_events
            .lock_ignore_poison()
            .insert(device, (note, is_on, Instant::now()));
        ctx.request_repaint();
    }

    let mut targets = targets.lock_ignore_poison();
    if status == 0x90 && velocity > 0 {
        targets
            .inbox
            .note_on_tap
            .observe(device, crate::live_events::now_ns());
    }
    let mpe_on = targets.routes.mpe_devices.contains(&device);
    let outs = targets.mpe.entry(device).or_default().process(msg, mpe_on);
    for out in outs {
        match out {
            MpeOut::PassThrough => pass_through(&mut targets, device, msg, ctx),
            MpeOut::NoteOn {
                note,
                velocity,
                channel,
            } => {
                for (track, source) in targets.start_note(device, channel, note, channel) {
                    track.push_live(LiveEvent::note_on(note, velocity, channel), source);
                }
            }
            MpeOut::NoteOff { note, channel } => targets.end_note(device, channel, note),
            // To the tracks the note started on, not through a fresh route.
            MpeOut::Expression {
                note,
                channel,
                kind,
                value,
            } => {
                if let Some((instrument_channel, copies)) =
                    targets.held.copies_of(device, channel, note)
                {
                    for (track, source) in copies {
                        let source = source.for_held_note(false);
                        track.push_live(
                            LiveEvent::note_expression(note, instrument_channel, kind, value),
                            source,
                        );
                    }
                }
            }
            MpeOut::Configured => {
                let mut configured = targets.inbox.mpe_configured.lock_ignore_poison();
                if !configured.contains(&device) {
                    configured.push(device);
                }
                drop(configured);
                ctx.request_repaint();
            }
        }
    }
}

/// A message as a plain device's: note on and off, bend and CCs to the
/// tracks the routes name.
fn pass_through(targets: &mut LiveTargets, device: u16, msg: ParsedMidi, ctx: &egui::Context) {
    let ParsedMidi {
        status,
        channel,
        data1: note,
        data2: velocity,
    } = msg;
    match status {
        0x90 if velocity > 0 => {
            for (track, source) in targets.start_note(device, channel, note, 0) {
                track.push_live(LiveEvent::note_on(note, velocity, 0), source);
            }
        }
        0x80 | 0x90 => targets.end_note(device, channel, note),
        // Pitch bend: LSB then MSB into the 14-bit range.
        0xE0 => {
            for (track, source) in routing::route(&targets.routes, device, channel) {
                track.push_live(
                    LiveEvent::PitchBend(((velocity as u16) << 7) | note as u16),
                    source,
                );
            }
        }
        // Hardware CC: a controller link takes it (the GUI moves the
        // knob; no track also hears it raw), any other goes to the tracks.
        0xB0 => {
            targets.track_cc(device, channel, note, velocity);
            if targets.routes.is_linked(device, channel, note) {
                targets.inbox.push(LinkedCcEvent {
                    device,
                    channel,
                    cc: note,
                    value: velocity,
                    now_ns: crate::live_events::now_ns(),
                });
                ctx.request_repaint();
            } else {
                for (track, source) in routing::route(&targets.routes, device, channel) {
                    track.push_live(
                        LiveEvent::ControlChange {
                            cc: note,
                            value: velocity,
                        },
                        source,
                    );
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod latch_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn pool_of(tracks: Vec<Arc<TrackHandle>>) -> LiveRoutes {
        LiveRoutes {
            pool: tracks
                .into_iter()
                .map(|t| routing::Destination::recordable(t, None))
                .collect(),
            claims: Vec::new(),
            links: Vec::new(),
            mpe_devices: Vec::new(),
        }
    }

    fn targets_of(tracks: Vec<Arc<TrackHandle>>) -> LiveTargets {
        LiveTargets {
            routes: pool_of(tracks),
            ..LiveTargets::default()
        }
    }

    /// The device index the single-device tests send from.
    const PAD: u16 = 2;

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

    fn send_from(device: u16, targets: &Mutex<LiveTargets>, message: &[u8]) {
        let last_events = Mutex::new(HashMap::new());
        handle_midi_message(
            device,
            message,
            targets,
            &last_events,
            &egui::Context::default(),
        );
    }

    fn send(targets: &Mutex<LiveTargets>, message: &[u8]) {
        send_from(PAD, targets, message);
    }

    #[test]
    fn route_yields_every_target_tagged_with_device_and_channel() {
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
        let routed: Vec<_> = routing::route(&targets.routes, 5, msg.channel).collect();
        assert_eq!(routed.len(), 2);
        assert!(routed[0].0.is_track(&a) && routed[1].0.is_track(&b));
        let expected = LiveSource {
            device: 5,
            channel: 3,
            record_lane: None,
            bypass_midi_effects: false,
            latch_release: false,
        };
        assert!(routed.iter().all(|(_, source)| *source == expected));
        assert_eq!(parse_message(&[0x90, 60]), None, "too short");
    }

    #[test]
    fn two_byte_messages_parse_and_system_messages_do_not() {
        let pressure = parse_message(&[0xD3, 90]).unwrap();
        assert_eq!(
            (pressure.status, pressure.channel, pressure.data1),
            (0xD0, 3, 90)
        );
        assert_eq!(parse_message(&[0xC1, 5]).unwrap().status, 0xC0);
        assert_eq!(parse_message(&[0xD0]), None);
        assert_eq!(parse_message(&[0xF8]), None);
        assert_eq!(parse_message(&[0xF0, 1, 2]), None);
    }

    /// A key held across a retarget is released on the track that started
    /// it; a retarget that bypasses `set_routes` still sends the
    /// note-off to that track, not to the new target.
    #[test]
    fn a_held_note_is_released_on_the_old_track_when_the_target_changes() {
        let ((a, offs_a), (b, offs_b)) = (recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        set_routes(&targets, pool_of(vec![b.clone()]));
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
        assert!(offs_after_render(&b, &offs_b).is_empty());
        send(&targets, &[0x80, 60, 0]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60], "once only");
        assert!(offs_after_render(&b, &offs_b).is_empty());
    }

    #[test]
    fn note_off_goes_where_the_note_on_went() {
        let ((a, offs_a), (b, offs_b)) = (recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        targets.lock_ignore_poison().routes = pool_of(vec![b.clone()]);
        send(&targets, &[0x80, 60, 0]);
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
        assert!(offs_after_render(&b, &offs_b).is_empty());
        assert!(targets.lock_ignore_poison().held.is_empty());
    }

    /// Every instrument of a focused Group is released on a switch.
    #[test]
    fn a_group_target_releases_on_every_track() {
        let ((a, offs_a), (b, offs_b), (c, _)) =
            (recording_track(), recording_track(), recording_track());
        let targets = Mutex::new(targets_of(vec![a.clone(), b.clone()]));
        send(&targets, &[0x90, 64, 90]);
        set_routes(&targets, pool_of(vec![c]));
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
        set_routes(&targets, pool_of(vec![b]));
        assert_eq!(offs_after_render(&a, &offs_a), vec![60]);
    }

    /// The per-frame call with unchanged tracks releases nothing.
    #[test]
    fn the_same_targets_release_nothing() {
        let (a, offs_a) = recording_track();
        let targets = Mutex::new(targets_of(vec![a.clone()]));
        send(&targets, &[0x90, 60, 100]);
        set_routes(&targets, pool_of(vec![a.clone()]));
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
        let last_events = Mutex::new(HashMap::new());
        let ctx = egui::Context::default();

        // Status 0xE0 (channel 0), LSB 0x00, MSB 0x40 -> (0x40 << 7) | 0x00 = 8192, dead center.
        handle_midi_message(PAD, &[0xE0, 0x00, 0x40], &active_tracks, &last_events, &ctx);
        // A different channel (0xE3) should still be recognized — this
        // host doesn't filter by MIDI channel for any message kind.
        handle_midi_message(PAD, &[0xE3, 0x7F, 0x7F], &active_tracks, &last_events, &ctx);

        // Live events are queued for the audio thread, not applied
        // synchronously — a render drains them.
        let track = active_tracks.lock_ignore_poison().routes.pool[0]
            .target
            .track()
            .unwrap()
            .clone();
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
        let last_events = Mutex::new(HashMap::new());
        handle_midi_message(
            PAD,
            &[0xE0, 0x00, 0x40],
            &active_tracks,
            &last_events,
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

    fn captured(track: &TrackHandle) -> Vec<(crate::live_events::LiveEvent, LiveSource)> {
        std::iter::from_fn(|| track.pop_live_event_timed())
            .map(|(event, _, source)| (event, source))
            .collect()
    }

    #[test]
    fn events_carry_device_index_and_channel() {
        let (track, offs) = recording_track();
        let targets = Mutex::new(targets_of(vec![track.clone()]));
        send_from(7, &targets, &[0x92, 60, 100]);
        send_from(7, &targets, &[0x82, 60, 0]);
        let sources = captured(&track);
        let expected = LiveSource {
            device: 7,
            channel: 2,
            record_lane: None,
            bypass_midi_effects: false,
            latch_release: false,
        };
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|(_, source)| *source == expected));
        // The instrument still hears the release once the callback drains.
        send_from(7, &targets, &[0x92, 61, 100]);
        send_from(7, &targets, &[0x82, 61, 0]);
        assert_eq!(offs_after_render(&track, &offs), vec![61]);
    }

    #[test]
    fn computer_keyboard_is_device_one() {
        let ((a, _), (b, _)) = (recording_track(), recording_track());
        let manager = MidiManager::new(egui::Context::default());
        manager.set_active_tracks(vec![a.clone()]);
        manager.keyboard().note_on(64, 100);
        // The focus moved before the key came up: the note ends where it went.
        manager.set_active_tracks(vec![b.clone()]);
        manager.keyboard().note_off(64);
        let events = captured(&a);
        assert_eq!(events.len(), 2);
        assert!(events
            .iter()
            .all(|(_, source)| source.device == KEYBOARD_INDEX && source.channel == 0));
        assert!(captured(&b).is_empty(), "the release followed the note");
    }

    #[test]
    fn vanished_device_releases_exactly_its_notes_to_their_tracks() {
        crate::settings::with_temp_config_home(|| {
            let ((a, offs_a), (b, offs_b)) = (recording_track(), recording_track());
            let mut manager = MidiManager::new(egui::Context::default());
            let both = s(&["Pad:Pad MIDI 1 20:0", "Keys:Keys MIDI 1 21:0"]);
            manager.sync_ports(&both, 100);
            let (pad, keys) = (2, 3);
            assert_eq!(
                manager.devices().entry(keys).unwrap().id.as_str(),
                "Keys:Keys MIDI 1"
            );

            manager.set_active_tracks(vec![a.clone()]);
            manager.receive_from_for_test(pad, &[0x90, 36, 100]);
            manager.set_active_tracks(vec![b.clone()]);
            manager.receive_from_for_test(keys, &[0x90, 60, 100]);

            manager.sync_ports(&s(&["Keys:Keys MIDI 1 21:0"]), 200);
            assert!(!manager.devices().entry(pad).unwrap().present);
            assert_eq!(manager.devices().entry(pad).unwrap().last_seen_unix, 200);
            assert_eq!(offs_after_render(&a, &offs_a), vec![36]);
            assert!(
                offs_after_render(&b, &offs_b).is_empty(),
                "the other device's note stays"
            );

            manager.receive_from_for_test(keys, &[0x80, 60, 0]);
            assert_eq!(offs_after_render(&b, &offs_b), vec![60]);
        });
    }

    #[test]
    fn activity_readout_most_recent_first() {
        let now = Instant::now();
        let events: HashMap<u16, (u8, bool, Instant)> = [
            (2, (60, true, now)),
            (3, (62, false, now + std::time::Duration::from_millis(5))),
            (4, (64, true, now + std::time::Duration::from_millis(2))),
        ]
        .into();
        assert_eq!(
            activity_order(&events),
            vec![(3, 62, false), (4, 64, true), (2, 60, true)]
        );

        let manager = MidiManager::new(egui::Context::default());
        let track = TrackHandle::new(1);
        manager.set_active_tracks(vec![track]);
        assert_eq!(manager.last_event_text(None), None);
        manager.receive_from_for_test(2, &[0x90, 60, 100]);
        let text = manager.last_event_text(None).unwrap();
        assert!(text.ends_with("↓"), "{text}");
    }
}
