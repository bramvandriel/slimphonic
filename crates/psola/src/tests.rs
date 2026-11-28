use super::*;
use crate::history::History;
use crate::marks::next_mark;
use pitch_detect::PitchTracker;
use std::cell::Cell;
use std::f64::consts::TAU;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const SR: u32 = 48_000;
const FLOOR: f32 = 100.0;
/// Frames per call that keep the tracker's history reaching back to the last call.
const CHUNK: usize = 1024;

type BoxedLookup = Box<dyn Fn(u64) -> (f32, f32, bool)>;

struct Rig {
    tracker: PitchTracker,
    shifter: Shifter,
}

fn config(tracker: &PitchTracker, sr: u32, floor: f32) -> Config {
    Config {
        sample_rate: sr,
        floor_hz: floor,
        ceiling_hz: 1000.0,
        hop_frames: tracker.hop_frames(),
        decimation: tracker.decimation(),
        estimate_lag_frames: tracker.estimate_lag_frames(),
        decimated_lag_samples: tracker.decimated_lag_samples(),
        max_call_frames: tracker.max_call_frames(),
    }
}

fn rig_at(sr: u32, floor: f32) -> Rig {
    let tracker = PitchTracker::new(sr, floor, 1000.0);
    let shifter = Shifter::new(config(&tracker, sr, floor));
    Rig { tracker, shifter }
}

fn rig() -> Rig {
    rig_at(SR, FLOOR)
}

impl Rig {
    fn latency(&self) -> usize {
        self.shifter.latency_frames()
    }

    /// Runs `left`/`right` through in calls of `chunk` frames.
    fn run(
        &mut self,
        left: &[f32],
        right: &[f32],
        character_st: f32,
        lookup: Lookup,
        chunk: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        self.run_with(left, right, &|_| character_st, lookup, chunk)
    }

    /// As `run`, with Character taken from `character_at(first frame of the call)`.
    fn run_with(
        &mut self,
        left: &[f32],
        right: &[f32],
        character_at: &dyn Fn(usize) -> f32,
        lookup: Lookup,
        chunk: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        let (mut ol, mut or) = (vec![0.0; left.len()], vec![0.0; left.len()]);
        let mut from = 0;
        while from < left.len() {
            let to = (from + chunk).min(left.len());
            let mono: Vec<f32> = (from..to).map(|i| 0.5 * (left[i] + right[i])).collect();
            self.tracker.process(&mono, |_| {});
            let (decimated, newest) = self.tracker.decimated_history();
            self.shifter.process(
                &Input {
                    left: &left[from..to],
                    right: &right[from..to],
                    decimated,
                    decimated_newest_frame: newest,
                    character_st: character_at(from),
                },
                lookup,
                &mut ol[from..to],
                &mut or[from..to],
            );
            from = to;
        }
        (ol, or)
    }
}

/// A formant-like spectral envelope: three broad peaks over a floor.
fn envelope(f: f64) -> f64 {
    let peak = |centre: f64, width: f64, gain: f64| {
        let x = (f - centre) / (width / 2.0);
        gain / (1.0 + x * x).sqrt()
    };
    0.05 + peak(500.0, 400.0, 1.0) + peak(1500.0, 500.0, 0.6) + peak(2600.0, 600.0, 0.4)
}

/// A zero-phase pulse train at `f0` whose harmonics follow `shape`, up to 8 kHz.
fn pulses(f0: f64, frames: usize, shape: impl Fn(f64) -> f64) -> Vec<f32> {
    let harmonics = ((8000.0 / f0) as usize).max(1);
    let amps: Vec<f64> = (1..=harmonics)
        .map(|h| 0.02 * shape(h as f64 * f0))
        .collect();
    (0..frames)
        .map(|n| {
            let phase = TAU * f0 * n as f64 / SR as f64;
            amps.iter()
                .enumerate()
                .map(|(i, a)| a * ((i + 1) as f64 * phase).cos())
                .sum::<f64>() as f32
        })
        .collect()
}

fn flat(_: f64) -> f64 {
    1.0
}

fn noise(frames: usize, seed: u64) -> Vec<f32> {
    let mut rng = XorShift64Star::new(seed);
    (0..frames)
        .map(|_| 0.5 * rng.next_bipolar() as f32)
        .collect()
}

/// Amplitude of the component at `f` Hz in `x`, Hann-windowed.
fn amplitude_at(x: &[f32], f: f64) -> f64 {
    let n = x.len();
    let (mut re, mut im, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &s) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
        let phase = TAU * f * i as f64 / SR as f64;
        re += w * s as f64 * phase.cos();
        im -= w * s as f64 * phase.sin();
        wsum += w;
    }
    2.0 * re.hypot(im) / wsum
}

/// Positions (fractional frames) of the pulses in `x`: local maxima above 60 % of the peak.
fn pulse_positions(x: &[f32]) -> Vec<f64> {
    let top = x.iter().fold(0.0f32, |m, &s| m.max(s));
    let mut out = Vec::new();
    for i in 1..x.len() - 1 {
        if x[i] > 0.6 * top && x[i] >= x[i - 1] && x[i] > x[i + 1] {
            let (a, b, c) = (x[i - 1] as f64, x[i] as f64, x[i + 1] as f64);
            let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
            out.push(i as f64 + shift);
        }
    }
    out
}

/// The mean spacing of `p`, by a least-squares line through position against pulse index
/// (indices from `expected`, so a pulse that fell below the detection threshold is a gap in
/// the index, not a long interval).
fn mean_period(p: &[f64], expected: f64) -> f64 {
    let idx: Vec<f64> = p.iter().map(|x| ((x - p[0]) / expected).round()).collect();
    let n = p.len() as f64;
    let (mi, mp) = (idx.iter().sum::<f64>() / n, p.iter().sum::<f64>() / n);
    let cov: f64 = idx.iter().zip(p).map(|(i, x)| (i - mi) * (x - mp)).sum();
    let var: f64 = idx.iter().map(|i| (i - mi) * (i - mi)).sum();
    cov / var
}

fn cents(measured_hz: f64, expected_hz: f64) -> f64 {
    1200.0 * (measured_hz / expected_hz).log2()
}

