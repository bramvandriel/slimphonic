use crate::cli::parse_args;
use crate::partials::{analyse, means, Track};
use crate::sustained::{build, curve, speaking_frame, Sustained};
use piano_core::manifest::Manifest;
use std::f64::consts::TAU;
use std::path::Path;
use test_tmp::TestDir;

const RATE: u32 = 8000;
const HZ: f64 = 220.0;

/// A stereo note of six overtones that starts with a pitch scoop, wobbles 12 ct at 4.7 Hz and
/// is `detune_ct` off, its level swelling slowly and rising over `rise` seconds; each take has
/// its own phases.
fn note(secs: f64, (detune_ct, phase, gain, rise): Take) -> Vec<f32> {
    let n = (secs * f64::from(RATE)) as usize;
    let mut cycle = 0.0;
    let mut out = Vec::with_capacity(2 * n);
    for i in 0..n {
        let t = i as f64 / f64::from(RATE);
        let cents = detune_ct - 30.0 * (-t / 0.12).exp() + 12.0 * (TAU * 4.7 * t).sin();
        cycle += HZ * (cents / 1200.0).exp2() / f64::from(RATE);
        let level = gain * (t / rise).min(1.0) * (1.0 + 0.15 * (TAU * 0.7 * t).sin());
        for (ear, share) in [(0.0, 1.0), (0.4, 0.8)] {
            let sum: f64 = (1..=6)
                .map(|h| (TAU * h as f64 * cycle + phase * h as f64 + ear).sin() / h as f64)
                .sum();
            out.push((0.2 * level * share * sum) as f32);
        }
    }
    out
}

fn config() -> Sustained {
    serde_json::from_str(
        r#"{"pattern": "n{note}_v{layer}.wav", "layers": [[0, 40], [1, 127]], "onset": 0.03,
            "keep": 0.0}"#,
    )
    .unwrap()
}

struct Built {
    _dir: TestDir,
    out: std::path::PathBuf,
    manifest: Manifest,
    source: Vec<Vec<f32>>,
}

/// Detune in ct, phase per overtone, gain and rise time of one take.
type Take = (f64, f64, f64, f64);

fn built() -> Built {
    built_with([(8.0, 0.5, 0.4, 0.05), (-5.0, 2.0, 1.0, 0.05)])
}

fn built_with(takes: [Take; 2]) -> Built {
    built_from(takes.map(|t| note(7.0, t)).to_vec())
}

fn built_from(source: Vec<Vec<f32>>) -> Built {
    let dir = TestDir::new("winds_sustained");
    let (src, out) = (dir.join("src"), dir.join("out"));
    std::fs::create_dir(&src).unwrap();
    for (i, x) in source.iter().enumerate() {
        wav_writer::write_wav_f32(&src.join(format!("nA3_v{}.wav", i + 1)), 2, RATE, x).unwrap();
    }
    let manifest = run(&src, &out).unwrap();
    Built {
        _dir: dir,
        out,
        manifest,
        source,
    }
}

fn run(src: &Path, out: &Path) -> Result<Manifest, String> {
    let args = [
        "--source",
        "x",
        "--out",
        out.to_str().unwrap(),
        "--codec",
        "wav",
    ];
    let args = parse_args(&args.map(String::from))?;
    build(&args, "wind", src, None, &config()).map(|(m, _)| m)
}

/// Take `i`'s file as interleaved stereo, from the built set.
fn file(b: &Built, i: usize) -> Vec<f32> {
    let name = &b.manifest.roots[0].samples[i].file;
    audio_decode::decode_mono_or_stereo(&b.out.join(name))
        .unwrap()
        .samples
}

fn loop_of(b: &Built, i: usize) -> (usize, usize) {
    let l = b.manifest.roots[0].samples[i].loop_points.unwrap();
    (l.start as usize, l.end as usize)
}

fn channel(x: &[f32], c: usize) -> Vec<f32> {
    x.iter().skip(c).step_by(2).copied().collect()
}

#[test]
fn both_takes_loop_the_same_whole_periods_after_the_settling_frame() {
    let b = built();
    let root = &b.manifest.roots[0];
    assert_eq!(loop_of(&b, 0), loop_of(&b, 1));
    let (start, end) = loop_of(&b, 0);
    let periods = (end - start) as f64 * HZ / f64::from(RATE);
    assert!((periods - periods.round()).abs() < 0.005, "{periods}");
    let settled = root.settled.unwrap() as usize;
    assert!((3_200..=8_000).contains(&settled), "{settled}");
    assert!(start >= settled + 1_600, "{start} against {settled}");
    assert_eq!(root.samples[0].frames as usize, end);
}

