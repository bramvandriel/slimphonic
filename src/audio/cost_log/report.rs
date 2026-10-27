//! The cause log's report: reads the two CSVs and tells, for every overrun and
//! xrun, whether it was heard and what caused it, which track would be worth
//! freezing, and what the S1 and S3 measures would have absorbed. Pure functions
//! over parsed rows; the `#[ignore]` test `cost_log_report` prints the page.
//! Classes that need thread CPU time, the calibration loop, events or routing
//! edges (S0a2/S0a3) are printed as such, never guessed.

use super::{
    parse_callback_row, parse_track_row, CallbackEntry, ChunkRecord, CostLog, NO_ARRIVAL,
    UNKNOWN_NS,
};
use std::collections::HashMap;
use std::fmt::Write as _;

/// An xrun belongs to an overrun at most this many callbacks away.
const NEAR_CALLBACKS: usize = 2;
/// Chunks examined after a calm second (S1).
const AFTER_CALM_CHUNKS: usize = 20;
/// A chunk is calm while its track work stays under this share of its duration.
const CALM_SHARE: f64 = 0.25;
const CALM_NS: u64 = 1_000_000_000;
/// The plan's suggested bar for building a measure.
const WORTH_BUILDING_PER_HOUR: f64 = 3.0;

/// One callback with its chunk records.
pub(crate) struct Callback {
    pub(crate) entry: CallbackEntry,
    pub(crate) chunks: Vec<ChunkRecord>,
}

/// A parsed log: callbacks in file order and the per-track costs keyed by
/// `(first_frame, chunk)`.
pub(crate) struct Log {
    pub(crate) callbacks: Vec<Callback>,
    pub(crate) tracks: HashMap<(u64, u8), Vec<(u64, u32)>>,
}

/// Reads both files' text; header, comment and malformed lines are skipped.
pub(crate) fn parse(callbacks_text: &str, tracks_text: &str) -> Log {
    let mut callbacks: Vec<Callback> = Vec::new();
    for (mut entry, _, chunk) in callbacks_text.lines().filter_map(parse_callback_row) {
        match callbacks.last_mut() {
            Some(last) if last.entry.first_frame == entry.first_frame => last.chunks.push(chunk),
            _ => {
                entry.chunk_count = 1;
                callbacks.push(Callback {
                    entry,
                    chunks: vec![chunk],
                });
            }
        }
    }
    for c in &mut callbacks {
        c.entry.chunk_count = c.chunks.len() as u8;
    }
    let mut tracks: HashMap<(u64, u8), Vec<(u64, u32)>> = HashMap::new();
    for t in tracks_text.lines().filter_map(parse_track_row) {
        tracks
            .entry((t.first_frame, t.chunk))
            .or_default()
            .push((t.track_id, t.wall_ns));
    }
    Log { callbacks, tracks }
}

/// Why an event happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    LateStart,
    LateWorker,
    /// Over budget on our own work: the largest phase and the dearest track.
    Work {
        phase: &'static str,
        track: Option<u64>,
    },
    /// An xrun with no overrun within two callbacks.
    OutsideApp,
}

/// One overrun (a chunk whose wall reached its own duration) or a lone xrun.
#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub(crate) callback: usize,
    /// `None` for an xrun with no overrun.
    pub(crate) chunk: Option<usize>,
    pub(crate) class: Class,
    /// An xrun fell within two callbacks of it.
    pub(crate) xrun: bool,
    /// Slack went below 0 under definition (a) / (b) (`None`: (b) unknown).
    pub(crate) heard_a: bool,
    pub(crate) heard_b: Option<bool>,
}

impl Event {
    /// Heard as far as the log can tell: slack used up under (a), or an xrun.
    pub(crate) fn heard(&self) -> bool {
        self.heard_a || self.xrun
    }
}

