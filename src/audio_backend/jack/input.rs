//! The JACK input backend: a Recording track's source is a group of the server's capture
//! ports (one client's, in listing order), opened as a capture device on the output's clock
//! (`audio_input::device_capture`, `InputClock::output_clock`).
//!
//! Each open device is a [`DeviceFeed`]: our input ports linked to the source's ports, and the
//! producer behind them. The process callback feeds every published feed before the engine's
//! block, from the same cycle's port buffers, so a monitor adds no latency and takes on
//! different inputs are sample-aligned by construction. The feeds belong to the registry, not
//! the stream: a rebuild gives each a new set of ports on the new client (`attach`, then
//! `connect_all` once the stream is active, because pipewire-jack links only an active
//! client's ports).
//!
//! Lock order: `session`, then a feed's `ports`, then (open only) the device registry. The
//! process callback only ever `try_lock`s a feed's locks.

use std::ffi::CString;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::api::{
    self, jack_latency_range_t, JackApi, JackClient, JackPort, AUDIO_PORT_TYPE, LATENCY_CAPTURE,
    PORT_IS_INPUT, PORT_IS_OUTPUT, PORT_IS_PHYSICAL,
};
use super::client::{Client, ClientKind};
use super::ports::ListedPort;
use crate::audio_backend::{pulse_input, pulse_volume};
use crate::audio_input::{
    first_interface, AudioInputBackend, CaptureDevice, DeviceProducer, DeviceRegistry,
    InputCapture, InputPick, InputSource, InputSourceKind, SourceGain,
};
use crate::effects::MAX_BLOCK_FRAMES;
use crate::lock::LockIgnorePoison;
use crate::published::Published;

/// The most frames a device's producer cuts at once (a larger cycle is split, not allocated
/// for); also what its take budget scales with.
const DEVICE_BLOCK_FRAMES: usize = 1024;

/// How long an open waits for the server to know a new port before it gives up linking.
const OPEN_LINK_WAIT: Duration = Duration::from_secs(2);
/// The same for a restore after a rebuild: a source that went away must not stall the start.
const RESTORE_LINK_WAIT: Duration = Duration::from_millis(300);

// ---------------------------------------------------------------------
// Listing: pure rules over the server's port names
// ---------------------------------------------------------------------

/// One client's capture ports, in the server's listing order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceGroup {
    /// The part of the port names before the first `:`.
    pub client: Vec<u8>,
    pub ports: Vec<Vec<u8>>,
}

impl SourceGroup {
    /// The id a source row carries: the group's first port name as JACK gives it. A name that
    /// is not UTF-8 is lossy here, and the group is not bindable.
    fn id(&self) -> (String, bool) {
        match String::from_utf8(self.ports[0].clone()) {
            Ok(id) => (id, true),
            Err(_) => (String::from_utf8_lossy(&self.ports[0]).into_owned(), false),
        }
    }

    fn is_bindable(&self) -> bool {
        self.ports
            .iter()
            .chain(std::iter::once(&self.client))
            .all(|n| std::str::from_utf8(n).is_ok())
    }
}

/// The output ports of `listed` grouped by client, groups and ports in listing order.
pub fn group_sources(listed: &[ListedPort]) -> Vec<SourceGroup> {
    let mut groups: Vec<SourceGroup> = Vec::new();
    for (name, flags) in listed {
        if flags & PORT_IS_OUTPUT == 0 {
            continue;
        }
        let client = name.split(|b| *b == b':').next().unwrap_or_default();
        match groups.iter_mut().find(|g| g.client == client) {
            Some(group) => group.ports.push(name.clone()),
            None => groups.push(SourceGroup {
                client: client.to_vec(),
                ports: vec![name.clone()],
            }),
        }
    }
    groups
}

/// The source rows of `groups`. `own_client` is this app's client name: its output ports carry
/// what the app plays, so a source from them is a loopback of our own output (the feedback
/// warning). JACK does not say which client is the default sink's monitor, so only our own
/// ports are told apart; a loopback made by another client is not flagged.
pub fn sources_of(groups: &[SourceGroup], own_client: Option<&[u8]>) -> Vec<InputSource> {
    groups
        .iter()
        .map(|group| {
            let own = own_client == Some(group.client.as_slice());
            InputSource {
                id: group.id().0,
                display_name: String::from_utf8_lossy(&group.client).into_owned(),
                product_name: None,
                mic_port: None,
                card: None,
                port_description: None,
                channels: group.ports.len().min(255) as u8,
                // Our own client's ports are what the app plays: an internal output.
                kind: if own {
                    InputSourceKind::DesktopMonitor
                } else {
                    InputSourceKind::Interface
                },
                monitors_default_output: own,
            }
        })
        .collect()
}