#[test]
fn a_wobbling_note_is_held_at_the_keys_exact_pitch_in_its_loop() {
    let b = built();
    for i in 0..2 {
        let (start, end) = loop_of(&b, i);
        let mono: Vec<f32> = file(&b, i)[2 * start..2 * end]
            .chunks(2)
            .map(|f| 0.5 * (f[0] + f[1]))
            .collect();
        let track = Track::new(&mono, HZ, f64::from(RATE));
        let cents: Vec<f64> = track.hz.iter().map(|h| 1200.0 * (h / HZ).log2()).collect();
        let mean = cents.iter().sum::<f64>() / cents.len() as f64;
        let sd =
            (cents.iter().map(|c| (c - mean).powi(2)).sum::<f64>() / cents.len() as f64).sqrt();
        assert!(mean.abs() < 0.5 && sd < 0.5, "take {i}: {mean} ct, sd {sd}");
    }
}

#[test]
fn the_takes_overtones_stand_in_phase_so_a_mix_of_them_has_no_hole() {
    let b = built();
    let (start, end) = loop_of(&b, 0);
    let (a, c) = (file(&b, 0), file(&b, 1));
    let hop = 80;
    let stats = |x: &[f32]| {
        let o = analyse(x, HZ, f64::from(RATE), 6, hop);
        means(&o, 0, x.len())
    };
    let (la, pa) = stats(&channel(&a, 0)[start..end]);
    let (lb, pb) = stats(&channel(&c, 0)[start..end]);
    for h in 0..6 {
        let turn = (pa[h] - pb[h]).sin().asin().abs();
        assert!(turn < 0.05, "overtone {}: {turn} rad apart", h + 1);
    }
    for step in 0..=20 {
        let w = f64::from(step) / 20.0;
        let mixed: Vec<f32> = (start..end)
            .map(|i| ((1.0 - w) * f64::from(a[2 * i]) + w * f64::from(c[2 * i])) as f32)
            .collect();
        let (lm, _) = stats(&mixed);
        for h in 0..6 {
            let floor = la[h].min(lb[h]) * 10f64.powf(-1.0 / 20.0);
            assert!(
                lm[h] >= floor,
                "overtone {} at {w}: {} under {floor}",
                h + 1,
                lm[h]
            );
        }
    }
}

#[test]
fn the_recorded_attack_is_kept_as_it_was() {
    let b = built();
    let pre = crate::cut::pre_roll_frames(RATE);
    for i in 0..2 {
        let src = channel(&b.source[i], 0);
        let mono = onsets::mono_of(&b.source[i], 2);
        let onset = speaking_frame(&mono, RATE, 0.03).unwrap();
        let len = RATE as usize / 10;
        let got = channel(&file(&b, i), 0);
        let swell = speaking_frame(&mono, RATE, 0.009).unwrap();
        let lead = (onset - swell).min((0.004 * f64::from(RATE)) as usize);
        let (want, got) = (&src[onset..onset + len], &got[pre + lead..pre + lead + len]);
        let k = want.iter().zip(got).map(|(w, g)| w * g).sum::<f32>()
            / got.iter().map(|g| g * g).sum::<f32>();
        let miss: f32 = want.iter().zip(got).map(|(w, g)| (w - k * g).powi(2)).sum();
        let energy: f32 = want.iter().map(|w| w * w).sum();
        assert!(miss < 1e-4 * energy, "take {i}: {}", miss / energy);
    }
}

/// A click and a faint breath before the note are no onset: the note speaks where its level does.
#[test]
fn the_onset_is_where_the_level_reaches_its_share_not_where_a_click_does() {
    let mut mono = vec![0.0f32; RATE as usize];
    mono[100] = 0.1;
    for (i, s) in mono.iter_mut().enumerate().skip(1000) {
        *s = if i < 5000 { 0.001 } else { 0.4 } * (i as f32 * 0.3).sin();
    }
    let at = speaking_frame(&mono, RATE, 0.1).unwrap();
    assert!((5000 - RATE as usize / 200..=5000).contains(&at), "{at}");
    assert_eq!(speaking_frame(&vec![0.0; 100], RATE, 0.1), None);
}

#[test]
fn a_source_too_short_for_the_loop_is_refused_naming_it() {
    let dir = TestDir::new("winds_short");
    let src = dir.join("src");
    std::fs::create_dir(&src).unwrap();
    for v in 1..=2 {
        let x = note(2.5, (0.0, 0.5, 1.0, 0.05));
        wav_writer::write_wav_f32(&src.join(format!("nA3_v{v}.wav")), 2, RATE, &x).unwrap();
    }
    let err = run(&src, &dir.join("out")).unwrap_err();
    assert!(err.contains("steady part ends before the loop"), "{err}");
}