/// A what-if over a count of heard callbacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WhatIf {
    pub(crate) heard: usize,
    pub(crate) one_more_period: usize,
    pub(crate) two_more_periods: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) callbacks: usize,
    pub(crate) chunks: usize,
    pub(crate) playback_s: f64,
    pub(crate) xruns: u64,
    pub(crate) overruns: usize,
    pub(crate) heard_callbacks_a: usize,
    pub(crate) heard_callbacks_b: usize,
    /// Logged xruns with a heard callback within two callbacks, per definition.
    pub(crate) xruns_predicted_a: usize,
    pub(crate) xruns_predicted_b: usize,
    pub(crate) events: Vec<Event>,
    /// `(track id, class-3 chunks it was the dearest track of)`, most first.
    pub(crate) track_shares: Vec<(u64, usize)>,
    pub(crate) work_events: usize,
    pub(crate) work_events_with_track: usize,
    /// S3 over heard callbacks, under (a) and (b).
    pub(crate) s3_a: WhatIf,
    pub(crate) s3_b: WhatIf,
    /// S3 over heard class-3 events (slack (a)).
    pub(crate) s3_work: WhatIf,
    /// Class-3 events in the 20 chunks after a calm second, and how many of
    /// those were heard.
    pub(crate) s1_work: usize,
    pub(crate) s1_work_heard: usize,
    pub(crate) calm_seconds_seen: usize,
}

fn chunk_ns(frames: u32, rate: u32) -> u64 {
    u64::from(frames) * 1_000_000_000 / u64::from(rate.max(1))
}

/// The largest phase of a chunk and its name.
fn largest_phase(c: &ChunkRecord) -> &'static str {
    [
        ("begin block", c.begin_block),
        ("plan and routing", c.plan_routing),
        ("track automation", c.track_automation),
        ("clip automation", c.clip_automation),
        ("tracks", c.tracks),
        ("master render", c.render_master),
    ]
    .into_iter()
    .max_by_key(|(_, ns)| *ns)
    .map_or("tracks", |(name, _)| name)
}

/// Slack a callback ended with, definition (b) when known, else (a): the debt
/// ledger asks whether it ended in time.
fn ended_in_time(e: &CallbackEntry) -> bool {
    let slack = if e.slack_b_ns == UNKNOWN_NS {
        e.slack_a_ns
    } else {
        e.slack_b_ns
    };
    slack >= 0
}

fn period_ns(e: &CallbackEntry) -> Option<i64> {
    (e.device_buffer_frames > 0).then(|| {
        i64::from(e.device_buffer_frames / 4) * 1_000_000_000 / i64::from(e.sample_rate.max(1))
    })
}

fn classify(log: &Log, ci: usize, chunk: usize) -> Class {
    let cb = &log.callbacks[ci];
    let (e, c) = (&cb.entry, &cb.chunks[chunk]);
    let callback_ns = chunk_ns(e.frames, e.sample_rate) as i64;
    let previous_in_time = ci == 0 || ended_in_time(&log.callbacks[ci - 1].entry);
    if e.late_ns != UNKNOWN_NS && e.late_ns > callback_ns / 4 && previous_in_time {
        return Class::LateStart;
    }
    let quarter = chunk_ns(c.frames, e.sample_rate) / 4;
    let late_arrival = c
        .arrivals
        .iter()
        .any(|&a| a != NO_ARRIVAL && u64::from(a) > crate::platform::WAKE_P99_NS + quarter);
    if c.late_worker || late_arrival {
        return Class::LateWorker;
    }
    let track = log
        .tracks
        .get(&(e.first_frame, chunk as u8))
        .and_then(|t| t.iter().max_by_key(|(_, ns)| *ns))
        .map(|(id, _)| *id);
    Class::Work {
        phase: largest_phase(c),
        track,
    }
}

fn what_if(slacks: impl Iterator<Item = (i64, Option<i64>)>) -> WhatIf {
    let mut w = WhatIf::default();
    for (slack, period) in slacks.filter(|(s, _)| *s < 0) {
        w.heard += 1;
        if let Some(p) = period {
            w.one_more_period += usize::from(slack + p >= 0);
            w.two_more_periods += usize::from(slack + 2 * p >= 0);
        }
    }
    w
}