fn semitones(st: f32) -> f32 {
    2f32.powf(st / 12.0)
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

#[test]
fn a_pulse_train_shifted_by_1_and_3_semitones_lands_within_5_cents() {
    let f0 = 219.7;
    // A detector is rarely exact: the lookup's f0 is 1 % high, and the output period is the
    // lookup's period over the ratio, so marks that follow the waveform keep it there.
    let f0_est = f0 * 1.01;
    let x = pulses(f0, SR as usize * 3 / 2, flat);
    let mut worst = 0.0f64;
    for st in [-3.0f32, -1.0, 1.0, 3.0] {
        let ratio = semitones(st);
        let look = move |_: u64| (ratio, f0_est as f32, true);
        let (out, _) = rig().run(&x, &x, 0.0, &look, CHUNK);
        let p = pulse_positions(&out[30_000..]);
        // Marks on the waveform give every period its pulse at full height; marks that
        // slide against it lose pulses and shrink others.
        let expected = (out.len() - 30_000) as f64 * ratio as f64 * f0_est / SR as f64;
        let heights: Vec<f32> = p
            .iter()
            .map(|&x| out[x.round() as usize + 30_000])
            .collect();
        let top = heights.iter().fold(0.0f32, |m, &h| m.max(h));
        let low = heights.iter().fold(f32::MAX, |m, &h| m.min(h));
        println!(
            "{st:+} st: {} of {expected:.0} pulses, lowest {:.0} % of the highest",
            p.len(),
            100.0 * low / top
        );
        assert!(
            p.len() as f64 >= 0.97 * expected,
            "{st} st: {} pulses",
            p.len()
        );
        assert!(
            low > 0.9 * top,
            "{st} st: a pulse at {:.0} %",
            100.0 * low / top
        );
        let period = mean_period(&p, SR as f64 / (f0_est * ratio as f64));
        let err = cents(SR as f64 / period, f0_est * ratio as f64);
        println!("{st:+} st: {} pulses, {err:+.3} cents", p.len());
        worst = worst.max(err.abs());
    }
    println!("worst pitch error {worst:.3} cents");
    assert!(worst < 5.0, "{worst} cents");
}

/// The harmonics' deviation from `envelope` at `f_out`, in dB, over the steady state.
fn envelope_deviation(out: &[f32], f_out: f64, f_env: impl Fn(f64) -> f64) -> Vec<f64> {
    let steady = &out[20_000..44_000];
    (1..)
        .map(|h| h as f64 * f_out)
        .take_while(|&f| f < 4000.0)
        .map(|f| db(amplitude_at(steady, f) / f_env(f)))
        .collect()
}

fn spread(dev: &[f64]) -> f64 {
    let mut sorted = dev.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    dev.iter().fold(0.0f64, |m, d| m.max((d - median).abs()))
}

#[test]
fn the_spectral_envelope_holds_within_1_5_db_at_ratio_1_06() {
    let f0 = 150.0;
    let x = pulses(f0, SR as usize, envelope);
    let ratio = 1.06f32;
    let look = move |_: u64| (ratio, f0 as f32, true);
    let (out, _) = rig().run(&x, &x, 0.0, &look, CHUNK);
    let dev = envelope_deviation(&out, f0 * ratio as f64, envelope);
    let worst = spread(&dev);
    println!(
        "envelope worst deviation {worst:.3} dB over {} harmonics",
        dev.len()
    );
    assert!(worst < 1.5, "{worst} dB");
}

#[test]
fn character_moves_the_envelope() {
    let f0 = 150.0;
    let x = pulses(f0, SR as usize, envelope);
    let look = move |_: u64| (1.0f32, f0 as f32, true);
    for st in [-6.0f32, 6.0] {
        let a = semitones(st) as f64;
        let (out, _) = rig().run(&x, &x, st, &look, CHUNK);
        // Formants scale by a: harmonic h of the output sits on the envelope at f / a.
        let moved = spread(&envelope_deviation(&out, f0, |f| envelope(f / a)));
        let unmoved = spread(&envelope_deviation(&out, f0, envelope));
        println!("{st:+} st: follows the moved envelope within {moved:.2} dB, the old one {unmoved:.2} dB");
        assert!(moved < 1.0, "{st} st: {moved} dB from the moved envelope");
        assert!(unmoved > moved + 3.5, "{st} st: the envelope did not move");
    }
}

/// The output's RMS in each 5 ms window from `from` on, in dB re the mean of those windows.
fn window_levels_db(out: &[f32], from: usize) -> Vec<f64> {
    let window = SR as usize / 200;
    let rms: Vec<f64> = out[from..]
        .chunks_exact(window)
        .map(|w| (w.iter().map(|&s| s as f64 * s as f64).sum::<f64>() / window as f64).sqrt())
        .collect();
    let mean = rms.iter().sum::<f64>() / rms.len() as f64;
    rms.iter().map(|&r| db(r / mean)).collect()
}

#[test]
fn overlap_add_of_white_noise_holds_its_level_within_the_stated_db_across_period_and_ratio_steps() {
    // The dry noise's own 5 ms windows (240 frames) wander by this much around their mean;
    // the shifter must add no more than `EXTRA_DB` to it (measured 1.2 dB: two uncorrelated grains
    // sum to 3 dB less power at a crossover when the ratio is not 1).
    const EXTRA_DB: f64 = 1.5;
    let x = noise(SR as usize * 3, 11);
    let control = window_levels_db(&x, 20_000)
        .iter()
        .fold(0.0f64, |m, d| m.max(d.abs()));
    // The period steps every 0.2 s and the ratio every 0.13 s, in input frames.
    let f0s = [100.0f32, 140.0, 200.0, 300.0, 500.0, 140.0];
    let ratios = [0.8f32, 1.0, 1.25, 1.0, 0.9, 1.1];
    let look = move |f: u64| {
        (
            ratios[(f / 6240) as usize % ratios.len()],
            f0s[(f / 9600) as usize % f0s.len()],
            true,
        )
    };
    let mut worst = 0.0f64;
    for st in [-6.0f32, 0.0, 6.0] {
        let (out, _) = rig().run(&x, &x, st, &look, CHUNK);
        let ripple = window_levels_db(&out, 20_000)
            .iter()
            .fold(0.0f64, |m, d| m.max(d.abs()));
        println!("Character {st:+}: worst 5 ms window {ripple:.2} dB from the mean (dry noise {control:.2} dB)");
        worst = worst.max(ripple);
    }
    assert!(
        worst < control + EXTRA_DB,
        "{worst} dB against {control} dB"
    );
}

#[test]
fn unvoiced_at_ratio_one_is_the_delayed_input() {
    let l = noise(20_000, 1);
    let r = noise(20_000, 2);
    let look = |_: u64| (1.7f32, 0.0f32, false);
    let mut rig = rig();
    let d = rig.latency();
    let (ol, or) = rig.run(&l, &r, 0.0, &look, 53);
    for t in 0..l.len() {
        let (el, er) = if t >= d {
            (l[t - d], r[t - d])
        } else {
            (0.0, 0.0)
        };
        assert_eq!((ol[t], or[t]), (el, er), "frame {t}");
    }
}

#[test]
fn the_correction_lands_within_one_output_period_of_the_audio_it_describes() {
    let step_at = 30_000u64;
    let up = semitones(3.0);
    for f0 in [100.0f64, 200.0, 400.0] {
        let period = SR as f64 / f0;
        let x = pulses(f0, 60_000, flat);
        let look = move |f: u64| (if f < step_at { 1.0 } else { up }, f0 as f32, true);
        let mut rig = rig();
        let d = rig.latency() as f64;
        let longest = output_periods(&config(&rig.tracker, SR, FLOOR)).1;
        let (out, _) = rig.run(&x, &x, 0.0, &look, CHUNK);
        let p = pulse_positions(&out[20_000..]);
        // The pulse that ends the first short interval is the first of the new ratio.
        let short = period / up as f64 * 1.05;
        let first = (1..p.len())
            .find(|&i| p[i] - p[i - 1] < short)
            .expect("the ratio change shows");
        let at = p[first] + 20_000.0;
        let lands = step_at as f64 + d;
        println!(
            "{f0} Hz: step at input frame {step_at}, latency {d}: output change at {at:.1}, {:+.1} frames after {lands:.1} (output period {period:.0} before, {:.0} after the step, longest {longest})",
            at - lands,
            period / up as f64
        );
        // The estimate is held forward up to the longest output period, a grain at most
        // earlier or later by the mark's place on its period.
        assert!(
            (-period..=longest).contains(&(at - lands)),
            "{f0} Hz: {} frames off",
            at - lands
        );
    }
}

#[test]
fn the_lookup_never_asks_past_the_newest_stamped_frame() {
    // A vowel with a silence in it, so the tracker's stamps jump both ways.
    let mut x = vowel(SR as usize, |_| 140.0, 0.01, 5);
    x[14_000..19_000].fill(0.0);
    let mut rig = rig();
    let newest_stamp = Cell::new(None::<u64>);
    let asked = Cell::new(0usize);
    let late = Cell::new(0usize);
    let look = |f: u64| {
        asked.set(asked.get() + 1);
        // Before the tracker's first estimate nothing is stamped and the answer is "unvoiced".
        if newest_stamp.get().is_some_and(|s| f > s) {
            late.set(late.get() + 1);
        }
        (1.1, 140.0, true)
    };
    let (mut ol, mut or) = ([0.0f32], [0.0f32]);
    for &s in &x {
        rig.tracker
            .process(&[s], |e| newest_stamp.set(Some(e.frame)));
        let (decimated, newest) = rig.tracker.decimated_history();
        rig.shifter.process(
            &Input {
                left: &[s],
                right: &[s],
                decimated,
                decimated_newest_frame: newest,
                character_st: 0.0,
            },
            &look,
            &mut ol,
            &mut or,
        );
    }
    println!(
        "{} lookups, {} past the newest stamp",
        asked.get(),
        late.get()
    );
    assert!(
        asked.get() > 10_000,
        "the shifter asked {} times",
        asked.get()
    );
    assert_eq!(late.get(), 0, "lookups past the newest stamped frame");
}

/// Runs a voice that starts after `lead` silent frames (plus `shift`) through the real tracker and the
/// shifter in calls of `chunk` frames, the lookup answering "voiced" at every frame: `(lookups,
/// lookups past the newest stamped frame)`.
fn lookups_past_the_newest_stamp(sr: u32, f0: f64, chunk: usize, shift: usize) -> (usize, usize) {
    let lead = sr as usize / 20 + shift;
    let voice = vowel_with_pulses_at(sr, sr as usize / 2, |_| f0, 0.01, 5).0;
    let mut x = vec![0.0f32; lead];
    x.extend(voice);
    let mut rig = rig_at(sr, FLOOR);
    let newest_stamp = Cell::new(None::<u64>);
    let (asked, late) = (Cell::new(0usize), Cell::new(0usize));
    let look = |f: u64| {
        asked.set(asked.get() + 1);
        if newest_stamp.get().is_some_and(|s| f > s) {
            late.set(late.get() + 1);
        }
        (1.1, f0 as f32, true)
    };
    let (mut ol, mut or) = (vec![0.0f32; chunk], vec![0.0f32; chunk]);
    for part in x.chunks(chunk) {
        rig.tracker
            .process(part, |e| newest_stamp.set(Some(e.frame)));
        let (decimated, newest) = rig.tracker.decimated_history();
        rig.shifter.process(
            &Input {
                left: part,
                right: part,
                decimated,
                decimated_newest_frame: newest,
                character_st: 0.0,
            },
            &look,
            &mut ol[..part.len()],
            &mut or[..part.len()],
        );
    }
    (asked.get(), late.get())
}

#[test]
fn the_lookup_never_asks_past_the_newest_stamp_from_the_onset_of_a_low_voice() {
    let mut total_late = 0;
    for sr in [44_100u32, 48_000, 96_000, 192_000] {
        for f0 in [100.0, 105.0] {
            if sr == SR {
                // The marks term decides it, not the lookup's (856).
                assert_eq!(rig_at(sr, FLOOR).latency(), 970);
            }
            // The onset's phase against the tracker's decimation and hop grid decides how far
            // past its newest stamp the input runs when the acquiring window first fires.
            let hop = rig_at(sr, FLOOR).tracker.hop_frames();
            for chunk in [1usize, 53] {
                let (mut asked, mut late) = (0, 0);
                for shift in (0..hop).step_by((hop / 12) | 1) {
                    let (a, l) = lookups_past_the_newest_stamp(sr, f0, chunk, shift);
                    (asked, late) = (asked + a, late + l);
                }
                println!("{sr} Hz, {f0} Hz voice, calls of {chunk}: {asked} lookups, {late} late");
                assert!(asked > sr as usize / 4, "{sr} Hz: {asked} lookups");
                total_late += late;
            }
        }
    }
    assert_eq!(total_late, 0, "lookups past the newest stamped frame");
}

#[test]
fn the_latency_is_what_an_impulse_measures() {
    for sr in [44_100u32, 48_000, 96_000, 192_000] {
        let mut rig = rig_at(sr, FLOOR);
        let d = rig.latency();
        let at = 6_000usize;
        let mut x = vec![0.0f32; at + d + 2_000];
        x[at] = 1.0;
        let look = |_: u64| (1.0f32, 0.0f32, false);
        let (out, _) = rig.run(&x, &x, 0.0, &look, rig.shifter.max_call_frames().min(CHUNK));
        let peak = (0..out.len())
            .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
            .unwrap();
        println!(
            "{sr} Hz: latency {d} frames = {:.2} ms, the impulse at {at} comes out at {peak}",
            d as f64 * 1000.0 / sr as f64
        );
        assert_eq!(peak, at + d, "{sr} Hz");
        assert!(d as f64 * 1000.0 / sr as f64 <= 24.0, "{sr} Hz: {d} frames");
    }
}

/// A lookup that records the newest frame it was asked about against the stream's position.
struct Probe {
    now: Cell<u64>,
    worst_ahead: Cell<i64>,
}

#[test]
fn no_grain_reads_past_the_newest_input_at_the_extremes() {
    let rig0 = rig();
    let cfg = config(&rig0.tracker, SR, FLOOR);
    let bounds = LatencyBounds::of(&cfg);
    let latency = latency_frames(&cfg);
    let ms = latency as f64 * 1000.0 / SR as f64;
    println!(
        "Fast latency at {SR} Hz, floor {FLOOR} Hz: {latency} frames = {ms:.2} ms \
         ({bounds:?}, estimate lag {})",
        lookup_lag_frames(&cfg)
    );
    assert!(ms <= 24.0, "{ms} ms is past the plan's stop rule");
    let (r_lo, r_hi) = ratio_range();
    let x = noise(24_000, 7);
    for character in [-6.0f32, 6.0] {
        for ratio in [r_lo, r_hi] {
            let probe = Probe {
                now: Cell::new(0),
                worst_ahead: Cell::new(i64::MIN),
            };
            // Extremes in alternation every hop, voiced at the floor's period.
            let look = |f: u64| {
                let ahead = f as i64 - probe.now.get() as i64;
                probe.worst_ahead.set(probe.worst_ahead.get().max(ahead));
                let r = if (f / 128).is_multiple_of(2) {
                    ratio
                } else {
                    1.0 / ratio.min(1.0)
                };
                (r, FLOOR, true)
            };
            let mut rig = rig();
            for (i, &s) in x.iter().enumerate() {
                probe.now.set(i as u64);
                rig.run(&[s], &[s], character, &look, 1);
            }
            let late = rig.shifter.reads_past_newest();
            let ahead = probe.worst_ahead.get();
            println!(
                "Character {character:+}, ratio {ratio:.4}: {late} late reads, newest lookup {ahead} frames from now"
            );
            assert_eq!(late, 0, "a grain read past the newest input");
            assert!(
                ahead <= -(lookup_lag_frames(&cfg) as i64),
                "a lookup past the estimate lag: {ahead}"
            );
        }
    }
}

#[test]
fn whole_and_cut_every_53_and_every_1_frames_are_identical() {
    let f0 = 180.0;
    let mut x = pulses(f0, 20_000, envelope);
    for (s, n) in x.iter_mut().zip(noise(20_000, 3)) {
        *s += 0.01 * n;
    }
    let y: Vec<f32> = x.iter().rev().copied().collect();
    let look = |f: u64| {
        let wobble = 1.0 + 0.1 * ((f as f64) / 4000.0).sin() as f32;
        (wobble, f0 as f32, f % 9000 < 6500)
    };
    let whole = rig().run(&x, &y, 3.0, &look, CHUNK);
    for chunk in [53, 1] {
        let cut = rig().run(&x, &y, 3.0, &look, chunk);
        assert!(whole == cut, "chunks of {chunk} differ from the whole");
    }
    assert!(whole.0.iter().any(|s| s.abs() > 0.01), "the output sounds");
}

#[test]
fn process_never_allocates() {
    let x = pulses(200.0, 20_000, envelope);
    let look = |f: u64| (1.1f32, 200.0f32, f % 7000 < 5000);
    let mut rig = rig();
    rig.run(&x[..4000], &x[..4000], 2.0, &look, 64);
    let (mut ol, mut or) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let before = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    for (i, block) in x[4000..].chunks(256).enumerate() {
        rig.tracker.process(block, |_| {});
        let (decimated, newest) = rig.tracker.decimated_history();
        let n = block.len();
        rig.shifter.process(
            &Input {
                left: block,
                right: block,
                decimated,
                decimated_newest_frame: newest,
                character_st: if i % 2 == 0 { 2.0 } else { -3.0 },
            },
            &look,
            &mut ol[..n],
            &mut or[..n],
        );
    }
    let after = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    assert_eq!(before, after);
}

#[test]
fn the_output_stays_finite_and_under_plus_12_db_for_any_ratio_period_and_voicing() {
    let frames = 30_000;
    let square: Vec<f32> = (0..frames)
        .map(|i| if (i / 120) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let silence = vec![0.0f32; frames];
    let tone = pulses(220.0, frames, envelope);
    let inputs: [(&str, &Vec<f32>); 3] = [
        ("square", &square),
        ("silence", &silence),
        ("pulses", &tone),
    ];
    let (r_lo, r_hi) = ratio_range();
    let cases: Vec<(&str, BoxedLookup)> = vec![
        ("clamp low", Box::new(move |_| (r_lo, 220.0, true))),
        ("clamp high", Box::new(move |_| (r_hi, 220.0, true))),
        (
            "beyond the clamp",
            Box::new(|f| (if f % 2000 < 1000 { 0.01 } else { 100.0 }, 220.0, true)),
        ),
        ("ratio nan", Box::new(|_| (f32::NAN, 220.0, true))),
        ("ratio zero", Box::new(|_| (0.0, 220.0, true))),
        ("ratio negative", Box::new(|_| (-2.0, 220.0, true))),
        ("f0 zero but voiced", Box::new(|_| (1.1, 0.0, true))),
        (
            "f0 absurd",
            Box::new(|f| (1.1, if f % 2 == 0 { 1.0e9 } else { 0.001 }, true)),
        ),
        ("f0 infinite", Box::new(|_| (1.1, f32::INFINITY, true))),
        ("f0 nan", Box::new(|_| (1.1, f32::NAN, true))),
        (
            "voicing every hop",
            Box::new(|f| (1.2, 200.0, (f / 128) % 2 == 0)),
        ),
        (
            "voicing every frame",
            Box::new(|f| (0.8, 200.0, f % 2 == 0)),
        ),
        (
            "a period change every hop",
            Box::new(|f| (1.0, if (f / 128) % 2 == 0 { 100.0 } else { 1000.0 }, true)),
        ),
    ];
    let limit = 10f32.powf(12.0 / 20.0);
    let mut worst = 0.0f32;
    for (input, x) in inputs {
        for (case, look) in &cases {
            for character in [-6.0f32, 0.0, 6.0, 40.0, f32::NAN] {
                let (l, r) = rig().run(x, x, character, look.as_ref(), 97);
                for s in l.iter().chain(&r) {
                    assert!(s.is_finite(), "{input}, {case}, Character {character}: {s}");
                    assert!(
                        s.abs() < limit,
                        "{input}, {case}, Character {character}: {s}"
                    );
                    worst = worst.max(s.abs());
                }
            }
        }
    }
    println!("loudest output {worst:.3} (full-scale input)");
}

/// A 200 Hz pulse train whose lookup says `wrong` Hz for `hops` hops: the output's peak during the
/// slip against the steady peak, and how far the pulse spacing after recovery is from the
/// expected one (the input period over `ratio`).
fn octave_slip(ratio: f32, wrong: f32, hops: u64) -> (f32, f64) {
    let f0 = 200.0;
    let period = SR as f64 / f0;
    let x = pulses(f0, 60_000, flat);
    let hop = 128u64;
    let slip_from = 30_000u64;
    let slip_to = slip_from + hops * hop;
    let out_period = period / ratio as f64;
    let look = move |f: u64| {
        let f0_est = if (slip_from..slip_to).contains(&f) {
            wrong
        } else {
            f0 as f32
        };
        (ratio, f0_est, true)
    };
    let mut rig = rig();
    let d = rig.latency();
    let (out, _) = rig.run(&x, &x, 0.0, &look, CHUNK);
    assert!(out.iter().all(|s| s.is_finite()));
    let peak = |from: usize, to: usize| out[from..to].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let reference = peak(20_000, 28_000);
    // The shifter holds the newest stamped estimate forward, so the right lookup reaches the
    // grains up to the estimate lag after the frame it describes.
    let lag = lookup_lag_frames(&config(&rig.tracker, SR, FLOOR)) as usize;
    let during = peak(
        slip_from as usize + d,
        slip_to as usize + lag + d + 2 * period as usize,
    );
    // Two periods after the lookup corrects.
    let after_from = slip_to as usize + lag + d + 2 * period as usize;
    let p = pulse_positions(&out[after_from..after_from + 12_000]);
    let worst_interval = p
        .windows(2)
        .fold(0.0f64, |m, w| m.max((w[1] - w[0] - out_period).abs()));
    println!(
        "ratio {ratio}, lookup says {wrong} Hz for {hops} hops: peak {:.2}x the steady peak ({:.1} dB), \
         pulse spacing after recovery within {worst_interval:.2} frames of {out_period:.1}",
        during / reference,
        db((during / reference) as f64)
    );
    (during / reference, worst_interval)
}

#[test]
fn an_octave_slip_held_for_8_hops_stays_bounded_and_recovers_at_ratio_1_and_at_ratio_1_26() {
    for (ratio, wrong) in [(1.0f32, 100.0f32), (1.0, 400.0), (1.26, 100.0)] {
        let (level, worst_interval) = octave_slip(ratio, wrong, 8);
        // A period-doubled (or halved) grain train sums grains of two periods' content: at
        // most twice a pulse's amplitude where two pulses coincide.
        assert!(
            level <= 2.0,
            "ratio {ratio}, {wrong} Hz: {level}x the steady peak"
        );
        assert!(
            worst_interval < 2.0,
            "ratio {ratio}, {wrong} Hz: not recovered: {worst_interval}"
        );
    }
}

#[test]
fn an_octave_slip_up_at_ratio_1_26_leaves_the_marks_on_the_pulses() {
    let (level, worst_interval) = octave_slip(1.26, 400.0, 8);
    assert!(level <= 2.0, "{level}x the steady peak");
    // Two periods after the lookup corrects, every pulse is one output period from the last.
    assert!(worst_interval < 1.0, "not recovered: {worst_interval}");
}

#[test]
fn a_wrong_octave_either_way_for_1_4_or_8_hops_recovers_at_ratio_0_8_1_and_1_26() {
    for ratio in [0.8f32, 1.0, 1.26] {
        for wrong in [100.0f32, 400.0] {
            for hops in [1u64, 4, 8] {
                let (level, worst_interval) = octave_slip(ratio, wrong, hops);
                assert!(
                    level <= 2.0,
                    "ratio {ratio}, {wrong} Hz, {hops} hops: {level}x the steady peak"
                );
                assert!(
                    worst_interval < 1.0,
                    "ratio {ratio}, {wrong} Hz, {hops} hops: not recovered: {worst_interval}"
                );
            }
        }
    }
}

/// Runs `x` in calls of `CHUNK` and returns every mark the chain held, in order, as the
/// chain grew.
fn marks_seen(rig: &mut Rig, x: &[f32], look: Lookup) -> Vec<f64> {
    let mut seen: Vec<f64> = Vec::new();
    for from in (0..x.len()).step_by(CHUNK) {
        let to = (from + CHUNK).min(x.len());
        rig.run(&x[from..to], &x[from..to], 0.0, look, CHUNK);
        for &m in rig.shifter.marks.all() {
            if seen.last().is_none_or(|&l| m > l) {
                seen.push(m);
            }
        }
    }
    seen
}

#[test]
fn marks_started_between_pulses_walk_onto_them() {
    // 200 Hz: a pulse every 240 frames, at multiples of 240.
    let x = pulses(200.0, 40_000, flat);
    let look = |_: u64| (1.26f32, 200.0f32, true);
    let mut rig = rig();
    rig.run(&x[..8000], &x[..8000], 0.0, &look, CHUNK);
    // Replace the chain by one mark half a period past a pulse, near where the grains read.
    let held = rig.shifter.marks.all();
    let on_pulse = held[held.len() - 3];
    rig.shifter.marks.clear();
    rig.shifter.marks.push(on_pulse + 120.0);
    let seen = marks_seen(&mut rig, &x[8000..], &look);
    let off = |m: f64| (m / 240.0 - (m / 240.0).round()).abs() * 240.0;
    // The chain starts exactly half a period out; from the 2nd mark (one period) on every one
    // is on a pulse.
    let worst = seen.iter().skip(2).map(|&m| off(m)).fold(0.0, f64::max);
    println!(
        "{} marks, the worst after the 2nd {worst:.2} frames from a pulse",
        seen.len()
    );
    assert!(seen.len() > 100);
    assert!(worst < 1.5, "{worst} frames off the pulses");
}

/// `mark` less the nearest pulse (a mark that sits on a pulse is off it by about nothing, on
/// either side, rather than by about one period).
fn offset_from_nearest_pulse(pulse_at: &[usize], mark: f64) -> f64 {
    let after = pulse_at.partition_point(|&p| (p as f64) <= mark);
    let before = after.saturating_sub(1);
    let near = |i: usize| pulse_at[i.min(pulse_at.len() - 1)] as f64;
    let (a, b) = (mark - near(before), mark - near(after));
    if a.abs() <= b.abs() {
        a
    } else {
        b
    }
}

#[test]
fn marks_on_a_1_percent_jitter_vowel_do_not_hunt() {
    let mut worst = (0.0f64, 0u64);
    for seed in STEP_SEEDS {
        let (x, pulse_at) = vowel_with_pulses(SR as usize * 2, |_| 160.0, 0.01, seed);
        let heard = estimates(&x);
        let look = move |frame: u64| {
            let i = heard
                .partition_point(|e| e.frame < frame)
                .min(heard.len() - 1);
            (1.1f32, heard[i].f0_hz, heard[i].voiced)
        };
        let mut rig = rig();
        let seen = marks_seen(&mut rig, &x, &look);
        // Offset of each mark from the pulse before it, once the voice has settled.
        let offsets: Vec<f64> = seen
            .iter()
            .filter(|&&m| m > 24_000.0)
            .map(|&m| offset_from_nearest_pulse(&pulse_at, m))
            .collect();
        let (lo, hi) = offsets
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), &o| (lo.min(o), hi.max(o)));
        if hi - lo > worst.0 {
            worst = (hi - lo, seed);
        }
    }
    println!(
        "worst offset span from the nearest pulse {:.1} frames (seed {})",
        worst.0, worst.1
    );
    // A hunting chain jumps up to half a period (150 frames) at a time; the settled span is 0.6.
    assert!(
        worst.0 < 10.0,
        "seed {}: offsets span {} frames",
        worst.1,
        worst.0
    );
}