#[test]
fn the_levels_follow_one_straight_line_with_the_loud_take_at_least_six_db_above() {
    let keys = [48.0, 52.0, 56.0, 60.0];
    let measured = [
        [-40.0, -37.0],
        [-31.0, -30.0],
        [-33.0, -32.0],
        [-21.0, -22.0],
    ];
    let target = curve(&keys, &measured, &[true; 4]);
    let slope = |k: usize, l: usize| (target[k][l] - target[k - 1][l]) / 4.0;
    for (k, l) in [(2, 0), (3, 0), (2, 1), (3, 1)] {
        assert!((slope(k, l) - slope(1, l)).abs() < 1e-9);
    }
    assert!(target.iter().all(|t| t[1] - t[0] >= 6.0 - 1e-9));
    assert!(
        (slope(1, 0) - slope(1, 1)).abs() > 0.1,
        "one slope for both"
    );
}

#[test]
fn a_stand_in_pair_lies_on_both_lines_without_steering_them_or_the_lift() {
    let keys = [48.0, 52.0, 56.0, 60.0];
    let measured = [
        [-26.0, -20.0],
        [-24.0, -18.0],
        [-22.0, -16.0],
        [-80.0, -30.0],
    ];
    let target = curve(&keys, &measured, &[true, true, true, false]);
    for (k, (soft, loud)) in [
        (-26.0, -20.0),
        (-24.0, -18.0),
        (-22.0, -16.0),
        (-20.0, -14.0),
    ]
    .into_iter()
    .enumerate()
    {
        assert!((target[k][0] - soft).abs() < 1e-9, "{k}: {}", target[k][0]);
        assert!((target[k][1] - loud).abs() < 1e-9, "{k}: {}", target[k][1]);
    }
}

/// The overtones' levels of `x`'s loop in dB per hop, for each of the first `count`.
fn levels_db(x: &[f32], count: usize) -> Vec<Vec<f64>> {
    let o = analyse(x, HZ, f64::from(RATE), count, 80);
    (0..count)
        .map(|h| {
            (0..o.frames())
                .map(|k| 20.0 * o.row(k)[h].0.hypot(o.row(k)[h].1).log10())
                .collect()
        })
        .collect()
}

#[test]
fn the_overtone_levels_are_steady_in_the_loop() {
    let b = built();
    for i in 0..2 {
        let (start, end) = loop_of(&b, i);
        for (h, l) in levels_db(&channel(&file(&b, i), 0)[start..end], 3)
            .iter()
            .enumerate()
        {
            let span = l.iter().fold(f64::MIN, |m, v| m.max(*v))
                - l.iter().fold(f64::MAX, |m, v| m.min(*v));
            assert!(span < 0.6, "take {i} overtone {}: {span} dB", h + 1);
        }
    }
}

#[test]
fn an_overtone_in_opposed_phase_does_not_cancel_while_the_correction_fades_in() {
    let b = built_with([
        (0.0, 0.0, 1.0, 0.05),
        (0.0, std::f64::consts::PI, 1.0, 0.05),
    ]);
    let settled = b.manifest.roots[0].settled.unwrap() as usize;
    let l = &levels_db(&channel(&file(&b, 1), 0)[800..settled + 800], 1)[0];
    let floor = l[0].min(l[l.len() - 1]) - 1.5;
    assert!(
        l.iter().all(|v| *v >= floor),
        "dips to {} against {floor}",
        l.iter().fold(f64::MAX, |m, v| m.min(*v))
    );
}

#[test]
fn the_level_curve_is_applied_to_the_files() {
    let b = built_with([(0.0, 0.5, 0.8, 0.05), (0.0, 2.0, 1.0, 0.05)]);
    let rms = |i: usize| {
        let (start, end) = loop_of(&b, i);
        let x = &channel(&file(&b, i), 0)[start..end];
        let power = x.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / x.len() as f64;
        power.sqrt() * f64::from(b.manifest.roots[0].samples[i].gain)
    };
    let spread = 20.0 * (rms(1) / rms(0)).log10();
    assert!((spread - 6.0).abs() < 0.5, "{spread} dB");
}

#[test]
fn the_settling_frame_of_a_root_is_the_later_of_its_two_takes() {
    let slow = built_with([(0.0, 0.5, 1.0, 1.0), (0.0, 2.0, 1.0, 0.05)]);
    assert!(slow.manifest.roots[0].settled.unwrap() >= 4_800);
}