/// Builds the whole report from a parsed log.
pub(crate) fn analyse(log: &Log) -> Report {
    let mut r = Report {
        callbacks: log.callbacks.len(),
        ..Report::default()
    };
    let cbs = &log.callbacks;
    let heard_a = |e: &CallbackEntry| e.slack_a_ns < 0;
    let heard_b = |e: &CallbackEntry| e.slack_b_ns != UNKNOWN_NS && e.slack_b_ns < 0;
    for c in cbs {
        r.chunks += c.chunks.len();
        r.playback_s += c
            .chunks
            .iter()
            .map(|k| chunk_ns(k.frames, c.entry.sample_rate))
            .sum::<u64>() as f64
            / 1e9;
    }
    r.heard_callbacks_a = cbs.iter().filter(|c| heard_a(&c.entry)).count();
    r.heard_callbacks_b = cbs.iter().filter(|c| heard_b(&c.entry)).count();
    // Xrun increments: the counter stepped up since the previous callback.
    let xrun_at: Vec<usize> = (1..cbs.len())
        .filter(|&i| cbs[i].entry.xruns > cbs[i - 1].entry.xruns)
        .collect();
    r.xruns = cbs.last().map_or(0, |c| c.entry.xruns) - cbs.first().map_or(0, |c| c.entry.xruns);
    let near = |a: usize, b: usize| a.abs_diff(b) <= NEAR_CALLBACKS;
    let predicted = |heard: &dyn Fn(&CallbackEntry) -> bool| {
        xrun_at
            .iter()
            .filter(|&&x| (0..cbs.len()).any(|j| near(x, j) && heard(&cbs[j].entry)))
            .count()
    };
    r.xruns_predicted_a = predicted(&heard_a);
    r.xruns_predicted_b = predicted(&heard_b);

    // Overruns, each with its class.
    for (ci, cb) in cbs.iter().enumerate() {
        for (k, c) in cb.chunks.iter().enumerate() {
            if u64::from(c.wall) >= chunk_ns(c.frames, cb.entry.sample_rate) && c.frames > 0 {
                r.events.push(Event {
                    callback: ci,
                    chunk: Some(k),
                    class: classify(log, ci, k),
                    xrun: false,
                    heard_a: heard_a(&cb.entry),
                    heard_b: (cb.entry.slack_b_ns != UNKNOWN_NS).then(|| heard_b(&cb.entry)),
                });
            }
        }
    }
    r.overruns = r.events.len();
    // Each xrun joins the nearest overrun, or stands alone outside the app.
    for &x in &xrun_at {
        let nearest = r
            .events
            .iter_mut()
            .filter(|e| near(e.callback, x))
            .min_by_key(|e| e.callback.abs_diff(x));
        match nearest {
            Some(e) => e.xrun = true,
            None => r.events.push(Event {
                callback: x,
                chunk: None,
                class: Class::OutsideApp,
                xrun: true,
                heard_a: heard_a(&cbs[x].entry),
                heard_b: (cbs[x].entry.slack_b_ns != UNKNOWN_NS).then(|| heard_b(&cbs[x].entry)),
            }),
        }
    }
    r.events.sort_by_key(|e| (e.callback, e.chunk));

    // Per track: how often it was the dearest in a class-3 chunk.
    let mut shares: HashMap<u64, usize> = HashMap::new();
    for e in &r.events {
        if let Class::Work { track, .. } = e.class {
            r.work_events += 1;
            if let Some(t) = track {
                r.work_events_with_track += 1;
                *shares.entry(t).or_default() += 1;
            }
        }
    }
    r.track_shares = shares.into_iter().collect();
    r.track_shares
        .sort_by_key(|&(id, n)| (std::cmp::Reverse(n), id));

    // S3: heard callbacks that one or two more periods of slack would have saved.
    r.s3_a = what_if(
        cbs.iter()
            .map(|c| (c.entry.slack_a_ns, period_ns(&c.entry))),
    );
    r.s3_b = what_if(
        cbs.iter()
            .filter(|c| c.entry.slack_b_ns != UNKNOWN_NS)
            .map(|c| (c.entry.slack_b_ns, period_ns(&c.entry))),
    );
    r.s3_work = what_if(
        r.events
            .iter()
            .filter(|e| matches!(e.class, Class::Work { .. }))
            .map(|e| {
                (
                    cbs[e.callback].entry.slack_a_ns,
                    period_ns(&cbs[e.callback].entry),
                )
            }),
    );

    // S1: class-3 events in the first chunks after a calm second.
    let work_chunks: HashMap<(usize, usize), bool> = r
        .events
        .iter()
        .filter(|e| matches!(e.class, Class::Work { .. }))
        .filter_map(|e| Some(((e.callback, e.chunk?), e.heard())))
        .collect();
    let (mut calm_ns, mut window) = (0u64, 0usize);
    for (ci, cb) in cbs.iter().enumerate() {
        for (k, c) in cb.chunks.iter().enumerate() {
            let dur = chunk_ns(c.frames, cb.entry.sample_rate);
            let calm = (f64::from(c.tracks)) < CALM_SHARE * dur as f64;
            if !calm && calm_ns >= CALM_NS {
                window = AFTER_CALM_CHUNKS;
                r.calm_seconds_seen += 1;
            }
            if calm {
                calm_ns += dur;
            } else {
                calm_ns = 0;
            }
            if window > 0 {
                window -= 1;
                if let Some(&heard) = work_chunks.get(&(ci, k)) {
                    r.s1_work += 1;
                    r.s1_work_heard += usize::from(heard);
                }
            }
        }
    }
    r
}