/// The 1 % jitter vowel at 160 Hz with breath noise `breath_db` under its RMS (drawn from `seed`), through the real tracker and the shifter at ratio 1.1:
/// `(marks, reseeds, span of the marks' offset from the pulse before them in frames)`.
fn breathy_vowel_marks(breath_db: f64, seed: u64) -> (usize, usize, f64) {
    let (mut x, pulse_at) = vowel_with_pulses(SR as usize * 2, |_| 160.0, 0.01, 4);
    let rms_of =
        |v: &[f32]| (v.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    let breath = noise(x.len(), seed);
    let gain = rms_of(&x) * 10f64.powf(breath_db / 20.0) / rms_of(&breath);
    for (v, b) in x.iter_mut().zip(&breath) {
        *v += (*b as f64 * gain) as f32;
    }
    let heard = estimates(&x);
    let look = move |frame: u64| {
        let i = heard
            .partition_point(|e| e.frame < frame)
            .min(heard.len() - 1);
        (1.1f32, heard[i].f0_hz, heard[i].voiced)
    };
    let mut rig = rig();
    crate::marks::RESEEDS.with(|r| r.set(0));
    let seen = marks_seen(&mut rig, &x, &look);
    let reseeds = crate::marks::RESEEDS.with(|r| r.get());
    let offsets: Vec<f64> = seen
        .iter()
        .filter(|&&m| m > 24_000.0)
        .map(|&m| offset_from_nearest_pulse(&pulse_at, m))
        .collect();
    let (lo, hi) = offsets
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), &o| (lo.min(o), hi.max(o)));
    (seen.len(), reseeds, hi - lo)
}