/// The source ports `pick` binds: its group's ports, or why it cannot be opened.
pub fn resolve_pick(groups: &[SourceGroup], pick: &InputPick) -> Result<Vec<Vec<u8>>, String> {
    let group = groups
        .iter()
        .find(|g| g.id().0 == pick.source_id)
        .ok_or_else(|| {
            format!(
                "The JACK source \"{}\" is no longer on the server.",
                pick.source_id
            )
        })?;
    if !group.is_bindable() {
        return Err(format!(
            "The JACK source \"{}\" has a port name that is not valid UTF-8 and cannot be \
             used.",
            pick.source_id
        ));
    }
    if group.ports.len() != usize::from(pick.source_channels) {
        return Err(format!(
            "The JACK source \"{}\" now has {} ports, not {}.",
            pick.source_id,
            group.ports.len(),
            pick.source_channels
        ));
    }
    Ok(group.ports.clone())
}

// ---------------------------------------------------------------------
// The feed
// ---------------------------------------------------------------------

/// One of our input ports; valid while the session it was registered in is.
#[derive(Clone, Copy)]
struct PortPtr(JackPort);

// SAFETY: a JACK port handle may be used from any thread.
unsafe impl Send for PortPtr {}

/// What the process callback alone touches.
pub(super) struct FeedBody {
    producer: DeviceProducer,
    /// `channels * MAX_BLOCK_FRAMES` samples, never resized.
    scratch: Vec<f32>,
}

/// An open capture device: the producer, and our input ports that feed it.
pub struct DeviceFeed {
    pub(super) body: Mutex<FeedBody>,
    device: Arc<CaptureDevice>,
    source_ports: Vec<Vec<u8>>,
    /// The `in_<n>` numbers of this feed's ports, kept across rebuilds.
    numbers: Vec<u32>,
    /// Ours, on the current client; empty while there is none.
    ports: Mutex<Vec<PortPtr>>,
}

impl DeviceFeed {
    pub fn new(producer: DeviceProducer, source_ports: Vec<Vec<u8>>, numbers: Vec<u32>) -> Self {
        let device = producer.device().clone();
        let channels = source_ports.len();
        Self {
            body: Mutex::new(FeedBody {
                producer,
                scratch: vec![0.0; channels * MAX_BLOCK_FRAMES],
            }),
            device,
            source_ports,
            numbers,
            ports: Mutex::new(Vec::new()),
        }
    }

    /// The source is gone for good: every tap reads as disconnected and its take ends with the
    /// frames it has.
    fn mark_dead(&self) {
        self.device.mark_dead();
    }

    /// Whether every source port of the feed is among `groups`' ports.
    fn sources_listed(&self, groups: &[SourceGroup]) -> bool {
        self.source_ports
            .iter()
            .all(|p| groups.iter().any(|g| g.ports.contains(p)))
    }

    /// Test seam: gives the feed `ports` as if registered.
    #[cfg(test)]
    pub fn with_ports(self, ports: Vec<JackPort>) -> Self {
        *self.ports.lock_ignore_poison() = ports.into_iter().map(PortPtr).collect();
        self
    }
}

/// Feeds every device of `feeds` this cycle's `nframes` frames, `first_frame` being the
/// engine's frame at the start of the block. `buffer_of` is `jack_port_get_buffer`; `missed`
/// counts a feed that was busy (its next successful cycle fills the gap with silence). No
/// allocation, no blocking lock.
pub fn feed_cycle(
    feeds: &[Arc<DeviceFeed>],
    nframes: usize,
    first_frame: u64,
    buffer_of: &dyn Fn(JackPort) -> *const f32,
    missed: &dyn Fn(),
) {
    if nframes > MAX_BLOCK_FRAMES {
        return;
    }
    for feed in feeds {
        let (Ok(mut body), Ok(ports)) = (
            feed.body.try_lock_ignore_poison(),
            feed.ports.try_lock_ignore_poison(),
        ) else {
            missed();
            continue;
        };
        let channels = ports.len();
        if channels == 0 {
            continue;
        }
        let FeedBody { producer, scratch } = &mut *body;
        let scratch = &mut scratch[..nframes * channels];
        for (c, port) in ports.iter().enumerate() {
            let buffer = buffer_of(port.0);
            if buffer.is_null() {
                for frame in scratch.chunks_exact_mut(channels) {
                    frame[c] = 0.0;
                }
                continue;
            }
            // SAFETY: JACK guarantees `nframes` samples in a port's buffer for this cycle.
            let samples = unsafe { std::slice::from_raw_parts(buffer, nframes) };
            for (frame, sample) in scratch.chunks_exact_mut(channels).zip(samples) {
                frame[c] = *sample;
            }
        }
        producer.produce_on_output_clock(scratch, first_frame);
    }
}

