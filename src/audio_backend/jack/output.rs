//! The JACK extra outputs: mono ports beside `out_1`/`out_2`, one per slot the engine asked
//! for (an Output Bus on hardware outputs 3/4, say). The slots belong to the backend, not the
//! stream: a rebuild gives each a new port on the new client (`attach`, then `connect_all`
//! once the stream is active, because pipewire-jack links only an active client's ports).
//!
//! Everything that touches the server happens on the caller's thread: `set` registers,
//! links and unregisters, then publishes the list. The process callback only reads the
//! published list and each slot's port pointer, zeroes the buffers and hands them to the
//! engine's block (`extra_outputs`). A removed slot's port is unregistered only after the
//! cycle that may still hold the old list has ended (`wait_out_the_cycle`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::api::{
    self, JackApi, JackClient, JackPort, PORT_CAN_MONITOR, PORT_IS_INPUT, PORT_IS_OUTPUT,
    PORT_IS_PHYSICAL,
};
use super::client::{Client, ClientKind};
use super::ports::ListedPort;
use crate::audio_backend::{ExtraOutput, ExtraOutputs, OutputDevice, MAX_EXTRA_OUTPUTS};
use crate::lock::LockIgnorePoison;
use crate::published::Published;

/// How long linking a new port waits for the server to know it.
const LINK_WAIT: Duration = Duration::from_millis(300);
/// The longest a removal waits for a running cycle to end.
const CYCLE_WAIT: Duration = Duration::from_millis(100);
/// The longest port name we make (JACK's limit is far above; this keeps the patchbay legible).
const NAME_LIMIT: usize = 40;
/// The names the stream's own ports and the input feeds' ports use.
const RESERVED: [&str; 2] = ["out_1", "out_2"];

/// The physical playback ports of `listed` grouped by client, in listing order. A monitor
/// port or a name that is not UTF-8 (it could not be named in a link) is left out.
pub fn group_playback(listed: &[ListedPort]) -> Vec<OutputDevice> {
    let mut devices: Vec<OutputDevice> = Vec::new();
    for (raw, flags) in listed {
        if flags & PORT_IS_INPUT == 0
            || flags & PORT_IS_PHYSICAL == 0
            || flags & PORT_CAN_MONITOR != 0
        {
            continue;
        }
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        let client = name.split(':').next().unwrap_or_default();
        match devices.iter_mut().find(|d| d.name == client) {
            Some(device) => device.ports.push(name.to_string()),
            None => devices.push(OutputDevice {
                name: client.to_string(),
                ports: vec![name.to_string()],
            }),
        }
    }
    devices
}