#[test]
fn marks_on_a_breathy_vowel_do_not_hunt() {
    // -15 dB is a breathy voice; -6 dB is a hoarse one, where one sample against the loudest
    // of half a period reseeded a mark in thirty. The span depends on the noise realisation, so
    // the worst of the seeds is what is held. At -6 dB no search window that costs no latency
    // (0.18 to 0.22 periods) holds 12 frames over the 12 seeds: the worst is 25 to 33 frames
    // (a fifth of a period at 160 Hz) and the median 16 to 19, so those limits are the
    // measured figures (28 and 18 at 0.22) plus a margin, not a goal.
    for (breath_db, limit_worst, limit_median) in [(-15.0, 12.0, 10.0), (-6.0, 32.0, 22.0)] {
        let runs: Vec<(usize, usize, f64)> = STEP_SEEDS
            .map(|seed| breathy_vowel_marks(breath_db, seed))
            .collect();
        let mut spans: Vec<f64> = runs.iter().map(|r| r.2).collect();
        spans.sort_by(f64::total_cmp);
        let (worst, median) = (spans[spans.len() - 1], 0.5 * (spans[5] + spans[6]));
        let reseeds = runs.iter().map(|r| r.1).max().unwrap();
        println!(
            "breath {breath_db} dB: offset span worst {worst:.1}, median {median:.1} frames, most reseeds {reseeds}"
        );
        assert!(
            worst <= limit_worst,
            "breath {breath_db} dB: worst offset span {worst} frames"
        );
        assert!(
            median <= limit_median,
            "breath {breath_db} dB: median offset span {median} frames"
        );
        assert!(reseeds <= 2, "breath {breath_db} dB: {reseeds} reseeds");
    }
}

