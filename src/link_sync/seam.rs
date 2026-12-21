//! The Link seam: the plain data that crosses it and the trait every caller above the C++ shim
//! uses, so the fake (`fake.rs`) stands in for a real session in tests and the off-Linux stub
//! has the same face.

/// Which fields of a `Request` count.
pub const SET_TEMPO: u32 = 1;
pub const ALIGN_BEAT: u32 = 2;
pub const SET_PLAYING: u32 = 4;

/// What one tick asks of the session; `flags` says which fields count.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Request {
    pub flags: u32,
    pub playing: u32,
    pub quantum: f64,
    pub tempo_bpm: f64,
    pub beat: f64,
    /// Added to Link's clock: the instant the tick evaluates and applies everything at.
    pub latency_us: i64,
}

/// What one tick read, after applying the request.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Stamp {
    pub link_now_us: i64,
    pub at_us: i64,
    pub tempo_bpm: f64,
    pub beat: f64,
    pub phase: f64,
    pub play_time_us: i64,
    pub playing: u32,
    pub pad: u32,
    pub num_peers: u64,
}

/// A Link error: the shim caught a C++ exception, could not create the session, or Link is not
/// built in.
#[derive(Debug, PartialEq, Eq)]
pub struct LinkError(pub &'static str);

/// What the stub's `Link::new` reports off Linux.
#[cfg(any(test, not(target_os = "linux")))]
pub const UNAVAILABLE: &str = "Ableton Link is not available in this build";

/// One Link session. The GUI-side calls take `&self`; the two ticks take `&mut self` because
/// Link's captures are not thread-safe against each other.
pub trait LinkSession: Send {
    /// Start or stop Link's networking (the sync menu's switch; U10).
    fn enable(&self, on: bool) -> Result<(), LinkError>;
    /// Start Stop Sync, opt-in per peer (U11).
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError>;
    /// Peers found; the app reads the count from the stamp, only tests ask the session.
    #[cfg(test)]
    fn num_peers(&self) -> usize;
    /// The audio thread's one call per callback: tempo, align and start/stop requests in, the
    /// session's reading out (U9 and later).
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError>;
    /// The GUI thread's version, only while no audio callback runs (U10).
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError>;
}