// ---------------------------------------------------------------------
// Port registration (the same code at open and at a rebuild)
// ---------------------------------------------------------------------

/// Registers one input port per source channel of `feed` on `client`, replacing the ports of
/// a client that is gone. Any failure unregisters what it made.
pub fn register_feed_ports(
    api: &JackApi,
    client: JackClient,
    feed: &DeviceFeed,
) -> Result<(), String> {
    let mut ports = feed.ports.lock_ignore_poison();
    ports.clear();
    let kind = CString::new(AUDIO_PORT_TYPE).expect("no NUL");
    for number in &feed.numbers {
        let name = CString::new(format!("in_{number}")).expect("no NUL");
        // SAFETY: `client` is open; both strings outlive the call.
        let port = unsafe {
            (api.fns.port_register)(client, name.as_ptr(), kind.as_ptr(), PORT_IS_INPUT, 0)
        };
        if port.is_null() {
            unregister_all(api, client, &mut ports);
            return Err(format!("JACK: could not register port \"in_{number}\""));
        }
        ports.push(PortPtr(port));
    }
    Ok(())
}

/// Unregisters and forgets `ports`.
fn unregister_all(api: &JackApi, client: JackClient, ports: &mut Vec<PortPtr>) {
    for port in ports.drain(..) {
        // SAFETY: registered on `client`, which is open.
        unsafe { (api.fns.port_unregister)(client, port.0) };
    }
}

/// Links each source port of `feed` to our port for it; a refusal is retried until `wait`
/// has passed (the server must have seen the new port).
pub fn connect_feed_ports(
    api: &JackApi,
    client: JackClient,
    feed: &DeviceFeed,
    wait: Duration,
) -> Result<(), String> {
    let ports = feed.ports.lock_ignore_poison();
    for (source, port) in feed.source_ports.iter().zip(ports.iter()) {
        let ours = api::port_full_name(api, port.0);
        api::connect_with_wait(api, client, source, &ours, wait)?;
    }
    Ok(())
}

/// The capture latency of the feed's first port, when it can be read without waiting.
fn capture_latency(api: &JackApi, feed: &DeviceFeed) -> Option<u32> {
    let ports = feed.ports.try_lock_ignore_poison().ok()?;
    let first = ports.first()?;
    let mut range = jack_latency_range_t::default();
    // SAFETY: our own port on an open client, a valid out-pointer.
    unsafe { (api.fns.port_get_latency_range)(first.0, LATENCY_CAPTURE, &mut range) };
    Some(range.max)
}

// ---------------------------------------------------------------------
// The shared state
// ---------------------------------------------------------------------

/// The stream whose client the feeds' ports live on.
#[derive(Clone, Copy)]
struct Session {
    api: &'static JackApi,
    client: JackClient,
    rate: u32,
}

// SAFETY: the client handle is used under the `session` lock, and only while the stream that
// attached it is alive (`detach` runs before the client closes).
unsafe impl Send for Session {}

/// What the backend, the stream and its callbacks share. Lives as long as the backend.
pub struct JackInputs {
    pub(super) feeds: Published<Vec<Arc<DeviceFeed>>>,
    devices: DeviceRegistry,
    session: Mutex<Option<Session>>,
    /// Ports came or went on the server since the GUI last listed.
    sources_changed: AtomicBool,
    next_number: AtomicU32,
}

