//! `LinkState`: Ableton Link in the session: whether it is on, how a session is made (a test
//! hands in a fake), and what the per-frame poll remembers between frames.

use crate::link_sync::{AppliedAlign, Link, LinkError, LinkSession};

/// Makes a session at a tempo; production creates the real `Link`.
pub(crate) type SessionFactory = Box<dyn Fn(f64) -> Result<Box<dyn LinkSession>, LinkError>>;

pub(crate) struct LinkState {
    pub(crate) on: bool,
    /// `ui_time` since when Link is on without a peer (the tooltip's hint after 10 s).
    pub(crate) alone_since: Option<f64>,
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
    /// The newest `request_align` made; the lock compares only once a stamp carries it.
    pub(crate) align_seq: u64,
    /// The reference pair of the applied align the lock measures against.
    pub(crate) refs: Option<AlignRefs>,
    /// An align was just sent: the first comparison with peers wraps to half a quantum, so our
    /// bars land on the session's with one re-anchor.
    pub(crate) wide_next: bool,
    /// A quantized launch Play has asked for and the song has not yet started on.
    pub(crate) launch: Option<Launch>,
    /// The launch's own start is under way: `begin_playing` aligns every other start.
    pub(crate) own_start: bool,
    /// Start Stop Sync as the user wants it (saved), and as the session has it: the poll
    /// applies the difference through the owner claim, one try a frame.
    pub(crate) start_stop_sync: bool,
    pub(crate) sync_applied: bool,
    /// The session's play state the last time nothing of ours was in flight: a stamp that
    /// differs is a peer's start or stop. `None` until a reading after the option was applied.
    pub(crate) seen_playing: Option<bool>,
    /// Our clock when the option was applied: only a reading made after it sets the baseline.
    pub(crate) baseline_after_ns: u64,
    /// A play state we announced and the request epoch that carries it: the stamps before that
    /// epoch is applied say nothing about peers.
    pub(crate) announced: Option<(u64, bool)>,
}

/// Play with peers: the song waits for the session's bar (`SlimphonicApp::start_link_launch`).
#[derive(Clone, Copy)]
pub(crate) struct Launch {
    /// The `request_launch` number the answering reading carries.
    pub(crate) seq: u64,
    /// The start position, the beat Link is asked to put on its timeline.
    pub(crate) beat: f32,
    /// `now_ns` when Play was pressed.
    pub(crate) posted_ns: u64,
    /// The engine's count of starts then: a later one is this launch's start.
    pub(crate) starts_base: u64,
    /// Whole bars the song's start was moved later because its instant was already too close
    /// (Link's beat at the start is the position plus that many quanta).
    pub(crate) bars_late: u32,
    /// Our clock's instant of the first frame, once the reading arrived.
    pub(crate) at_ns: Option<u64>,
    /// This launch told the session the song plays (Start Stop Sync): a cancel tells it stops.
    pub(crate) announced: bool,
}

/// A Link beat and the beats we had played at the same heard instant: their differences from
/// later readings are the phase error (`SlimphonicApp::steer_link`).
#[derive(Clone, Copy)]
pub(crate) struct AlignRefs {
    /// The align as published: a number can come with a newer pair (a request posted while a
    /// tick ran), so the whole value says whether these refs are still the latest.
    pub(crate) applied: AppliedAlign,
    pub(crate) link_beat: f64,
    pub(crate) played_beats: f64,
}

impl LinkState {
    pub(crate) fn new() -> Self {
        Self {
            on: false,
            alone_since: None,
            factory: Box::new(|bpm| Link::new(bpm).map(|l| Box::new(l) as Box<dyn LinkSession>)),
            disabling: false,
            seen_serial: 0,
            seen_at: 0.0,
            logged_dropped: 0,
            logged_at: f64::NEG_INFINITY,
            align_seq: 0,
            refs: None,
            wide_next: false,
            launch: None,
            own_start: false,
            start_stop_sync: false,
            sync_applied: false,
            seen_playing: None,
            baseline_after_ns: 0,
            announced: None,
        }
    }

    /// A new session has Start Stop Sync off and nothing announced; with `applied` the option
    /// was just set on the session and the baseline is read afresh.
    pub(crate) fn forget_play_state(&mut self, applied: bool) {
        self.sync_applied = applied;
        self.seen_playing = None;
        self.announced = None;
        self.baseline_after_ns = crate::live_events::now_ns();
    }

    /// How far the wait for a launch has come, 0 to 1 (0 until the instant is known); `None`
    /// when no launch waits. The Play button's face fills with it.
    pub(crate) fn launch_progress(&self, now_ns: u64) -> Option<f32> {
        let launch = self.launch?;
        let Some(at_ns) = launch.at_ns else {
            return Some(0.0);
        };
        let span = at_ns.saturating_sub(launch.posted_ns).max(1) as f64;
        let done = now_ns.saturating_sub(launch.posted_ns) as f64;
        Some((done / span).clamp(0.0, 1.0) as f32)
    }
}