impl Report {
    fn per_hour(&self, n: usize) -> f64 {
        if self.playback_s > 0.0 {
            n as f64 * 3600.0 / self.playback_s
        } else {
            0.0
        }
    }

    fn count(&self, f: impl Fn(&Event) -> bool) -> usize {
        self.events.iter().filter(|e| f(e)).count()
    }

    /// The one page.
    pub(crate) fn render(&self) -> String {
        let mut s = String::new();
        let w = &mut s;
        let _ = writeln!(w, "== cause log report ==");
        let _ = writeln!(
            w,
            "{} callbacks, {} chunks, {:.1} s of playback ({:.3} h)",
            self.callbacks,
            self.chunks,
            self.playback_s,
            self.playback_s / 3600.0
        );
        let _ = writeln!(w, "\n-- heard (slack below 0) --");
        let _ = writeln!(
            w,
            "overruns {} (chunk wall reached its own duration), xruns {}",
            self.overruns, self.xruns
        );
        let _ = writeln!(
            w,
            "heard callbacks: (a) output latency - wall: {}, (b) ring fill - wall: {}",
            self.heard_callbacks_a, self.heard_callbacks_b
        );
        let _ = writeln!(
            w,
            "logged xruns with a heard callback within {NEAR_CALLBACKS}: (a) {}, (b) {} of {}",
            self.xruns_predicted_a, self.xruns_predicted_b, self.xruns
        );
        let _ = writeln!(w, "\n-- events, first match wins --");
        let n = |c: fn(&Class) -> bool| self.count(|e| c(&e.class));
        let _ = writeln!(
            w,
            "1 late start    {:>5}\n2 late worker   {:>5}\n3 work          {:>5}\n\
             4 preempted, slow cores: needs S0a2 (thread CPU time, calibration loop)\n\
             outside the app {:>5}   (xrun, no overrun within {NEAR_CALLBACKS} callbacks)",
            n(|c| *c == Class::LateStart),
            n(|c| *c == Class::LateWorker),
            n(|c| matches!(c, Class::Work { .. })),
            n(|c| *c == Class::OutsideApp),
        );
        let _ = writeln!(
            w,
            "page faults, other threads' events, routing edges: needs S0a2/S0a3"
        );
        let shown = 25;
        for e in self.events.iter().take(shown) {
            let b = match e.heard_b {
                Some(true) => "heard",
                Some(false) => "not heard",
                None => "?",
            };
            let _ = writeln!(
                w,
                "  callback {} chunk {}: {} (a), {b} (b){}: {}",
                e.callback,
                e.chunk.map_or("-".into(), |c| c.to_string()),
                if e.heard_a { "heard" } else { "not heard" },
                if e.xrun { ", xrun" } else { "" },
                match &e.class {
                    Class::LateStart => "late start".to_string(),
                    Class::LateWorker => "late worker".to_string(),
                    Class::Work { phase, track } => format!(
                        "work, largest phase {phase}, dearest track {}",
                        track.map_or("?".into(), |t| t.to_string())
                    ),
                    Class::OutsideApp => "outside the app".to_string(),
                }
            );
        }
        if self.events.len() > shown {
            let _ = writeln!(w, "  ... {} more", self.events.len() - shown);
        }
        let _ = writeln!(w, "\n-- which track to freeze --");
        if self.track_shares.is_empty() {
            let _ = writeln!(w, "no work events with a track");
        }
        for (id, k) in self.track_shares.iter().take(5) {
            let _ = writeln!(
                w,
                "freezing {id} would have removed {k} of {}",
                self.work_events
            );
        }
        let _ = writeln!(w, "\n-- S3: one or two more periods of slack --");
        for (name, x) in [("callbacks (a)", self.s3_a), ("callbacks (b)", self.s3_b)] {
            let _ = writeln!(
                w,
                "heard {name}: {}, not heard with +1 period: {}, with +2: {}",
                x.heard, x.one_more_period, x.two_more_periods
            );
        }
        let x = self.s3_work;
        let _ = writeln!(
            w,
            "heard work events (a): {}, absorbed by +1: {}, by +2: {}",
            x.heard, x.one_more_period, x.two_more_periods
        );
        let _ = writeln!(
            w,
            "\n-- S1: the first {AFTER_CALM_CHUNKS} chunks after a calm second --"
        );
        let _ = writeln!(
            w,
            "{} calm seconds ended; work events in those windows: {} ({} heard)",
            self.calm_seconds_seen, self.s1_work, self.s1_work_heard
        );
        let _ = writeln!(w, "\n-- per hour of logged playback --");
        let _ = writeln!(
            w,
            "overruns {:.1}, work events {:.1}, heard work events {:.1}",
            self.per_hour(self.overruns),
            self.per_hour(self.work_events),
            self.per_hour(self.s3_work.heard)
        );
        let s3 = self.per_hour(self.s3_work.two_more_periods);
        let s1 = self.per_hour(self.s1_work_heard);
        let verdict = |v: f64| {
            if v >= WORTH_BUILDING_PER_HOUR {
                "worth building"
            } else {
                "not yet worth building"
            }
        };
        let _ = writeln!(
            w,
            "threshold {WORTH_BUILDING_PER_HOUR} heard work events per hour that a measure absorbs:\n  \
             S3 (+2 periods) {s3:.1}/h: {}\n  S1 (calm-second window) {s1:.1}/h: {}",
            verdict(s3),
            verdict(s1)
        );
        s
    }
}

