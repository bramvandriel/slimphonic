//! Crash-isolated plugin hosting, first piece: the child process, the shared block and the
//! job loop with an echo in place of a plugin. The benchmark (`bench.rs`) measures what the
//! pipeline costs before anything is built on it; the proxy, the plugin hosting and the
//! failure handling come in later units.
//!
//! The child is our own binary started with `SLIMPHONIC_PLUGIN_HOST=<json>` and dispatched
//! from `main` beside the other child modes. Its fd 0 is a socket that delivers the shared
//! memory and, closing, tells it to leave.

mod child;
pub(crate) mod wire;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;

use crate::platform::shm::SharedMemory;
use crate::web_catalog::tools::{self, PluginHostChild};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use wire::Wire;

/// The variable that makes a process the host child; its value is the config JSON.
pub(crate) const HOST_ENV: &str = "SLIMPHONIC_PLUGIN_HOST";

/// How long a child gets to map the block and answer.
const READY_TIMEOUT: Duration = Duration::from_secs(5);

/// `Some(exit code)` when this process is a plugin host child: it has run its whole life and
/// `main` exits with the code. `None` for a normal start.
pub(crate) fn child_mode_entry() -> Option<i32> {
    let text = std::env::var_os(HOST_ENV).filter(|v| !v.is_empty())?;
    let config = serde_json::from_str(&text.to_string_lossy()).unwrap_or_default();
    Some(child::run(&config))
}

/// A running host child and the block shared with it.
#[cfg_attr(not(test), allow(dead_code))] // the proxy holds one per sandboxed plugin (unit U2a)
pub(crate) struct Host {
    // The child first: dropping it kills and reaps before the mapping goes.
    child: PluginHostChild,
    pub wire: Arc<Wire>,
}

#[cfg_attr(not(test), allow(dead_code))]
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
        })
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
