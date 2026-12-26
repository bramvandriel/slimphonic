//! Crash-isolated plugin hosting (`docs/plugin-hosting.md`, sandbox): an effect or an
//! instrument the user's pref sends out of process runs in a host child of its own, which
//! processes each call's frames from a shared block (`wire.rs`) one pipeline delay later
//! (`proxy.rs`), with the parameter values and notes going in and the plugin's own edits and
//! notes coming back through the same block (`gui.rs` is the app's main-thread half). Loading
//! and saving go over a socket as small messages (`link.rs`). Once a second the main-thread half
//! looks at the child: a dead one, or one that stopped finishing work and is killed, marks the
//! block dead and the slot plays its input (an instrument is silent) until the user restarts it
//! (`Host::check`). The plugin's own window lives in the child too, parented into the
//! companion window the app's wrapper keeps (`gui.rs`).
//!
//! The child is our own binary started with `SLIMPHONIC_PLUGIN_HOST=<json>` and dispatched
//! from `main` beside the other child modes. Its fd 0 is a socket that delivers the shared
//! memory, carries the requests and, closing, tells it to leave.

mod child;
mod gui;
mod link;
mod proxy;
pub(crate) mod wire;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod bench;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod crash_protection_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod engine_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
pub(crate) mod failure_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod frame_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod gui_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod instrument_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod midi_effect_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod param_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod proxy_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod sync_tests;
#[cfg(all(test, any(target_os = "linux", windows)))]
pub(crate) mod tests;

use crate::audio::AudioBuffer;
use crate::clap_host::ClapNoteNameEntry;
use crate::effects::{Effect, EffectRole};
use crate::instrument::Instrument;
use crate::platform::shm::SharedMemory;
use crate::plugin_gui::PluginFailure;
use crate::plugin_prefs::PluginPrefs;
use crate::plugin_source::{Instantiated, PluginSource, SavedPluginState};
use crate::web_catalog::tools::{self, PluginHostChild};
use eframe::egui;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wire::Wire;

#[cfg(all(test, any(target_os = "linux", windows)))]
pub(crate) use failure_tests::Rig;
#[cfg(test)]
pub(crate) use gui::SandboxedGui;

/// The variable that makes a process the host child; its value is the config JSON.
pub(crate) const HOST_ENV: &str = "SLIMPHONIC_PLUGIN_HOST";

/// How long a child gets to map the block and answer.
const READY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a request the GUI waits on (a save, the controls) may take before it gives its
/// fallback answer, how long a flush with no stream waits for the child, and how long a block
/// with no deadline (a render) waits for its frames before the render fails.
const SYNC_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the main-thread half looks at the child (`Host::check`). A child that finishes no
/// job for two checks in a row with work pending is killed: within two to three of these.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// The least time between two pings to a child that is not responding (`Host::poll`).
const PING_INTERVAL: Duration = Duration::from_secs(1);

/// `Some(exit code)` when this process is a plugin host child: it has run its whole life and
/// `main` exits with the code. `None` for a normal start.
pub(crate) fn child_mode_entry() -> Option<i32> {
    let text = std::env::var_os(HOST_ENV).filter(|v| !v.is_empty())?;
    let config = serde_json::from_str(&text.to_string_lossy()).unwrap_or_default();
    Some(child::run(&config))
}

/// Where a plugin runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hosting {
    InProcess,
    /// In a child process of its own, behind `proxy::SandboxedEffect` or
    /// `proxy::SandboxedInstrument`.
    Sandboxed,
}

/// Whether this system has the host child: elsewhere every plugin runs in-process whatever the
/// pref says, and the Generic tab offers no checkbox.
pub(crate) const AVAILABLE: bool = cfg!(any(target_os = "linux", windows));

/// How `hosting_for` reads the world: tests force what the user's pref and the bundled rule
/// would never allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    Normal,
    /// Tests: a bundled plugin is sandboxed too, so the child path can be tried on the
    /// plugins that are always at hand.
    #[cfg_attr(not(test), allow(dead_code))]
    IncludeBundled,
}