/// Reads the files `SLIMPHONIC_COST_LOG_READ` names and prints the page.
#[test]
#[ignore = "run with SLIMPHONIC_COST_LOG_READ=<file>"]
fn cost_log_report() {
    let path = std::path::PathBuf::from(
        std::env::var_os("SLIMPHONIC_COST_LOG_READ").expect("SLIMPHONIC_COST_LOG_READ=<file>"),
    );
    let callbacks = std::fs::read_to_string(&path).expect("the callback file reads");
    let tracks = std::fs::read_to_string(CostLog::tracks_path(&path)).unwrap_or_default();
    println!("{}", analyse(&parse(&callbacks, &tracks)).render());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::cost_log::{COST_LOG_MAX_CHUNKS, NO_ARRIVAL};

    const RATE: u32 = 48_000;
    /// 480 frames = 10 ms.
    const FRAMES: u32 = 480;
    const MS: i64 = 1_000_000;

    fn chunk(wall_ms: i64, tracks_ms: i64) -> ChunkRecord {
        ChunkRecord {
            frames: FRAMES,
            begin_block: 1_000,
            plan_routing: 1_000,
            tracks: (tracks_ms * MS) as u32,
            render_master: 1_000,
            wall: (wall_ms * MS) as u32,
            ..ChunkRecord::EMPTY
        }
    }

    fn entry(index: u64, slack_ms: i64, late_ms: i64, xruns: u64) -> CallbackEntry {
        CallbackEntry {
            first_frame: index * u64::from(FRAMES),
            frames: FRAMES,
            sample_rate: RATE,
            device_buffer_frames: 1920,
            callback_ns: 0,
            output_latency_ns: 0,
            wall_ns: 0,
            slack_a_ns: slack_ms * MS,
            slack_b_ns: slack_ms * MS,
            late_ns: late_ms * MS,
            xruns,
            chunk_count: 1,
            chunks: [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS],
        }
    }

    fn calm(index: u64) -> Callback {
        Callback {
            entry: entry(index, 40, 0, 0),
            chunks: vec![chunk(1, 1)],
        }
    }

    fn log(callbacks: Vec<Callback>) -> Log {
        Log {
            callbacks,
            tracks: HashMap::new(),
        }
    }

    fn classes(r: &Report) -> Vec<Class> {
        r.events.iter().map(|e| e.class.clone()).collect()
    }

    #[test]
    fn a_late_start_after_a_callback_that_ended_in_time_is_a_late_start() {
        let mut over = calm(1);
        over.entry.late_ns = 3 * MS;
        over.chunks = vec![chunk(12, 11)];
        let r = analyse(&log(vec![calm(0), over]));
        assert_eq!(classes(&r), vec![Class::LateStart]);
    }

    #[test]
    fn a_late_start_right_after_a_callback_that_ran_long_is_work() {
        let mut long = calm(0);
        long.entry.slack_a_ns = -2 * MS;
        long.entry.slack_b_ns = -2 * MS;
        long.chunks = vec![chunk(12, 11)];
        let mut late = calm(1);
        late.entry.late_ns = 3 * MS;
        late.chunks = vec![chunk(12, 11)];
        let r = analyse(&log(vec![long, late]));
        assert!(
            r.events
                .iter()
                .all(|e| matches!(e.class, Class::Work { .. })),
            "{:?}",
            classes(&r)
        );
        assert_eq!(r.events.len(), 2);
    }

    #[test]
    fn a_chunk_with_a_late_worker_is_a_late_worker() {
        let mut c = calm(0);
        c.chunks = vec![ChunkRecord {
            late_worker: true,
            ..chunk(12, 11)
        }];
        let mut d = calm(1);
        // No flag, but an arrival past the wake bound plus a quarter chunk.
        let mut late = chunk(12, 11);
        late.arrivals[0] = 3_000_000;
        late.arrivals[1] = NO_ARRIVAL;
        d.chunks = vec![late];
        let r = analyse(&log(vec![c, d]));
        assert_eq!(classes(&r), vec![Class::LateWorker, Class::LateWorker]);
    }

    #[test]
    fn an_over_budget_chunk_is_work_naming_the_largest_phase_and_track() {
        let mut c = calm(0);
        c.chunks = vec![ChunkRecord {
            clip_automation: (5 * MS) as u32,
            ..chunk(12, 4)
        }];
        let mut l = log(vec![c]);
        l.tracks
            .insert((0, 0), vec![(7, 1_000_000), (9, 3_000_000), (8, 2_000_000)]);
        let r = analyse(&l);
        assert_eq!(
            classes(&r),
            vec![Class::Work {
                phase: "clip automation",
                track: Some(9)
            }]
        );
    }

    #[test]
    fn heard_differs_between_the_two_slack_definitions_and_an_overrun_within_slack_is_not_heard() {
        let mut a_only = calm(0);
        a_only.entry.slack_a_ns = -MS;
        a_only.chunks = vec![chunk(12, 11)];
        let mut b_only = calm(1);
        b_only.entry.slack_b_ns = -MS;
        b_only.chunks = vec![chunk(12, 11)];
        let mut absorbed = calm(2);
        absorbed.chunks = vec![chunk(12, 11)];
        let r = analyse(&log(vec![a_only, b_only, absorbed]));
        assert_eq!((r.heard_callbacks_a, r.heard_callbacks_b), (1, 1));
        let heard: Vec<_> = r.events.iter().map(|e| (e.heard_a, e.heard_b)).collect();
        assert_eq!(
            heard,
            vec![
                (true, Some(false)),
                (false, Some(true)),
                (false, Some(false))
            ]
        );
        assert!(r.events.iter().all(|e| !e.heard() || e.heard_a));
        assert!(!r.events[2].heard());
    }

    #[test]
    fn an_xrun_with_no_nearby_overrun_is_outside_the_app() {
        let mut cbs: Vec<_> = (0..8).map(calm).collect();
        cbs[6].entry.xruns = 1;
        cbs[7].entry.xruns = 1;
        let r = analyse(&log(cbs));
        assert_eq!(classes(&r), vec![Class::OutsideApp]);
        assert_eq!((r.xruns, r.overruns), (1, 0));
    }

    #[test]
    fn an_xrun_next_to_an_overrun_counts_once_and_makes_it_heard() {
        let mut cbs: Vec<_> = (0..6).map(calm).collect();
        cbs[3].chunks = vec![chunk(12, 11)];
        for c in &mut cbs[4..] {
            c.entry.xruns = 1;
        }
        let r = analyse(&log(cbs));
        assert_eq!(r.events.len(), 1);
        let e = &r.events[0];
        assert!(e.xrun && e.heard() && !e.heard_a);
    }

    #[test]
    fn heard_callbacks_predict_the_xruns_within_two_callbacks() {
        let mut cbs: Vec<_> = (0..10).map(calm).collect();
        cbs[2].entry.slack_a_ns = -MS;
        for c in &mut cbs[3..] {
            c.entry.xruns = 1;
        }
        cbs[8].entry.xruns = 2;
        cbs[9].entry.xruns = 2;
        let r = analyse(&log(cbs));
        assert_eq!(r.xruns, 2);
        assert_eq!((r.xruns_predicted_a, r.xruns_predicted_b), (1, 0));
    }

    #[test]
    fn the_s3_what_if_counts_the_heard_callbacks_one_and_two_periods_would_absorb() {
        // A period is 1920/4 = 480 frames = 10 ms.
        let slacks = [-4, -14, -24];
        let cbs: Vec<_> = slacks
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let mut c = calm(i as u64);
                c.entry.slack_a_ns = s * MS;
                c.entry.slack_b_ns = s * MS;
                c
            })
            .collect();
        let r = analyse(&log(cbs));
        let expected = WhatIf {
            heard: 3,
            one_more_period: 1,
            two_more_periods: 2,
        };
        assert_eq!((r.s3_a, r.s3_b), (expected, expected));
    }

    #[test]
    fn the_s1_what_if_counts_work_events_in_the_first_chunks_after_a_calm_second() {
        // 110 calm 10 ms chunks (1.1 s), then a busy chunk that overruns, then
        // an overrun 30 chunks later that is outside the window.
        let mut cbs: Vec<_> = (0..110).map(calm).collect();
        cbs.push(Callback {
            entry: entry(110, -2, 0, 0),
            chunks: vec![chunk(12, 11)],
        });
        cbs.extend((111..140).map(calm));
        cbs.push(Callback {
            entry: entry(140, 40, 0, 0),
            chunks: vec![chunk(12, 11)],
        });
        let r = analyse(&log(cbs));
        assert_eq!(r.work_events, 2);
        assert_eq!((r.s1_work, r.s1_work_heard), (1, 1));
        assert_eq!(r.calm_seconds_seen, 1);
    }

    #[test]
    fn the_freeze_share_counts_how_often_each_track_was_the_dearest_in_a_work_chunk() {
        let cbs: Vec<_> = (0..4)
            .map(|i| Callback {
                entry: entry(i, 40, 0, 0),
                chunks: vec![chunk(12, 11)],
            })
            .collect();
        let mut l = log(cbs);
        for (i, dear) in [5u64, 5, 5, 6].into_iter().enumerate() {
            l.tracks.insert(
                (i as u64 * u64::from(FRAMES), 0),
                vec![(5, 1_000), (6, 1_000), (dear, 2_000)],
            );
        }
        let r = analyse(&l);
        assert_eq!(r.track_shares, vec![(5, 3), (6, 1)]);
        assert_eq!(r.work_events, 4);
        assert!(r.render().contains("freezing 5 would have removed 3 of 4"));
    }

    #[test]
    fn parsing_groups_chunk_rows_into_callbacks_and_joins_tracks() {
        let mut e = entry(0, 40, 0, 0);
        e.chunks[0] = chunk(1, 1);
        e.chunks[1] = chunk(2, 1);
        e.chunk_count = 2;
        let text = format!(
            "# header\n{}\n{}\n{}\n",
            crate::audio::cost_log::CALLBACK_CSV_COLUMNS,
            crate::audio::cost_log::callback_row(&e, 0),
            crate::audio::cost_log::callback_row(&e, 1),
        );
        let l = parse(&text, "first_frame,chunk,track_id,wall_ns\n0,1,4,99\n");
        assert_eq!(l.callbacks.len(), 1);
        assert_eq!(l.callbacks[0].chunks.len(), 2);
        assert_eq!(l.tracks[&(0, 1)], vec![(4, 99)]);
    }
}