#[test]
fn a_breathy_take_starts_its_loop_late_enough_for_its_long_cross_fade() {
    let mut state = 12_345u32;
    let source = [(0.0, 0.5, 1.0, 0.05), (0.0, 2.0, 1.0, 0.05)]
        .map(|t| {
            let mut x = note(7.0, t);
            for s in &mut x {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *s += (state >> 8) as f32 / (1 << 24) as f32 * 0.6 - 0.3;
            }
            x
        })
        .to_vec();
    let b = built_from(source);
    let (root, (start, _)) = (&b.manifest.roots[0], loop_of(&b, 0));
    let cross = piano_core::fade_frames(&root.samples[0].loop_points.unwrap(), RATE);
    let room = start - root.settled.unwrap() as usize;
    assert!(
        cross > 1_600 && cross <= room,
        "cross-fade {cross}, room {room}"
    );
}

#[test]
fn a_root_can_take_another_source_layer_as_its_loud_take() {
    let dir = TestDir::new("winds_loud_override");
    let src = dir.join("src");
    std::fs::create_dir(&src).unwrap();
    for v in 1..=2 {
        let x = note(7.0, (0.0, 0.5, 1.0, 0.05));
        wav_writer::write_wav_f32(&src.join(format!("nA3_v{v}.wav")), 2, RATE, &x).unwrap();
    }
    let with = |override_json: &str| {
        let cfg: Sustained = serde_json::from_str(&format!(
            r#"{{"pattern": "n{{note}}_v{{layer}}.wav", "layers": [[0, 40], [2, 127]],
                "onset": 0.03, "keep": 0.0, "loud_override": {override_json}}}"#
        ))
        .unwrap();
        let out = dir.join("out");
        let args = [
            "--source",
            "x",
            "--out",
            out.to_str().unwrap(),
            "--codec",
            "wav",
        ];
        let args = parse_args(&args.map(String::from)).unwrap();
        build(&args, "wind", &src, None, &cfg).map(|(m, _)| m)
    };
    assert!(with("[]")
        .unwrap_err()
        .contains("no file for source layer 2"));
    assert!(with("[[57, 1]]").is_ok());
}

#[test]
fn a_note_that_ends_inside_the_loop_is_refused_and_a_shorter_loop_secs_is_honoured() {
    let dir = TestDir::new("winds_dying_note");
    let src = dir.join("src");
    std::fs::create_dir(&src).unwrap();
    // The level halves every 0.3 s from 1.5 s on, as a short recording dies away.
    let mut x = note(7.0, (0.0, 0.5, 1.0, 0.05));
    for (i, s) in x.iter_mut().enumerate() {
        let t = (i / 2) as f64 / f64::from(RATE);
        *s *= 0.5f64.powf(((t - 1.5) / 0.3).max(0.0)) as f32;
    }
    for v in 1..=2 {
        wav_writer::write_wav_f32(&src.join(format!("nA3_v{v}.wav")), 2, RATE, &x).unwrap();
    }
    let with = |loop_secs: f64| {
        let cfg: Sustained = serde_json::from_str(&format!(
            r#"{{"pattern": "n{{note}}_v{{layer}}.wav", "layers": [[0, 40], [1, 127]],
                "onset": 0.03, "keep": 0.0, "loop_secs": {loop_secs}}}"#
        ))
        .unwrap();
        let out = dir.join("out");
        let args = [
            "--source",
            "x",
            "--out",
            out.to_str().unwrap(),
            "--codec",
            "wav",
        ];
        let args = parse_args(&args.map(String::from)).unwrap();
        build(&args, "wind", &src, None, &cfg).map(|(m, _)| m)
    };
    assert!(with(2.5).unwrap_err().contains("falls"));
    let l = with(0.5).unwrap().roots[0].samples[0].loop_points.unwrap();
    assert_eq!(l.end - l.start, 4_000);
}

#[test]
fn a_source_that_is_not_the_note_it_is_named_is_refused() {
    let dir = TestDir::new("winds_wrong_note");
    let src = dir.join("src");
    std::fs::create_dir(&src).unwrap();
    for v in 1..=2 {
        let x = note(7.0, (0.0, 0.5, 1.0, 0.05));
        wav_writer::write_wav_f32(&src.join(format!("nA4_v{v}.wav")), 2, RATE, &x).unwrap();
    }
    let err = run(&src, &dir.join("out")).unwrap_err();
    assert!(err.contains("not note 69"), "{err}");
}
