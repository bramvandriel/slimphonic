//! The page benchmark (`online-bench` mode): how fast each site's public page loads and how
//! smoothly it scrolls inside our WebKit view, so "the site is slow" and "our rendering is
//! slow" can be told apart with numbers. Pure: the web child's `bench.rs` drives WebKit and
//! hands back what the script measured; this owns the script, the statistics and the table.

use serde::{Deserialize, Serialize};

/// The script message handler the benchmark posts to.
pub(crate) const HANDLER: &str = "slimphonicBench";
/// How long the page idles after `load` before the scroll (script busy while idle shows here).
pub(crate) const SETTLE_MS: u32 = 2_000;
/// How long the scripted scroll lasts: down for half of it, back up for the rest.
pub(crate) const SCROLL_MS: u32 = 3_000;
/// A frame interval over this is "late" (a missed 60 Hz frame, with some slack).
pub(crate) const LATE_MS: f64 = 25.0;
/// A frame interval over this is "very late" (a long main-thread block).
pub(crate) const VERY_LATE_MS: f64 = 50.0;

/// What the page script measured, as it posts it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct PageSample {
    pub ttfb_ms: f64,
    pub dcl_ms: f64,
    pub load_ms: f64,
    pub resources: u32,
    pub bytes: u64,
    /// rAF callbacks during the settle, and the longest gap between two of them.
    pub settle_ticks: u32,
    pub settle_max_gap_ms: f64,
    /// Every frame interval of the scripted scroll.
    pub intervals: Vec<f64>,
    pub scroller: String,
}

/// One run of one site: the line `{"bench": ...}` printed per run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunResult {
    pub site: String,
    pub run: u32,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    pub ttfb_ms: f64,
    pub dcl_ms: f64,
    pub load_ms: f64,
    pub resources: u32,
    pub bytes: u64,
    pub settle_max_gap_ms: f64,
    /// Scroll frames; 0 when rAF did not tick at all.
    pub frames: u32,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub late: u32,
    pub very_late: u32,
    /// The web processes' resident memory, summed, in kB (`None`: unreadable).
    pub rss_kb: Option<u64>,
    pub scroller: String,
}

impl RunResult {
    pub(crate) fn measured(site: &str, run: u32, s: &PageSample, rss_kb: Option<u64>) -> Self {
        let frames = &s.intervals;
        RunResult {
            site: site.to_string(),
            run,
            ok: true,
            error: None,
            ttfb_ms: s.ttfb_ms,
            dcl_ms: s.dcl_ms,
            load_ms: s.load_ms,
            resources: s.resources,
            bytes: s.bytes,
            settle_max_gap_ms: s.settle_max_gap_ms,
            frames: frames.len() as u32,
            p50_ms: percentile(frames, 0.5),
            p95_ms: percentile(frames, 0.95),
            max_ms: percentile(frames, 1.0),
            late: count_over(frames, LATE_MS),
            very_late: count_over(frames, VERY_LATE_MS),
            rss_kb,
            scroller: s.scroller.clone(),
        }
    }

    pub(crate) fn failed(site: &str, run: u32, error: &str, rss_kb: Option<u64>) -> Self {
        RunResult {
            site: site.to_string(),
            run,
            ok: false,
            error: Some(error.to_string()),
            ttfb_ms: 0.0,
            dcl_ms: 0.0,
            load_ms: 0.0,
            resources: 0,
            bytes: 0,
            settle_max_gap_ms: 0.0,
            frames: 0,
            p50_ms: 0.0,
            p95_ms: 0.0,
            max_ms: 0.0,
            late: 0,
            very_late: 0,
            rss_kb,
            scroller: String::new(),
        }
    }
}

/// The nearest-rank percentile (`p` in 0..=1) of `values`; 0 for none.
pub(crate) fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// The median of `values` (the mean of the two middle ones for an even count); 0 for none.
pub(crate) fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// How many intervals exceed `limit_ms`.
pub(crate) fn count_over(values: &[f64], limit_ms: f64) -> u32 {
    values.iter().filter(|v| **v > limit_ms).count() as u32
}