impl JackInputs {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            feeds: Published::new(Vec::new()),
            devices: DeviceRegistry::default(),
            session: Mutex::new(None),
            sources_changed: AtomicBool::new(false),
            next_number: AtomicU32::new(1),
        })
    }

    /// Process callback: the port registration callback ran.
    pub fn note_ports_changed(&self) {
        self.sources_changed.store(true, Ordering::Relaxed);
    }

    /// Process callback, before the engine's block: feeds every published device.
    pub fn feed(
        &self,
        nframes: usize,
        first_frame: u64,
        buffer_of: &dyn Fn(JackPort) -> *const f32,
        missed: &dyn Fn(),
    ) {
        self.feeds.refresh();
        if let Some(feeds) = self.feeds.current() {
            feed_cycle(&feeds, nframes, first_frame, buffer_of, missed);
        }
    }

    /// Latency callback in capture mode: every device takes its first port's range.
    pub fn refresh_latencies(&self, api: &JackApi) {
        self.feeds.with_published(|feeds| {
            for feed in feeds {
                if let Some(frames) = capture_latency(api, feed) {
                    feed.device.set_output_clock_latency(frames);
                }
            }
        });
    }

    /// A new stream's client exists (not yet active): every live device gets its ports on it.
    pub fn attach(&self, api: &'static JackApi, client: JackClient, rate: u32) {
        let mut session = self.session.lock_ignore_poison();
        *session = Some(Session { api, client, rate });
        self.feeds.collect_retired();
        let feeds = self.feeds.with_published(Vec::clone);
        for feed in &feeds {
            if let Err(e) = register_feed_ports(api, client, feed) {
                eprintln!("{e}");
            }
        }
    }

    /// The stream's client is active: links every device's ports to its source.
    pub fn connect_all(&self) {
        let session = self.session.lock_ignore_poison();
        let Some(s) = *session else {
            return;
        };
        for feed in self.feeds.with_published(Vec::clone) {
            if let Err(e) = connect_feed_ports(s.api, s.client, &feed, RESTORE_LINK_WAIT) {
                eprintln!("{e}");
            }
        }
    }

    /// The stream is going away (its callbacks have stopped, its client is not yet closed):
    /// the ports die with it, so none is kept. A plain rebuild leaves the devices alive (the
    /// next stream registers their ports again, the gap is silence); `server_gone` is the
    /// server's shutdown, after which no source exists any more.
    pub fn detach(&self, client: JackClient, server_gone: bool) {
        let mut session = self.session.lock_ignore_poison();
        if session.is_none_or(|s| s.client != client) {
            return;
        }
        *session = None;
        for feed in self.feeds.with_published(Vec::clone) {
            feed.ports.lock_ignore_poison().clear();
        }
        if server_gone {
            self.mark_all_dead();
        }
    }

    fn mark_all_dead(&self) {
        for feed in self.feeds.with_published(Vec::clone) {
            feed.mark_dead();
        }
    }

    /// Ports came or went: a device whose source port is not among `groups` is dead, and its
    /// take ends with the frames it has.
    pub fn retire_missing(&self, groups: &[SourceGroup]) {
        for feed in self.feeds.with_published(Vec::clone) {
            if !feed.sources_listed(groups) {
                feed.mark_dead();
            }
        }
    }

    /// The capture sources of the server and this app's own client name, through the stream's
    /// client or a short-lived one; `None` when no server answers.
    fn groups(&self) -> Option<(Vec<SourceGroup>, Option<Vec<u8>>)> {
        let session = self.session.lock_ignore_poison();
        match *session {
            Some(s) => Some((list_groups(s.api, s.client), own_name(s.api, s.client))),
            None => {
                let client = Client::open(ClientKind::Probe).ok()?;
                Some((
                    list_groups(client.api(), client.handle()),
                    own_name(client.api(), client.handle()),
                ))
            }
        }
    }
}

/// The name the server gave `client`.
fn own_name(api: &JackApi, client: JackClient) -> Option<Vec<u8>> {
    // SAFETY: `client` is open; the string belongs to it.
    let own = unsafe { (api.fns.get_client_name)(client) };
    // SAFETY: NUL-terminated, copied at once.
    (!own.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(own) }.to_bytes().to_vec())
}

/// The physical capture ports of the server plus this client's own output ports (so a
/// software loopback is possible), grouped.
fn list_groups(api: &JackApi, client: JackClient) -> Vec<SourceGroup> {
    let mut listed = api::port_list(api, client, PORT_IS_OUTPUT | PORT_IS_PHYSICAL);
    if let Some(mut prefix) = own_name(api, client) {
        prefix.push(b':');
        for (name, flags) in api::port_list(api, client, PORT_IS_OUTPUT) {
            if name.starts_with(&prefix) && !listed.iter().any(|(n, _)| *n == name) {
                listed.push((name, flags));
            }
        }
    }
    group_sources(&listed)
}

// ---------------------------------------------------------------------
// The backend
// ---------------------------------------------------------------------

/// JACK's capture ports as a [`AudioInputBackend`].
pub struct JackInputBackend {
    inputs: Arc<JackInputs>,
}

impl JackInputBackend {
    pub fn new(inputs: Arc<JackInputs>) -> Self {
        Self { inputs }
    }
}

