//! `bench_jack_capture_feed` (ignored, release): the worst call of the JACK input feed with 16
//! taps on one device, against the same taps fed through `DeviceProducer::produce` (the capture
//! thread's path with its drift and latency estimators). Both run in one process, interleaved,
//! with a take that starts two seconds late, which `take_budget` spreads over several calls.
//!
//! `cargo test --release bench_jack_capture_feed -- --ignored --nocapture --test-threads=1`

use std::sync::Arc;
use std::time::Instant;

use super::input::{feed_cycle, DeviceFeed};
use crate::audio_input::{CaptureDevice, DeviceProducer, InputCapture, InputChannels};

const RATE: u32 = 48_000;
const TAPS: usize = 16;
const ROUNDS: usize = 15;
/// Audio before the take starts, and how far back it starts.
const WARM_SECONDS: usize = 3;
const LATE_SECONDS: usize = 2;

fn sample(channel: usize, frame: usize) -> f32 {
    ((frame * (channel + 3)) % 997) as f32 / 997.0 - 0.5
}

enum Path {
    /// The capture thread's path: `produce` with a read time and a latency.
    Old(Box<DeviceProducer>),
    /// The JACK callback's path: `feed_cycle` over port buffers.
    New(Arc<DeviceFeed>),
}

struct Run {
    path: Path,
    taps: Vec<Arc<dyn InputCapture>>,
    quantum: usize,
    frame: usize,
    /// One buffer per port, `quantum` frames.
    ports: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
    popped: Vec<f32>,
}

impl Run {
    fn new(old: bool, quantum: usize) -> Self {
        let (device, producer) = if old {
            CaptureDevice::new(RATE, TAPS, 1024)
        } else {
            CaptureDevice::new_on_output_clock(RATE, TAPS, 1024, 0)
        };
        let taps = (0..TAPS)
            .map(|c| device.test_tap(InputChannels::Mono(c as u8), 1 << 18))
            .collect();
        let path = if old {
            Path::Old(Box::new(producer))
        } else {
            let sources = (0..TAPS).map(|c| vec![b'a' + c as u8]).collect();
            let feed = DeviceFeed::new(producer, sources, (0..TAPS as u32).collect());
            Path::New(Arc::new(
                feed.with_ports((1..=TAPS).map(|p| p as _).collect()),
            ))
        };
        Self {
            path,
            taps,
            quantum,
            frame: 0,
            ports: vec![vec![0.0; quantum]; TAPS],
            interleaved: vec![0.0; quantum * TAPS],
            popped: vec![0.0; 1 << 16],
        }
    }

    /// One cycle; its duration in nanoseconds.
    fn cycle(&mut self) -> u64 {
        let q = self.quantum;
        for (c, port) in self.ports.iter_mut().enumerate() {
            for (k, v) in port.iter_mut().enumerate() {
                *v = sample(c, self.frame + k);
            }
        }
        for (c, port) in self.ports.iter().enumerate() {
            for (k, v) in port.iter().enumerate() {
                self.interleaved[k * TAPS + c] = *v;
            }
        }
        let started = Instant::now();
        match &self.path {
            Path::Old(_) => {}
            Path::New(feed) => {
                let ports = &self.ports;
                feed_cycle(
                    std::slice::from_ref(feed),
                    q,
                    self.frame as u64,
                    &|p| ports[p as usize - 1].as_ptr(),
                    &|| {},
                );
            }
        }
        if let Path::Old(producer) = &mut self.path {
            let read_ns = (self.frame + q) as u64 * 1_000_000_000 / u64::from(RATE);
            producer.produce(&self.interleaved, read_ns, 0);
        }
        let took = started.elapsed().as_nanos() as u64;
        self.frame += q;
        for tap in &self.taps {
            while tap.pop_take(&mut self.popped) > 0 {}
        }
        took
    }

    /// Warm up, start every take two seconds back, and return the worst call of the catch-up.
    fn worst_with_late_take(&mut self) -> u64 {
        let warm = WARM_SECONDS * RATE as usize / self.quantum;
        for _ in 0..warm {
            self.cycle();
        }
        let start = (self.frame - LATE_SECONDS * RATE as usize) as u64;
        for tap in &self.taps {
            tap.begin_take(start);
        }
        let catch_up = LATE_SECONDS * RATE as usize / self.quantum;
        (0..catch_up).map(|_| self.cycle()).max().unwrap_or(0)
    }
}

#[test]
#[ignore = "benchmark; run by hand in release"]
fn bench_jack_capture_feed() {
    for quantum in [128, 1024] {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for _ in 0..ROUNDS {
            // Interleaved, so a clock swing hits both.
            old.push(Run::new(true, quantum).worst_with_late_take());
            new.push(Run::new(false, quantum).worst_with_late_take());
        }
        let summary = |v: &mut Vec<u64>| {
            v.sort_unstable();
            (v[v.len() / 2], *v.last().unwrap())
        };
        let (old_median, old_max) = summary(&mut old);
        let (new_median, new_max) = summary(&mut new);
        println!(
            "[bench] quantum {quantum}, {TAPS} taps, take 2 s late, worst call of the catch-up over \
             {ROUNDS} rounds: old (produce) median {old_median} ns, max {old_max} ns; new \
             (feed_cycle) median {new_median} ns, max {new_max} ns"
        );
    }
}