/// `VmRSS` in kB out of a `/proc/<pid>/status` text.
pub(crate) fn parse_vm_rss_kb(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The summary: per site the median over its finished runs of every number, as plain text.
pub(crate) fn summary_table(results: &[RunResult]) -> String {
    let mut sites: Vec<&str> = Vec::new();
    for r in results {
        if !sites.contains(&r.site.as_str()) {
            sites.push(&r.site);
        }
    }
    let mut out = format!(
        "{:<12} {:>5} {:>6} {:>6} {:>6} {:>5} {:>6} {:>7} {:>6} {:>6} {:>6} {:>6} {:>5} {:>5} {:>6}\n",
        "site", "ok", "ttfb", "dcl", "load", "res", "MB", "idle", "frames", "p50", "p95", "max",
        "late", "vlate", "rssMB"
    );
    for site in sites {
        let all: Vec<&RunResult> = results.iter().filter(|r| r.site == site).collect();
        let good: Vec<&RunResult> = all.iter().copied().filter(|r| r.ok).collect();
        let ok = format!("{}/{}", good.len(), all.len());
        if good.is_empty() {
            let why = all
                .iter()
                .find_map(|r| r.error.clone())
                .unwrap_or_else(|| "failed".into());
            out.push_str(&format!("{site:<12} {ok:>5}  failed: {why}\n"));
            continue;
        }
        let med = |f: fn(&RunResult) -> f64| median(&good.iter().map(|r| f(r)).collect::<Vec<_>>());
        let rss: Vec<f64> = good
            .iter()
            .filter_map(|r| r.rss_kb.map(|k| k as f64))
            .collect();
        let rss = if rss.is_empty() {
            "-".to_string()
        } else {
            format!("{:.0}", median(&rss) / 1024.0)
        };
        out.push_str(&format!(
            "{site:<12} {ok:>5} {:>6.0} {:>6.0} {:>6.0} {:>5.0} {:>6.1} {:>7.0} {:>6.0} {:>6.1} {:>6.1} {:>6.1} {:>5.0} {:>5.0} {:>6}\n",
            med(|r| r.ttfb_ms),
            med(|r| r.dcl_ms),
            med(|r| r.load_ms),
            med(|r| f64::from(r.resources)),
            med(|r| r.bytes as f64) / 1e6,
            med(|r| r.settle_max_gap_ms),
            med(|r| f64::from(r.frames)),
            med(|r| r.p50_ms),
            med(|r| r.p95_ms),
            med(|r| r.max_ms),
            med(|r| f64::from(r.late)),
            med(|r| f64::from(r.very_late)),
            rss,
        ));
    }
    out.push_str(
        "times in ms (ttfb: server answered, dcl: page usable, load: loaded, idle: longest \
         gap between frames while settling; p50/p95/max: scroll frame intervals; late > 25 ms, \
         vlate > 50 ms); frames 0 means rAF did not tick\n",
    );
    out
}

/// The page script: after `load` it idles `SETTLE_MS` (timing the frames), scrolls the
/// page's main scroller for `SCROLL_MS` recording every frame interval, and posts a
/// `PageSample`. Timers end both phases, so a page whose rAF never ticks still reports.
pub(crate) fn bench_script() -> String {
    format!(
        r#"(() => {{
  const afterLoad = (f) =>
    document.readyState === 'complete' ? f() : addEventListener('load', f, {{ once: true }});
  const mainScroller = () => {{
    const root = document.scrollingElement || document.documentElement;
    let best = null, area = 0;
    if (root.scrollHeight - root.clientHeight > 100) {{
      best = root; area = innerWidth * innerHeight;
    }}
    for (const e of document.querySelectorAll('*')) {{
      if (e.scrollHeight - e.clientHeight < 100) continue;
      const o = getComputedStyle(e).overflowY;
      if (o !== 'auto' && o !== 'scroll') continue;
      const a = e.clientWidth * e.clientHeight;
      if (a > area) {{ area = a; best = e; }}
    }}
    return best || root;
  }};
  afterLoad(() => {{
    let ticks = 0, last = null, maxGap = 0, settling = true;
    const settle = (t) => {{
      if (!settling) return;
      ticks++;
      if (last !== null) maxGap = Math.max(maxGap, t - last);
      last = t;
      requestAnimationFrame(settle);
    }};
    requestAnimationFrame(settle);
    setTimeout(() => {{
      settling = false;
      const n = performance.getEntriesByType('navigation')[0] || {{}};
      const res = performance.getEntriesByType('resource');
      const bytes = res.reduce((s, r) => s + (r.transferSize || 0), 0) + (n.transferSize || 0);
      const scroller = mainScroller();
      const half = {SCROLL_MS} / 2;
      const intervals = [];
      let prev = null, start = null, running = true;
      const step = (t) => {{
        if (!running) return;
        if (start === null) start = t;
        if (prev !== null) intervals.push(t - prev);
        prev = t;
        scroller.scrollTop += t - start < half ? 15 : -15;
        requestAnimationFrame(step);
      }};
      requestAnimationFrame(step);
      setTimeout(() => {{
        running = false;
        const tag = scroller.tagName + (scroller.id ? '#' + scroller.id : '');
        window.webkit.messageHandlers.{HANDLER}.postMessage(JSON.stringify({{
          ttfb_ms: n.responseStart || 0,
          dcl_ms: n.domContentLoadedEventEnd || 0,
          load_ms: n.loadEventEnd || 0,
          resources: res.length,
          bytes,
          settle_ticks: ticks,
          settle_max_gap_ms: maxGap,
          intervals,
          scroller: tag,
        }}));
      }}, {SCROLL_MS});
    }}, {SETTLE_MS});
  }});
}})();"#
    )
}