/// The `devices` that have a port in `linked`, one line each: "<device>: <port>, <port>" with
/// the ports' short names; `None` when no physical port is linked.
pub fn describe_linked(devices: &[OutputDevice], linked: &[String]) -> Option<String> {
    let lines: Vec<String> = devices
        .iter()
        .filter_map(|d| {
            let ports: Vec<&str> = d
                .ports
                .iter()
                .filter(|p| linked.contains(p))
                .map(|p| p.split_once(':').map_or(p.as_str(), |(_, short)| short))
                .collect();
            (!ports.is_empty()).then(|| format!("{}: {}", d.name, ports.join(", ")))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The JACK short name for `output`: its name made safe, and made unique among `taken` (and
/// apart from the stream's own port names) by its slot number.
fn short_name(output: &ExtraOutput, taken: &[String]) -> String {
    let safe: String = output
        .name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.()+".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(NAME_LIMIT)
        .collect();
    let safe = safe.trim().to_string();
    let base = if safe.is_empty() {
        format!("extra_{}", output.slot)
    } else {
        safe
    };
    let clashes = |n: &str| {
        RESERVED.contains(&n) || n.starts_with("in_") || taken.iter().any(|t| t.as_str() == n)
    };
    if clashes(&base) {
        format!("{base}_{}", output.slot)
    } else {
        base
    }
}

/// One extra output: what was asked for, and its port on the current client.
pub struct OutputSlot {
    spec: ExtraOutput,
    short_name: String,
    /// Null while there is no client; stored by the thread that registers, read by the
    /// process callback.
    port: AtomicPtr<c_void>,
}

impl OutputSlot {
    fn new(spec: &ExtraOutput, short_name: String) -> Self {
        Self {
            spec: spec.clone(),
            short_name,
            port: AtomicPtr::new(std::ptr::null_mut()),
        }
    }

    fn port(&self) -> JackPort {
        self.port.load(Ordering::Acquire)
    }

    /// Test seam: the slot as if registered.
    #[cfg(test)]
    pub fn with_port(self, port: JackPort) -> Self {
        self.port.store(port, Ordering::Release);
        self
    }

    /// Test seam: a slot for `spec`.
    #[cfg(test)]
    pub fn for_test(spec: &ExtraOutput) -> Self {
        Self::new(spec, spec.name.clone())
    }

    /// Registers this slot's port on `client`.
    fn register(&self, api: &JackApi, client: JackClient) -> Result<(), String> {
        let port = api::register_port(api, client, &self.short_name, PORT_IS_OUTPUT)?;
        self.port.store(port, Ordering::Release);
        Ok(())
    }

    /// Links this slot's port to each of its targets.
    fn connect(&self, api: &JackApi, client: JackClient) {
        let port = self.port();
        if port.is_null() {
            return;
        }
        let ours = api::port_full_name(api, port);
        for target in &self.spec.links {
            if let Err(e) = api::connect_with_wait(api, client, &ours, target.as_bytes(), LINK_WAIT)
            {
                eprintln!("{e}");
            }
        }
    }

    /// Forgets the port; with `Some`, unregisters it from that live client first.
    fn release(&self, live: Option<(&JackApi, JackClient)>) {
        let port = self.port.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if let (Some((api, client)), false) = (live, port.is_null()) {
            // SAFETY: registered on `client`, which is open.
            unsafe { (api.fns.port_unregister)(client, port) };
        }
    }
}

/// The stream whose client the slots' ports live on.
#[derive(Clone, Copy)]
struct Session {
    api: &'static JackApi,
    client: JackClient,
    /// The client is active, so links can be made.
    active: bool,
}

// SAFETY: the client handle is used under the `session` lock, and only while the stream that
// attached it is alive (`detach` runs before the client closes).
unsafe impl Send for Session {}

/// What the backend, the stream and its callbacks share. Lives as long as the backend.
pub struct JackOutputs {
    slots: Published<Vec<Arc<OutputSlot>>>,
    session: Mutex<Option<Session>>,
    /// Odd while a process cycle runs; counts both edges.
    cycles: AtomicU64,
}

impl JackOutputs {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slots: Published::new(Vec::new()),
            session: Mutex::new(None),
            cycles: AtomicU64::new(0),
        })
    }

    /// Process callback, first thing: a cycle begins.
    pub fn begin_cycle(&self) {
        self.cycles.fetch_add(1, Ordering::AcqRel);
    }

    /// Process callback, last thing: the cycle ended.
    pub fn end_cycle(&self) {
        self.cycles.fetch_add(1, Ordering::AcqRel);
    }

    /// Process callback: the zeroed buffers of every published slot that has a port, from
    /// `buffer_of` (`jack_port_get_buffer`, `nframes` samples valid for this cycle only).
    /// No allocation, no lock.
    pub fn extra_outputs<'a>(
        &self,
        nframes: usize,
        buffer_of: &dyn Fn(JackPort) -> *mut f32,
    ) -> ExtraOutputs<'a> {
        let mut extra = ExtraOutputs::empty();
        self.slots.refresh();
        let Some(slots) = self.slots.current() else {
            return extra;
        };
        for slot in slots.iter() {
            let port = slot.port();
            if port.is_null() {
                continue;
            }
            let buffer = buffer_of(port);
            if buffer.is_null() {
                continue;
            }
            // SAFETY: JACK guarantees `nframes` samples in a port's buffer for this cycle,
            // and every port has its own buffer.
            let samples = unsafe { std::slice::from_raw_parts_mut(buffer, nframes) };
            extra.push(slot.spec.slot, samples);
        }
        extra
    }

    /// Replaces the extra outputs with `wanted`: new slots get ports (linked when the stream
    /// is active), kept ones stay, removed ones lose theirs. Past [`MAX_EXTRA_OUTPUTS`] a
    /// slot is not registered and the call errs; so does a repeated slot number or a port
    /// the server refused (the rest still apply).
    pub fn set(&self, wanted: &[ExtraOutput]) -> Result<(), String> {
        let session = self.session.lock_ignore_poison();
        let mut errors: Vec<String> = Vec::new();
        let mut kept: Vec<&ExtraOutput> = Vec::new();
        for output in wanted {
            if kept.len() == MAX_EXTRA_OUTPUTS {
                errors.push(format!(
                    "at most {MAX_EXTRA_OUTPUTS} extra outputs; slot {} not registered",
                    output.slot
                ));
            } else if kept.iter().any(|k| k.slot == output.slot) {
                errors.push(format!("slot {} is listed twice", output.slot));
            } else {
                kept.push(output);
            }
        }
        let before = self.slots.with_published(Vec::clone);
        let mut after: Vec<Arc<OutputSlot>> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for output in kept {
            let name = short_name(output, &names);
            names.push(name.clone());
            if let Some(same) = before
                .iter()
                .find(|s| s.spec == *output && s.short_name == name)
            {
                after.push(same.clone());
                continue;
            }
            let slot = Arc::new(OutputSlot::new(output, name));
            if let Some(s) = *session {
                match slot.register(s.api, s.client) {
                    Ok(()) if s.active => slot.connect(s.api, s.client),
                    Ok(()) => {}
                    Err(e) => {
                        errors.push(e);
                        continue;
                    }
                }
            }
            after.push(slot);
        }
        self.slots.publish(after.clone());
        let removed: Vec<_> = before
            .iter()
            .filter(|b| !after.iter().any(|a| Arc::ptr_eq(a, b)))
            .collect();
        if let Some(s) = *session {
            if !removed.is_empty() {
                self.wait_out_the_cycle();
            }
            for slot in removed {
                slot.release(Some((s.api, s.client)));
            }
        } else {
            for slot in removed {
                slot.release(None);
            }
        }
        self.slots.collect_retired();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Returns once no process cycle can still be reading the list published before this
    /// call: a cycle in progress ended (the next one installs the new list first).
    fn wait_out_the_cycle(&self) {
        let seen = self.cycles.load(Ordering::Acquire);
        if seen.is_multiple_of(2) {
            return;
        }
        let deadline = Instant::now() + CYCLE_WAIT;
        while self.cycles.load(Ordering::Acquire) == seen && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A new stream's client exists (not yet active): every slot gets its port on it.
    pub fn attach(&self, api: &'static JackApi, client: JackClient) {
        let mut session = self.session.lock_ignore_poison();
        *session = Some(Session {
            api,
            client,
            active: false,
        });
        self.slots.collect_retired();
        for slot in self.slots.with_published(Vec::clone) {
            if let Err(e) = slot.register(api, client) {
                eprintln!("{e}");
            }
        }
    }

    /// The stream's client is active: links every slot to its targets.
    pub fn connect_all(&self) {
        let mut session = self.session.lock_ignore_poison();
        let Some(s) = session.as_mut() else {
            return;
        };
        s.active = true;
        for slot in self.slots.with_published(Vec::clone) {
            slot.connect(s.api, s.client);
        }
    }

    /// The stream is going away (its callbacks have stopped, its client not yet closed): the
    /// ports die with the client, the slots stay for the next stream.
    pub fn detach(&self, client: JackClient) {
        let mut session = self.session.lock_ignore_poison();
        if session.is_none_or(|s| s.client != client) {
            return;
        }
        *session = None;
        for slot in self.slots.with_published(Vec::clone) {
            slot.release(None);
        }
    }

    /// The server's physical playback ports grouped by client, through the stream's client or
    /// a short-lived one; empty when no server answers.
    pub fn devices(&self) -> Vec<OutputDevice> {
        let session = self.session.lock_ignore_poison();
        let flags = PORT_IS_INPUT | PORT_IS_PHYSICAL;
        match *session {
            Some(s) => group_playback(&api::port_list(s.api, s.client, flags)),
            None => Client::open(ClientKind::Probe)
                .map(|c| group_playback(&api::port_list(c.api(), c.handle(), flags)))
                .unwrap_or_default(),
        }
    }

    /// The ports currently registered, by short name (tests).
    #[cfg(test)]
    pub fn published_names(&self) -> Vec<String> {
        self.slots
            .with_published(|v| v.iter().map(|s| s.short_name.clone()).collect())
    }

    /// Test seam: publishes `slots` as they are.
    #[cfg(test)]
    pub fn publish_for_test(&self, slots: Vec<Arc<OutputSlot>>) {
        self.slots.publish(slots);
    }
}