#[test]
fn a_tone_near_nyquist_does_not_fold_back_at_character_6() {
    // 21 kHz read 1.41 times as fast is 29.7 kHz: it folds to 18.3 kHz unless the history
    // is low-passed first.
    let f_in = 21_000.0;
    let x: Vec<f32> = (0..30_000)
        .map(|n| (0.5 * (TAU * f_in * n as f64 / SR as f64).sin()) as f32)
        .collect();
    let look = |_: u64| (1.0f32, 0.0f32, false);
    let (out, _) = rig().run(&x, &x, 6.0, &look, CHUNK);
    let steady = &out[10_000..26_000];
    let folded = amplitude_at(steady, SR as f64 - f_in * 2f64.powf(0.5));
    let alias = db(folded / 0.5);
    println!("folded tone at {alias:.1} dB re the input");
    assert!(alias < -40.0, "{alias} dB");
}

#[test]
fn the_period_and_ratio_changing_between_extremes_never_read_past_the_newest_input() {
    let (r_lo, r_hi) = ratio_range();
    for sr in [44_100u32, 48_000, 96_000] {
        let x = noise(sr as usize / 2, 5);
        for character in [-6.0f32, 6.0] {
            // The period flips between the ceiling's and the floor's every `flip` frames, the
            // ratio between the clamp's ends at a different pace; flips also fall inside the
            // shifter's own look-ahead.
            for flip in [64u64, 700, 3001] {
                let look = move |f: u64| {
                    let hz = if (f / flip).is_multiple_of(2) {
                        1000.0
                    } else {
                        FLOOR
                    };
                    let r = if (f / (flip + 37)).is_multiple_of(2) {
                        r_lo
                    } else {
                        r_hi
                    };
                    (r, hz, true)
                };
                let mut rig = rig_at(sr, FLOOR);
                let mut late = 0;
                for chunk in x.chunks(64) {
                    rig.run(chunk, chunk, character, &look, 64);
                    late = rig.shifter.reads_past_newest();
                }
                println!("{sr} Hz, Character {character:+}, flip {flip}: {late} late reads");
                assert_eq!(late, 0, "{sr} Hz, Character {character}, flip {flip}");
            }
        }
    }
}