/// Where `source` runs: the user's pref decides, except for a bundled plugin, which is ours
/// and always in-process. LADSPA has no `PluginKey` to hold a pref under and stays in-process.
pub(crate) fn hosting_for(source: &PluginSource, prefs: &PluginPrefs, policy: Policy) -> Hosting {
    if !AVAILABLE {
        return Hosting::InProcess;
    }
    let bundled =
        policy == Policy::Normal && crate::clap_host::is_bundled_plugin_path(source.path());
    let wanted = source.key().is_some_and(|key| prefs.sandboxed(&key));
    if wanted && !bundled {
        Hosting::Sandboxed
    } else {
        Hosting::InProcess
    }
}

/// Loads `source` as an effect in `role` where `hosting` says:
/// `PluginSource::instantiate_effect` in-process, else in a host child, its output
/// `stream_block` frames late (the stream's block size; `None` before a stream has one).
pub(crate) fn instantiate_effect(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    role: EffectRole,
    hosting: Hosting,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Effect>>, String> {
    match hosting {
        Hosting::InProcess => source.instantiate_effect(display_name, sample_rate, state, role),
        Hosting::Sandboxed => {
            proxy::instantiate_effect(source, display_name, sample_rate, state, role, stream_block)
        }
    }
}

/// `instantiate_effect` for an instrument. `sample` (the bundled Sampler's, which is never
/// sandboxed outside tests) is not forwarded to a child.
pub(crate) fn instantiate_instrument(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    sample: Option<&AudioBuffer>,
    hosting: Hosting,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Instrument>>, String> {
    match hosting {
        Hosting::InProcess => {
            source.instantiate_instrument(display_name, sample_rate, state, sample)
        }
        Hosting::Sandboxed => {
            proxy::instantiate_instrument(source, display_name, sample_rate, state, stream_block)
        }
    }
}

/// A running host child and the block shared with it.
pub(crate) struct Host {
    // The child first: dropping it kills and reaps before the mapping goes.
    child: PluginHostChild,
    pub wire: Arc<Wire>,
    /// The last request's number (`request`).
    last_request: u64,
    watch: Watch,
    /// A request went unanswered for its whole timeout: the child's main thread is busy (a
    /// plugin stuck in its own code). Until the child answers a ping (`poll`) each request
    /// gives its fallback at once, without asking. Never a reason to kill the child: its audio
    /// thread may be fine, and the user's Reload plugin is the kill.
    unresponsive: bool,
    /// The ping out and not answered yet, and when the last one went.
    ping: Option<u64>,
    pinged_at: Instant,
    /// What the child sent unasked, until the app takes it.
    pub unasked: Unasked,
}

/// What a child sends without being asked, kept until the app takes it.
#[derive(Default)]
pub(crate) struct Unasked {
    /// The plugin's note names changed.
    pub note_names: Option<Vec<ClapNoteNameEntry>>,
    /// The plugin asked for this size of its window.
    pub gui_resize: Option<(u32, u32)>,
    /// The plugin closed its window.
    pub gui_closed: bool,
    /// The keys pressed in the child's own window that are the DAW's.
    pub gui_keys: crate::embedded_gui::RoutedKeys,
    /// The plugin marked its state changed.
    pub state_dirty: bool,
}

/// What `Host::check` saw last.
struct Watch {
    /// When it last looked (monotonic), or a request last ended.
    at: Instant,
    /// The child's `done_seq` then.
    done_seq: u64,
    /// The checks in a row that found work pending and `done_seq` where it was.
    stuck: u32,
}

impl Watch {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            done_seq: 0,
            stuck: 0,
        }
    }
}

/// Whether a failed read or write says the link itself is broken. A socket read past its
/// timeout reports `WouldBlock` on Linux; `InvalidInput` is a message that never reached the
/// socket, which says nothing about the child.
fn breaks_link(kind: std::io::ErrorKind) -> bool {
    !matches!(
        kind,
        std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::InvalidInput
    )
}