impl Drop for JackInputBackend {
    fn drop(&mut self) {
        // The registry is torn down: nothing will feed these devices again.
        self.inputs.mark_all_dead();
    }
}

impl AudioInputBackend for JackInputBackend {
    fn list_sources(&self) -> Vec<InputSource> {
        self.inputs.feeds.collect_retired();
        let Some((groups, own)) = self.inputs.groups() else {
            return Vec::new();
        };
        // Every listing after a port registration also settles which devices lost their source.
        self.inputs.retire_missing(&groups);
        sources_of(&groups, own.as_deref())
    }

    /// JACK has no default input: PipeWire names a device's client by its Pulse description,
    /// so the sound server's default is found by that.
    fn default_source(&self) -> Option<InputSource> {
        let sources = self.list_sources();
        let system = pulse_input::default_source();
        let same = |s: &&InputSource| {
            system
                .as_ref()
                .is_some_and(|d| d.display_name == s.display_name)
        };
        let found = sources.iter().find(same).cloned();
        found.or_else(|| first_interface(sources))
    }

    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        let inputs = &self.inputs;
        let session = inputs.session.lock_ignore_poison();
        let Some(s) = *session else {
            return Err("JACK is not running; no input can be opened.".to_string());
        };
        if output_rate != s.rate {
            return Err(format!(
                "JACK runs at {} Hz; an input at {output_rate} Hz cannot be opened.",
                s.rate
            ));
        }
        let sources = resolve_pick(&list_groups(s.api, s.client), pick)?;
        inputs.feeds.collect_retired();
        let mut open = |producer: DeviceProducer| -> Result<Box<dyn Send + Sync>, String> {
            let first = inputs
                .next_number
                .fetch_add(sources.len() as u32, Ordering::Relaxed);
            let numbers = (first..first + sources.len() as u32).collect();
            let feed = Arc::new(DeviceFeed::new(producer, sources.clone(), numbers));
            register_feed_ports(s.api, s.client, &feed)?;
            if let Err(e) = connect_feed_ports(s.api, s.client, &feed, OPEN_LINK_WAIT) {
                unregister_all(s.api, s.client, &mut feed.ports.lock_ignore_poison());
                return Err(e);
            }
            if let Some(frames) = capture_latency(s.api, &feed) {
                feed.device.set_output_clock_latency(frames);
            }
            inputs.feeds.edit(|feeds| feeds.push(feed.clone()));
            Ok(Box::new(FeedRunner {
                inputs: inputs.clone(),
                feed,
            }))
        };
        inputs
            .devices
            .tap_on_output_clock(pick, output_rate, DEVICE_BLOCK_FRAMES, 0, &mut open)
    }

    fn sources_changed(&self) -> bool {
        self.inputs.sources_changed.swap(false, Ordering::Relaxed)
    }

    fn gain(&self, source_id: &str) -> Result<SourceGain, String> {
        pulse_source_of(source_id).and_then(|name| pulse_volume::source_gain(&name))
    }

    fn set_gain(&self, source_id: &str, db: f32) -> Result<(), String> {
        pulse_source_of(source_id).and_then(|name| pulse_volume::set_source_gain(&name, db))
    }
}

/// The Pulse source behind a JACK source id: PipeWire names the JACK client of a device by the
/// Pulse source's description, so the client part of the port name finds it. Our own
/// loopback client has no such source and so no gain.
fn pulse_source_of(source_id: &str) -> Result<String, String> {
    let client = source_id.split(':').next().unwrap_or(source_id);
    pulse_volume::pulse_source_name_for_description(client)
        .ok_or_else(|| format!("\"{client}\" has no system input volume"))
}

/// Keeps a device's feed published; dropped with the device's last tap, it takes the feed out
/// of the list and gives its ports back.
struct FeedRunner {
    inputs: Arc<JackInputs>,
    feed: Arc<DeviceFeed>,
}

impl Drop for FeedRunner {
    fn drop(&mut self) {
        let feed = &self.feed;
        self.inputs
            .feeds
            .edit(|feeds| feeds.retain(|f| !Arc::ptr_eq(f, feed)));
        let session = self.inputs.session.lock_ignore_poison();
        // Waits out a cycle that still feeds from the old list (it only `try_lock`s): once the
        // ports are gone from the feed, that cycle skips it.
        let mut ports = feed.ports.lock_ignore_poison();
        if let Some(s) = *session {
            unregister_all(s.api, s.client, &mut ports);
        } else {
            ports.clear();
        }
    }
}
