//! `LinkState`: Ableton Link in the session: whether it is on, how a session is made (a test
//! hands in a fake), and what the per-frame poll remembers between frames.

use crate::link_sync::{Link, LinkError, LinkSession};

/// Makes a session at a tempo; production creates the real `Link`.
pub(crate) type SessionFactory = Box<dyn Fn(f64) -> Result<Box<dyn LinkSession>, LinkError>>;

pub(crate) struct LinkState {
    pub(crate) on: bool,
    pub(crate) factory: SessionFactory,
    /// Link was switched off and the callback has not yet let go of the session: the poll keeps
    /// collecting until it has.
    pub(crate) disabling: bool,
    /// The newest block serial seen and the `ui_time` it was first seen at: a serial that stands
    /// still means no callback runs, and the GUI commits the requests itself.
    pub(crate) seen_serial: u64,
    pub(crate) seen_at: f64,
    /// The dropped-stamp count last logged, and when.
    pub(crate) logged_dropped: u64,
    pub(crate) logged_at: f64,
}

impl LinkState {
    pub(crate) fn new() -> Self {
        Self {
            on: false,
            factory: Box::new(|bpm| Link::new(bpm).map(|l| Box::new(l) as Box<dyn LinkSession>)),
            disabling: false,
            seen_serial: 0,
            seen_at: 0.0,
            logged_dropped: 0,
            logged_at: f64::NEG_INFINITY,
        }
    }
}