impl Host {
    /// Creates the block, starts a child and returns once it has mapped the block.
    pub(crate) fn start() -> std::io::Result<Self> {
        let wire = Wire::new(SharedMemory::create(Wire::BYTES)?)?;
        let config = serde_json::json!({
            "parent": std::process::id(),
            "memory_len": Wire::BYTES,
        })
        .to_string();
        let exe = crate::platform::process::own_executable()?;
        let mut child = tools::spawn_plugin_host(&exe, &host_args(), (HOST_ENV, &config), &wire)?;
        child.channel.set_read_timeout(Some(READY_TIMEOUT))?;
        child.channel.read_exact(&mut [0u8])?;
        Ok(Self {
            child,
            wire: Arc::new(wire),
            last_request: 0,
            watch: Watch::new(),
            unresponsive: false,
            ping: None,
            pinged_at: Instant::now(),
            unasked: Unasked::default(),
        })
    }

    /// Once `CHECK_INTERVAL` has passed: whether the child died (`Crashed`), or has had jobs
    /// pending without finishing one for two checks in a row and is killed now
    /// (`StoppedResponding`); jobs, not frames, since a skipped slot's parameter jobs carry
    /// none. Either way the block is marked dead, so the audio half stops posting and nothing
    /// waits for the child any more. Main thread, once per frame.
    pub(crate) fn check(&mut self) -> Option<PluginFailure> {
        let now = Instant::now();
        if now < self.watch.at + CHECK_INTERVAL {
            return None;
        }
        self.watch.at = now;
        let failure = if self.exited().is_some() {
            Some(PluginFailure::Crashed)
        } else {
            let done_seq = self.wire.done_seq();
            let stuck = self.wire.posted() > done_seq && done_seq == self.watch.done_seq;
            self.watch.stuck = if stuck { self.watch.stuck + 1 } else { 0 };
            self.watch.done_seq = done_seq;
            (self.watch.stuck >= 2).then(|| {
                self.kill();
                PluginFailure::StoppedResponding
            })
        };
        if failure.is_some() {
            self.wire.mark_dead();
        }
        failure
    }

