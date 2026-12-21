//! Test-only: a deterministic `LinkSession`. The test advances its clock and brings peers and
//! their changes; nothing reads the wall clock or opens a socket. Clones share one session, so
//! a test keeps a handle while the code under test owns the other.

use super::seam::{ALIGN_BEAT, SET_PLAYING, SET_TEMPO};
use super::{LinkError, LinkSession, Request, Stamp};
use std::sync::{Arc, Mutex};

struct State {
    /// Our clock, advanced by the test; Link's clock is this plus `ppm` of it.
    our_us: i64,
    ppm: f64,
    tempo: f64,
    origin_us: i64,
    origin_beat: f64,
    peers: usize,
    sync: bool,
    playing: bool,
    play_time_us: i64,
    ticks: usize,
    app_ticks: usize,
    commits: usize,
    play_commits: usize,
}

impl State {
    fn link_now(&self) -> i64 {
        self.our_us + (self.our_us as f64 * self.ppm * 1e-6).round() as i64
    }
    fn beat_at(&self, us: i64) -> f64 {
        self.origin_beat + (us - self.origin_us) as f64 * self.tempo / 60e6
    }
    fn set_tempo(&mut self, bpm: f64, at: i64) {
        self.origin_beat = self.beat_at(at);
        self.origin_us = at;
        self.tempo = bpm;
    }
    /// Alone the beat lands at once; with peers the timeline keeps the session's phase, so the
    /// beat lands at the next time whose phase matches its own.
    fn request_beat(&mut self, beat: f64, at: i64, quantum: f64) {
        let wait = if self.peers == 0 {
            0.0
        } else {
            (beat - self.beat_at(at)).rem_euclid(quantum)
        };
        self.origin_us = at + (wait * 60e6 / self.tempo).round() as i64;
        self.origin_beat = beat;
    }
    fn tick(&mut self, req: &Request) -> Stamp {
        self.ticks += 1;
        self.commits += usize::from(req.flags != 0);
        let now = self.link_now();
        let at = now + req.latency_us;
        if req.flags & SET_TEMPO != 0 {
            self.set_tempo(req.tempo_bpm, at);
        }
        if req.flags & ALIGN_BEAT != 0 {
            self.request_beat(req.beat, at, req.quantum);
        }
        if req.flags & SET_PLAYING != 0 {
            self.play_commits += 1;
            self.playing = req.playing != 0;
            self.play_time_us = at;
        }
        let beat = self.beat_at(at);
        Stamp {
            link_now_us: now,
            at_us: at,
            tempo_bpm: self.tempo,
            beat,
            phase: beat.rem_euclid(req.quantum),
            play_time_us: self.play_time_us,
            playing: self.playing.into(),
            pad: 0,
            num_peers: self.peers as u64,
        }
    }
}

#[derive(Clone)]
pub struct FakeLink(Arc<Mutex<State>>);

impl FakeLink {
    pub fn new(bpm: f64) -> Self {
        Self(Arc::new(Mutex::new(State {
            our_us: 0,
            ppm: 0.0,
            tempo: bpm,
            origin_us: 0,
            origin_beat: 0.0,
            peers: 0,
            sync: false,
            playing: false,
            play_time_us: 0,
            ticks: 0,
            app_ticks: 0,
            commits: 0,
            play_commits: 0,
        })))
    }
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    /// Ticks made, and how many of them carried a request.
    pub fn ticks(&self) -> (usize, usize) {
        self.with(|s| (s.ticks, s.commits))
    }
    /// How many of the ticks came through `app_tick`: the GUI's, with no callback running.
    pub fn app_ticks(&self) -> usize {
        self.with(|s| s.app_ticks)
    }
    /// Our clock moves on by `us`; Link's moves by the same plus the drift.
    pub fn advance_us(&self, us: i64) {
        self.with(|s| s.our_us += us);
    }
    /// The session's beat at `us` on our clock, whatever the callback last read.
    pub fn beat_at_our_us(&self, us: i64) -> f64 {
        self.with(|s| s.beat_at(us + (us as f64 * s.ppm * 1e-6).round() as i64))
    }
    /// Link's clock runs this many parts per million fast against ours, from now on.
    pub fn set_drift_ppm(&self, ppm: f64) {
        self.with(|s| s.ppm = ppm);
    }
    /// A peer joins with its tempo, which the session adopts; our beat does not jump.
    pub fn peer_joins(&self, bpm: f64) {
        self.with(|s| {
            let at = s.link_now();
            s.set_tempo(bpm, at);
            s.peers += 1;
        });
    }
    pub fn peer_leaves(&self) {
        self.with(|s| s.peers = s.peers.saturating_sub(1));
    }
    pub fn peer_sets_tempo(&self, bpm: f64) {
        self.with(|s| {
            let at = s.link_now();
            s.set_tempo(bpm, at);
        });
    }
    /// Whether the session plays, and how many requests told it so (ours, not a peer's).
    pub fn is_playing(&self) -> bool {
        self.with(|s| s.playing)
    }
    pub fn play_commits(&self) -> usize {
        self.with(|s| s.play_commits)
    }
    /// Whether Start Stop Sync is on in the session.
    pub fn start_stop_sync(&self) -> bool {
        self.with(|s| s.sync)
    }
    /// The session was playing before we came, whatever our option says.
    pub fn was_playing_when_we_joined(&self) {
        self.with(|s| s.playing = true);
    }
    /// A peer's start or stop reaches us only while Start Stop Sync is on.
    pub fn peer_sets_playing(&self, playing: bool) {
        self.with(|s| {
            if s.sync {
                s.playing = playing;
                s.play_time_us = s.link_now();
            }
        });
    }
}

impl LinkSession for FakeLink {
    fn enable(&self, _on: bool) -> Result<(), LinkError> {
        Ok(())
    }
    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        self.with(|s| s.sync = on);
        Ok(())
    }
    #[cfg(test)]
    fn num_peers(&self) -> usize {
        self.with(|s| s.peers)
    }
    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        Ok(self.with(|s| s.tick(request)))
    }
    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        self.with(|s| s.app_ticks += 1);
        self.audio_tick(request)
    }
}
