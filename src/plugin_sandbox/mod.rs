//! Crash-isolated plugin hosting (`docs/plugin-hosting.md`, sandbox): an effect the user's
//! pref sends out of process runs in a host child of its own, which processes each call's
//! frames from a shared block (`wire.rs`) one pipeline delay later (`proxy.rs`), with the
//! parameter values going in and the plugin's own edits coming back through the same block
//! (`gui.rs` is the app's main-thread half). Loading and saving go over a socket as small
//! messages (`link.rs`). Instruments, the plugin's own window and failure handling come in
//! later units.
//!
//! The child is our own binary started with `SLIMPHONIC_PLUGIN_HOST=<json>` and dispatched
//! from `main` beside the other child modes. Its fd 0 is a socket that delivers the shared
//! memory, carries the requests and, closing, tells it to leave.

mod child;
mod gui;
mod link;
mod proxy;
pub(crate) mod wire;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod param_tests;
#[cfg(test)]
mod proxy_tests;
#[cfg(test)]
mod tests;

use crate::effects::Effect;
use crate::platform::shm::SharedMemory;
use crate::plugin_prefs::PluginPrefs;
use crate::plugin_source::{Instantiated, PluginSource, SavedPluginState};
use crate::web_catalog::tools::{self, PluginHostChild};
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wire::Wire;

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
    /// In a child process of its own, behind `proxy::SandboxedEffect`.
    Sandboxed,
}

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
    let bundled =
        policy == Policy::Normal && crate::clap_host::is_bundled_plugin_path(source.path());
    let wanted = source.key().is_some_and(|key| prefs.sandboxed(&key));
    if wanted && !bundled {
        Hosting::Sandboxed
    } else {
        Hosting::InProcess
    }
}

/// Loads `source` as an effect where `hosting` says: `PluginSource::instantiate_effect`
/// in-process, else in a host child, its output `stream_block` frames late (the stream's block
/// size; `None` before a stream has one).
pub(crate) fn instantiate_effect(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    hosting: Hosting,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Effect>>, String> {
    match hosting {
        Hosting::InProcess => source.instantiate_effect(display_name, sample_rate, state),
        Hosting::Sandboxed => {
            proxy::instantiate_effect(source, display_name, sample_rate, state, stream_block)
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
}

impl Host {
    /// Creates the block, starts a child and returns once it has mapped the block.
    pub(crate) fn start() -> std::io::Result<Self> {
        let memory = SharedMemory::create(Wire::BYTES)?;
        let config = serde_json::json!({
            "parent": std::process::id(),
            "memory_len": memory.len(),
        })
        .to_string();
        let exe = crate::platform::process::own_executable()?;
        let mut child =
            tools::spawn_plugin_host(&exe, &host_args(), (HOST_ENV, &config), memory.fd())?;
        child.channel.set_read_timeout(Some(READY_TIMEOUT))?;
        child.channel.read_exact(&mut [0u8])?;
        Ok(Self {
            child,
            wire: Arc::new(Wire::new(memory)?),
            last_request: 0,
        })
    }

    /// Sends `request` and waits up to `timeout` for the child's reply. A reply to an earlier
    /// request that gave up is read past.
    fn request(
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
        }
    }

    #[cfg_attr(not(test), allow(dead_code))] // the failure handling reads it (unit U3a)
    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    /// The exit status once the child is gone (reaped).
    #[cfg_attr(not(test), allow(dead_code))] // the failure handling polls it (unit U3a)
    pub(crate) fn exited(&mut self) -> Option<std::process::ExitStatus> {
        self.child.exited()
    }

    /// Ends the child at once.
    #[cfg_attr(not(test), allow(dead_code))] // the hang kill (unit U3a)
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