    /// Sends `request` and waits up to `timeout` for the child's reply. A reply to an earlier
    /// request that gave up is read past. One not back in time makes the child unresponsive:
    /// from then on this answers at once, with an error, until `poll` hears from it.
    fn request(
        &mut self,
        request: &link::Request,
        timeout: Duration,
    ) -> std::io::Result<link::Reply> {
        if self.unresponsive {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let reply = self.exchange(request, timeout);
        match reply.as_ref().err().map(|e| e.kind()) {
            Some(std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                self.unresponsive = true;
                self.pinged_at = Instant::now();
            }
            Some(kind) if breaks_link(kind) => self.fail_link(),
            _ => {}
        }
        // The child may have held its jobs for the request (a render switch, a save): the hang
        // check starts over after it.
        self.watch = Watch::new();
        reply
    }

    /// The link is broken or undecodable: the child can no longer be talked to. Only a child
    /// still ours is killed (a reaped one's pid may be reused); `check` reports the crash
    /// once the kill lands.
    fn fail_link(&mut self) {
        if self.exited().is_none() {
            self.kill();
            self.wire.mark_dead();
        }
    }

    /// Main thread, once per frame: takes, without waiting, what the child sent that no
    /// request waited for (note names it sends unasked, a reply that came after its request
    /// gave up, a ping's answer), and pings a child that is not responding: one ping out at a
    /// time, at most one a `PING_INTERVAL`.
    pub(crate) fn poll(&mut self) {
        while self
            .child
            .channel
            .wait_readable(Duration::ZERO)
            .unwrap_or(false)
        {
            // A message is written whole: once it starts arriving the rest follows.
            if self
                .child
                .channel
                .set_read_timeout(Some(SYNC_TIMEOUT))
                .is_err()
            {
                break;
            }
            match link::recv(&mut self.child.channel) {
                Ok((id, reply)) => self.received(id, reply),
                Err(e) => {
                    // A stalled read is not a failure; a bad frame has eaten its header, so
                    // the stream cannot be trusted again.
                    if breaks_link(e.kind()) {
                        self.fail_link();
                    }
                    break;
                }
            }
        }
        if self.unresponsive
            && self.ping.is_none()
            && self.pinged_at.elapsed() >= PING_INTERVAL
            && self.tell(&link::Request::Ping).unwrap_or(false)
        {
            self.ping = Some(self.last_request);
            self.pinged_at = Instant::now();
        }
    }

    /// Whether a request went unanswered and the child has not answered a ping since.
    pub(crate) fn not_responding(&self) -> bool {
        self.unresponsive
    }

    /// A message that is not the reply a request waits for.
    fn received(&mut self, id: u64, reply: link::Reply) {
        match reply {
            link::Reply::NoteNames(names) if id == link::UNASKED => {
                self.unasked.note_names = Some(names);
            }
            link::Reply::GuiResize(width, height) if id == link::UNASKED => {
                self.unasked.gui_resize = Some((width, height));
            }
            link::Reply::GuiClosed if id == link::UNASKED => self.unasked.gui_closed = true,
            link::Reply::GuiKey { transport, notes } if id == link::UNASKED => {
                let keys = &mut self.unasked.gui_keys;
                keys.transport |= transport;
                let notes = notes.iter();
                keys.notes.extend(
                    notes.filter_map(|(key, down)| Some((egui::Key::from_name(key)?, *down))),
                );
            }
            link::Reply::StateDirty if id == link::UNASKED => self.unasked.state_dirty = true,
            link::Reply::Pong if self.ping == Some(id) => {
                self.ping = None;
                self.unresponsive = false;
            }
            // A reply that came after its request gave up.
            _ => {}
        }
    }

    /// Sends `request`, one the child does not answer (`TrackInfo`), unless the socket is full
    /// of messages the child's main thread has not read yet (it is busy): then `Ok(false)`,
    /// nothing sent and nothing waited for.
    ///
    /// Known, accepted (2026-11-13): a Show/Hide dropped here is not sent. `SandboxedGui` keeps
    /// its state unchanged and the wrapper's every-frame call tries again, so it is lost only if
    /// the window's state moved on first, and the next change sends a fresh one. A lost hide is
    /// invisible where the plugin's window sits inside the hidden companion window; the child's
    /// own window (Windows) stays on screen until then.
    fn tell(&mut self, request: &link::Request) -> std::io::Result<bool> {
        if !self.child.channel.writable()? {
            return Ok(false);
        }
        self.last_request += 1;
        link::send(&mut self.child.channel, &(self.last_request, request))?;
        Ok(true)
    }

    /// The messages sent to the child so far.
    #[cfg(test)]
    pub(crate) fn messages_sent(&self) -> u64 {
        self.last_request
    }

    fn exchange(
        &mut self,
        request: &link::Request,
        timeout: Duration,
    ) -> std::io::Result<link::Reply> {
        self.last_request += 1;
        let id = self.last_request;
        let until = Instant::now() + timeout;
        link::send(&mut self.child.channel, &(id, request))?;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.child.channel.set_read_timeout(Some(left))?;
            let (answered, reply): (u64, link::Reply) = link::recv(&mut self.child.channel)?;
            if answered == id {
                return Ok(reply);
            }
            self.received(answered, reply);
        }
    }

    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// The exit status once the child is gone (reaped).
    pub(crate) fn exited(&mut self) -> Option<std::process::ExitStatus> {
        self.child.exited()
    }

    /// Ends the child at once.
    pub(crate) fn kill(&self) {
        crate::platform::process::kill(self.child.id());
    }
}

/// A test binary re-run as a child has to be pointed at the test that is the child's entry.
fn host_args() -> Vec<&'static str> {
    if cfg!(test) {
        vec![
            "--exact",
            "plugin_sandbox::tests::host_child_entry",
            "--nocapture",
            "--test-threads=1",
        ]
    } else {
        Vec::new()
    }
}