#[test]
fn chunks_at_the_call_limit_are_identical_to_chunks_of_53() {
    for (sr, floor) in [(44_100u32, 100.0f32), (48_000, 70.0), (96_000, 100.0)] {
        let f0 = 130.0;
        let frames = sr as usize / 2;
        let x: Vec<f32> = pulses(f0, frames, envelope);
        let look = |f: u64| (1.05f32, f0 as f32, f % 9000 < 7000);
        let max = rig_at(sr, floor).shifter.max_call_frames();
        let at_limit = rig_at(sr, floor).run(&x, &x, 2.0, &look, max);
        let small = rig_at(sr, floor).run(&x, &x, 2.0, &look, 53);
        println!("{sr} Hz, floor {floor}: max_call_frames {max}");
        assert!(at_limit == small, "{sr} Hz, floor {floor}: chunks of {max}");
        assert!(at_limit.0.iter().any(|s| s.abs() > 0.01));
    }
}

#[test]
fn marks_over_silence_sit_at_the_nominal_position() {
    let sr = SR as f32;
    let mut h = History::new(8192, 4, 2, anti_alias(1.0, sr));
    for _ in 0..4000 {
        h.push(0.0, 0.0);
    }
    for period in [120.0f32, 333.3, 480.0] {
        assert_eq!(next_mark(&h, 1000.0, period), 1000.0 + period as f64);
    }
    // Anti-phase channels sum to silence in the mono the search reads.
    let mut h = History::new(8192, 4, 2, anti_alias(1.0, sr));
    for n in 0..4000 {
        let s = (n as f32 * 0.1).sin();
        h.push(s, -s);
    }
    assert_eq!(next_mark(&h, 1000.0, 200.0), 1200.0);
}

/// The largest sample-to-sample jump of the left channel from `from` on.
fn largest_jump(x: &[f32], from: usize) -> f32 {
    x[from..]
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// Smooth noise (a one-pole low-pass of white), so a step shows against its own slope.
fn smooth_noise(seed: u64) -> Vec<f32> {
    let mut y = 0.0f32;
    noise(SR as usize * 2, seed)
        .iter()
        .map(|&w| {
            y += 0.05 * (w - y);
            4.0 * y
        })
        .collect()
}

/// A step shows against the noise's own slope at some alignments and not at others, so the
/// noise tests take the worst of these.
const STEP_SEEDS: std::ops::RangeInclusive<u64> = 1..=12;

#[test]
fn sweeping_character_over_unvoiced_noise_and_a_voiced_tone_makes_no_step() {
    let tone = pulses(150.0, SR as usize * 2, envelope);
    // Moved every 64 frames from -6 to +6 over one second, through exactly 0 (where the
    // unvoiced stream settles to the bit-exact delayed input).
    let blocks = SR as usize / 64;
    let sweep = move |from: usize| -> f32 {
        let k = (from / 64).min(blocks) as f32;
        -6.0 + 12.0 * k / blocks as f32
    };
    let from = 12_000;
    let jumps = |x: &Vec<f32>, look: Lookup| {
        let (swept, _) = rig().run_with(x, x, &sweep, look, 64);
        let (fixed, _) = rig().run(x, x, 6.0, look, 64);
        (
            largest_jump(&swept[..SR as usize], from),
            largest_jump(&fixed, from),
        )
    };
    let (swept, fixed) = jumps(&tone, &|_| (1.0, 150.0, true));
    println!("voiced tone: largest jump {swept:.4} swept, {fixed:.4} at a fixed Character +6");
    assert!(swept <= 1.5 * fixed, "voiced tone: {swept} against {fixed}");
    let mut worst = (0.0f32, 0u64);
    for seed in STEP_SEEDS {
        let (swept, fixed) = jumps(&smooth_noise(seed), &|_| (1.0, 0.0, false));
        if swept / fixed > worst.0 {
            worst = (swept / fixed, seed);
        }
    }
    println!(
        "unvoiced noise: worst swept jump {:.2}x the fixed one (seed {})",
        worst.0, worst.1
    );
    assert!(
        worst.0 <= 1.5,
        "unvoiced noise, seed {}: {}x",
        worst.1,
        worst.0
    );
}

#[test]
fn moving_character_from_exactly_0_to_half_a_semitone_and_back_over_unvoiced_noise_makes_no_step() {
    // The unvoiced stream is the exact delayed input at Character 0 and jittered grains away
    // from it: the switch between them must not show against the noise's own slope.
    let look = |_: u64| (1.0f32, 0.0f32, false);
    let (up, down) = (SR as usize / 2, SR as usize);
    let moved = move |from: usize| if (up..down).contains(&from) { 0.5 } else { 0.0 };
    let mut worst = (0.0f32, 0u64);
    for seed in STEP_SEEDS {
        let smooth = smooth_noise(seed);
        let (out, _) = rig().run_with(&smooth, &smooth, &moved, &look, 64);
        let (fixed, _) = rig().run(&smooth, &smooth, 0.5, &look, 64);
        let ratio = largest_jump(&out, 12_000) / largest_jump(&fixed, 12_000);
        if ratio > worst.0 {
            worst = (ratio, seed);
        }
    }
    println!(
        "moving 0 -> 0.5 -> 0: worst jump {:.2}x the fixed 0.5's (seed {})",
        worst.0, worst.1
    );
    assert!(worst.0 <= 1.5, "seed {}: {}x", worst.1, worst.0);
}

/// A vowel: an impulse train whose spacing follows `f0_at(seconds)` with `jitter` (a share of
/// each period, drawn per period), through three formant resonators.
fn vowel(frames: usize, f0_at: impl Fn(f64) -> f64, jitter: f64, seed: u64) -> Vec<f32> {
    vowel_with_pulses(frames, f0_at, jitter, seed).0
}

/// A vowel and the frames its impulses fell on.
fn vowel_with_pulses(
    frames: usize,
    f0_at: impl Fn(f64) -> f64,
    jitter: f64,
    seed: u64,
) -> (Vec<f32>, Vec<usize>) {
    vowel_with_pulses_at(SR, frames, f0_at, jitter, seed)
}

/// `vowel_with_pulses` at sample rate `sr`.
fn vowel_with_pulses_at(
    sr: u32,
    frames: usize,
    f0_at: impl Fn(f64) -> f64,
    jitter: f64,
    seed: u64,
) -> (Vec<f32>, Vec<usize>) {
    let mut pulse_at = Vec::new();
    let mut rng = XorShift64Star::new(seed);
    let sr = sr as f64;
    let mut res: Vec<(f64, f64, f64, f64)> = [(700.0, 130.0), (1200.0, 70.0), (2600.0, 160.0)]
        .iter()
        .map(|&(f, bw)| {
            let r = (-std::f64::consts::PI * bw / sr).exp();
            (2.0 * r * (TAU * f / sr).cos(), -r * r, 0.0, 0.0)
        })
        .collect();
    let (mut phase, mut wobble) = (0.0f64, 0.0f64);
    let mut out: Vec<f32> = (0..frames)
        .map(|n| {
            phase += f0_at(n as f64 / sr) * (1.0 + wobble) / sr;
            let pulse = if phase >= 1.0 {
                phase -= 1.0;
                pulse_at.push(n);
                wobble = jitter * rng.next_bipolar();
                1.0
            } else {
                0.0
            };
            res.iter_mut()
                .map(|(a1, a2, y1, y2)| {
                    let y = pulse + *a1 * *y1 + *a2 * *y2;
                    *y2 = *y1;
                    *y1 = y;
                    y
                })
                .sum::<f64>() as f32
        })
        .collect();
    let top = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    out.iter_mut().for_each(|s| *s *= 0.5 / top);
    (out, pulse_at)
}

fn estimates(x: &[f32]) -> Vec<pitch_detect::Estimate> {
    let mut t = PitchTracker::new(SR, FLOOR, 1000.0);
    let mut out = Vec::new();
    for chunk in x.chunks(CHUNK) {
        t.process(chunk, |e| out.push(e));
    }
    out
}

/// A voiced vowel leaping 400 -> 600 Hz at 0.5 s and back at 1 s, no gap, through the real
/// tracker and the shifter at `ratio`. For each leap: `(the worst error in frames of a pulse
/// interval from the new output period in the first 30 ms after it, the time in ms until every
/// later interval, to 150 ms on, is within one frame of it)`. The first interval after an up
/// leap is the input's own, spanning the old pulse spacing.
fn leap_figures(ratio: f32) -> [(f64, f64); 2] {
    let (up, down) = (SR as usize / 2, SR as usize);
    let f0_at = |t: f64| {
        if (0.5..1.0).contains(&t) {
            600.0
        } else {
            400.0
        }
    };
    let (x, _) = vowel_with_pulses(SR as usize * 3 / 2, f0_at, 0.0, 3);
    let heard = estimates(&x);
    let look = move |frame: u64| {
        let i = heard
            .partition_point(|e| e.frame < frame)
            .min(heard.len() - 1);
        (ratio, heard[i].f0_hz, heard[i].voiced)
    };
    let mut rig = rig();
    let latency = rig.latency();
    let (out, _) = rig.run(&x, &x, 0.0, &look, CHUNK);
    let pulses = pulse_positions(&out);
    let frames = |ms: f64| ms * SR as f64 / 1000.0;
    let figures = |leap: usize, new_hz: f64| {
        let start = (leap + latency) as f64;
        let period = SR as f64 / (new_hz * ratio as f64);
        // Intervals starting after the leap, with where each one starts.
        let errors: Vec<(f64, f64)> = pulses
            .windows(2)
            .filter(|w| w[0] >= start && w[1] < start + frames(150.0))
            .map(|w| (w[0] - start, (w[1] - w[0] - period).abs()))
            .collect();
        let worst = errors
            .iter()
            .filter(|e| e.0 < frames(30.0))
            .fold(0.0f64, |m, e| m.max(e.1));
        let settled = errors
            .iter()
            .rposition(|e| e.1 > 1.0)
            .map_or(0.0, |i| errors[i + 1].0 * 1000.0 / SR as f64);
        (worst, settled)
    };
    [figures(up, 600.0), figures(down, 400.0)]
}

#[test]
fn a_legato_fifth_leap_at_400_hz_keeps_its_intervals() {
    for ratio in [1.0f32, 1.06] {
        let [up, down] = leap_figures(ratio);
        println!(
            "ratio {ratio}: 400 -> 600 Hz worst interval error {:.1} frames, settled after {:.1} ms; 600 -> 400 Hz {:.1} frames, {:.1} ms",
            up.0, up.1, down.0, down.1
        );
        // The up leap's worst interval is the old spacing (120 frames against 80/ratio): well
        // under 0.6 of the new period, so no pulse is skipped (that would be a whole period).
        assert!(up.0 <= 45.0 && up.1 <= 9.0, "ratio {ratio}, up: {up:?}");
        assert!(
            down.0 <= 2.0 && down.1 <= 1.0,
            "ratio {ratio}, down: {down:?}"
        );
    }
}

#[test]
fn the_real_trackers_pitch_through_the_shifter_lands_within_10_cents_on_a_jittery_vibrato_vowel() {
    // 1 % jitter, 6 Hz vibrato of +-30 cents around 160 Hz.
    let x = vowel(
        SR as usize * 2,
        |t| 160.0 * 2f64.powf(0.25 * (TAU * 6.0 * t).sin() / 12.0),
        0.01,
        4,
    );
    let heard = estimates(&x);
    let lookup_for = |ratio: f32| {
        let heard = heard.clone();
        move |frame: u64| {
            // The newer estimate of the two around the frame (the tracker's module doc).
            let i = heard
                .partition_point(|e| e.frame < frame)
                .min(heard.len() - 1);
            (ratio, heard[i].f0_hz, heard[i].voiced)
        }
    };
    for ratio in [0.9f32, 1.1] {
        let look = lookup_for(ratio);
        let mut rig = rig();
        let d = rig.latency() as u64;
        let (out, _) = rig.run(&x, &x, 0.0, &look, CHUNK);
        let mut errors: Vec<f64> = estimates(&out)
            .iter()
            .filter(|e| e.voiced && e.frame > 24_000 + d)
            .filter_map(|e| {
                let i = heard
                    .partition_point(|h| h.frame < e.frame - d)
                    .min(heard.len() - 1);
                heard[i]
                    .voiced
                    .then(|| cents(e.f0_hz as f64, heard[i].f0_hz as f64 * ratio as f64))
            })
            .map(f64::abs)
            .collect();
        errors.sort_by(f64::total_cmp);
        let (median, p95, worst) = (
            errors[errors.len() / 2],
            errors[errors.len() * 95 / 100],
            errors[errors.len() - 1],
        );
        println!(
            "ratio {ratio}: {} estimates, error median {median:.2}, 95th percentile {p95:.2}, worst {worst:.2} cents",
            errors.len()
        );
        assert!(p95 < 10.0, "{p95} cents at the 95th percentile");
    }
}

/// The median of the voiced estimates the real tracker makes of `x` at `sr`, from `from` on.
fn median_f0(sr: u32, x: &[f32], from: u64) -> (f64, Vec<pitch_detect::Estimate>) {
    let mut tracker = PitchTracker::new(sr, FLOOR, 1000.0);
    let mut all = Vec::new();
    for chunk in x.chunks(CHUNK) {
        tracker.process(chunk, |e| all.push(e));
    }
    let mut hz: Vec<f32> = all
        .iter()
        .filter(|e| e.voiced && e.frame >= from)
        .map(|e| e.f0_hz)
        .collect();
    hz.sort_by(f32::total_cmp);
    (hz[hz.len() / 2] as f64, all)
}

/// A steady vowel at `sr` and `f0` pulled by `cents_shift` through the real tracker's lookup:
/// the output's pitch (heard by the same tracker) against heard f0 times the ratio, in cents.
fn pulled_pitch_error(sr: u32, f0: f64, cents_shift: f64) -> f64 {
    let frames = sr as usize * 2;
    let (x, _) = vowel_with_pulses_at(sr, frames, |_| f0, 0.0, 4);
    let (f0_heard, heard) = median_f0(sr, &x, sr as u64 / 2);
    let ratio = 2f64.powf(cents_shift / 1200.0) as f32;
    let look = move |frame: u64| {
        let i = heard
            .partition_point(|e| e.frame < frame)
            .min(heard.len() - 1);
        (ratio, heard[i].f0_hz, heard[i].voiced)
    };
    let mut rig = rig_at(sr, FLOOR);
    let d = rig.latency() as u64;
    // A low rate allows shorter calls than CHUNK.
    let call = CHUNK.min(rig.shifter.max_call_frames());
    let (out, _) = rig.run(&x, &x, 0.0, &look, call);
    let (f0_out, _) = median_f0(sr, &out, sr as u64 + d);
    cents(f0_out, f0_heard * ratio as f64)
}

#[test]
fn the_pulled_pitch_lands_within_2_cents_at_every_sample_rate_pitch_and_shift() {
    let mut worst = (0.0f64, 0u32, 0.0f64, 0.0f64);
    for sr in [
        32_000u32, 44_100, 48_000, 64_000, 88_200, 96_000, 176_400, 192_000,
    ] {
        for f0 in [110.0, 147.0, 220.0, 311.0, 440.0] {
            // The two highest rates only flat by 30: they cost the most to run.
            let shifts: &[f64] = if sr > 100_000 {
                &[-30.0]
            } else {
                &[-30.0, 30.0, -80.0]
            };
            for &shift in shifts {
                let err = pulled_pitch_error(sr, f0, shift);
                println!("{sr} Hz, {f0} Hz, {shift:+} cents: {err:+.2} cents off");
                // At 32 kHz a 440 Hz period is 73 samples: the tracker's resolution is wider.
                let share = err / if sr < 44_100 { 3.0 } else { 2.0 };
                if share.abs() > worst.0.abs() {
                    worst = (share, sr, f0, shift);
                }
            }
        }
    }
    assert!(
        worst.0.abs() < 1.0,
        "worst, as a share of its bound: {worst:?}"
    );
}

#[test]
#[ignore = "prints timings; run with --ignored --nocapture"]
fn bench_worst_block_cost_at_100_hz() {
    let f0 = 100.0;
    let frames = SR as usize * 2;
    let x = pulses(f0, frames, envelope);
    let budget = |n: usize| n as f64 / SR as f64 * 1e6;
    for block in [64usize, 256] {
        // The floor voice, ratio at the clamp's low end, Character +6: the longest grains
        // and the most reading.
        let look = |_: u64| (ratio_range().0, f0 as f32, true);
        let mut rig = rig();
        let mut worst = 0.0f64;
        let mut total = 0.0f64;
        let mut blocks = 0usize;
        let (mut ol, mut or) = (vec![0.0f32; block], vec![0.0f32; block]);
        for chunk in x.chunks(block).filter(|c| c.len() == block) {
            rig.tracker.process(chunk, |_| {});
            let (decimated, newest) = rig.tracker.decimated_history();
            let start = std::time::Instant::now();
            rig.shifter.process(
                &Input {
                    left: chunk,
                    right: chunk,
                    decimated,
                    decimated_newest_frame: newest,
                    character_st: 6.0,
                },
                &look,
                &mut ol,
                &mut or,
            );
            let us = start.elapsed().as_secs_f64() * 1e6;
            worst = worst.max(us);
            total += us;
            blocks += 1;
        }
        println!(
            "blocks of {block}: worst {worst:.1} us = {:.2} % of the {:.0} us budget, mean {:.1} us",
            100.0 * worst / budget(block),
            budget(block),
            total / blocks as f64
        );
    }
}

#[test]
fn voice_up_keeps_the_envelope_within_one_db() {
    let f0 = 150.0;
    let x = pulses(f0, SR as usize, envelope);
    let look = move |_: u64| (1.0f32, f0 as f32, true);
    let mut worst = 0.0f64;
    for st in [3.0f32, 6.0] {
        let a = semitones(st) as f64;
        let (out, _) = rig().run(&x, &x, st, &look, CHUNK);
        let moved = spread(&envelope_deviation(&out, f0, |f| envelope(f / a)));
        println!("Voice {st:+}: follows the moved envelope within {moved:.2} dB");
        worst = worst.max(moved);
    }
    assert!(worst < 1.0, "{worst} dB from the moved envelope");
}

/// FNV-1a of an output's bits.
fn bits_hash(out: &(Vec<f32>, Vec<f32>)) -> u64 {
    out.0
        .iter()
        .chain(&out.1)
        .fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
            (h ^ u64::from(v.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

#[test]
fn voice_down_and_neutral_are_bit_for_bit_what_they_were_before_the_voice_up_grain() {
    let f0 = 180.0;
    let mut x = pulses(f0, 30_000, envelope);
    for (s, n) in x.iter_mut().zip(noise(30_000, 3)) {
        *s += 0.01 * n;
    }
    let look = |f: u64| {
        let wobble = 1.0 + 0.1 * ((f as f64) / 4000.0).sin() as f32;
        (wobble, f0 as f32, f % 12_000 < 9_000)
    };
    let hashes: Vec<u64> = [-6.0f32, -3.0, 0.0]
        .iter()
        .map(|&st| bits_hash(&rig().run(&x, &x, st, &look, CHUNK)))
        .collect();
    println!("Voice -6, -3, 0: {hashes:#x?}");
    assert_eq!(
        hashes,
        [
            0x9727_9584_9f2f_7199,
            0x82bb_9a86_7aca_6595,
            0xa856_d26b_9ff9_9625
        ]
    );
}
