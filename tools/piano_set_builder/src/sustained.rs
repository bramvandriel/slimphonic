//! A set of sustained notes (a wind): per root two takes of a player, soft and loud, each kept
//! as recorded up to the settling frame and steadied from there to a loop of whole periods, both
//! takes at one exact pitch with the same overtone phases so that mixing them swells one player.
//! No decay is fitted and nothing is trimmed to equal loudness: the levels follow one curve.

use crate::cli::Args;
use crate::cut::pre_roll_frames;
use crate::encode::encode;
use crate::loops::{decorrelation, mismatch};
use crate::measure::normalise_peak;
use crate::partials::{
    analyse, fundamental, half_multiples, means, median, positions, read, steady, Track,
};
use crate::select::scan_named;
use crate::set::decode_file;
use piano_core::balance::write_balanced;
use piano_core::fade_frames;
use piano_core::manifest::{Layer, LoopPoints, Manifest, Root, Sample, SetKind, VERSION};
use serde::Deserialize;
use std::path::Path;

const LOOP_SECS: f64 = 2.5;
/// A take whose source falls this far under its median inside the loop is refused: its note
/// ended before the loop did.
const MAX_LOOP_DIP_DB: f64 = 10.0;
/// The level a note's onset is judged by is measured over this long.
const ONSET_WINDOW_SECS: f64 = 0.005;
/// A take starts where its level reaches 0.3 of the onset's (about -30 dB of the loudest), but at most
/// this long before the onset, faded in from zero: the swell below the onset is part of a soft
/// note's start, and the voice plays no fade of its own. Measured over lead 4 to 12 ms and share
/// 0.1 and 0.3: a longer lead keeps more breath but delays the sharp takes (4 ms: at most 5 ms).
const ONSET_LEAD_SECS: f64 = 0.004;
/// The loop starts this long after the settling frame: the cross-fade at its end blends frames
/// from before its start, and they must be steadied ones.
const LOOP_AFTER_SETTLED_SECS: f64 = 0.2;
/// How much later the loop starts each time its cross-fade would reach before the settling frame.
const LOOP_SEARCH_STEP_SECS: f64 = 0.1;
/// The overtone and pitch correction fades in over this long before the settling frame.
const FADE_SECS: f64 = 0.3;
/// The settling frame lies within these bounds; the first 0.1 s of every note stays as recorded.
const SETTLED_SECS: (f64, f64) = (0.4, 1.0);
/// The note counts as settled once its level is within this many dB, and its pitch within this
/// many cents (the warp follows a drifting pitch, which only has to be trackable), of what they
/// are from `REFERENCE_SECS` on.
const SETTLED_DB: f64 = 3.0;
const SETTLED_CENTS: f64 = 40.0;
const REFERENCE_SECS: (f64, f64) = (0.6, 3.6);
const MAX_SOURCE_SECS: f64 = 9.0;
const MAX_OVERTONE_HZ: f64 = 12_000.0;
/// A source more cents off its name than this, or with this share of the power of its even
/// half-multiples (the overtones of a note an octave lower) in the odd ones, is refused.
const MAX_OFF_CENTS: f64 = 50.0;
const MAX_HALF_MULTIPLE_SHARE: f64 = 0.1;
const SWING_WINDOW_SECS: f64 = 0.1;
const STEADY_HOP_SECS: f64 = 0.01;
/// The loud layer lies at least this far above the soft one, whatever the takes measured.
const MIN_SPREAD_DB: f64 = 6.0;
const SEAM_WINDOW_SECS: f64 = 0.2;

/// The `sustained` part of a `sources.json` entry.
#[derive(Deserialize)]
pub(crate) struct Sustained {
    /// The note files' names (`select::parse_named_file`).
    pattern: String,
    #[serde(default)]
    octave_offset: i32,
    /// The soft and the loud take: the source's 0-based layer and the velocity it stands for.
    layers: [(u32, u8); 2],
    /// Where a note starts, as a share of its loudest level (`speaking_frame`).
    onset: f32,
    /// The share of each overtone's own level movement that is kept; 0 steadies it fully.
    #[serde(default = "default_keep")]
    keep: f64,
    /// The roots built; every key the source has when absent.
    roots: Option<Vec<u8>>,
    /// Roots whose loud take is another source layer than `layers` names (a note the source
    /// recorded at two levels only, the quieter pair): `(root, source layer)`.
    #[serde(default)]
    loud_override: Vec<(u8, u32)>,
    /// The loop's length in seconds (whole periods of each root): a source whose notes stop
    /// early needs a shorter one, or the loop runs over the note's end.
    #[serde(default = "default_loop_secs")]
    loop_secs: f64,
}

fn default_keep() -> f64 {
    0.25
}

fn default_loop_secs() -> f64 {
    LOOP_SECS
}

/// One take as recorded, cut so that its start sits on the pre-roll.
struct Take {
    channels: Vec<Vec<f32>>,
    track: Track,
    settled: usize,
    /// The 5th to 95th percentile of its 100 ms levels over `REFERENCE_SECS`, in dB.
    swing_db: f64,
}

/// A take of a root once built: interleaved audio, its A-weighted loudness in dB.
struct Built {
    audio: Vec<f32>,
    loudness: f64,
    seam: f32,
}

fn hz_of(midi: u8) -> f64 {
    440.0 * 2f64.powf((f64::from(midi) - 69.0) / 12.0)
}

/// The A-weighting of `f` Hz as a power factor.
fn a_weight(f: f64) -> f64 {
    let f2 = f * f;
    let r = 12194f64.powi(2) * f2 * f2
        / ((f2 + 20.6f64.powi(2))
            * ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt()
            * (f2 + 12194f64.powi(2)));
    r * r
}

/// The frame where the note's level and pitch have settled for good (within `SETTLED_SECS`).
fn settled_frame(t: &Track, rate: f64) -> usize {
    let k = |secs: f64| (((secs * rate - t.start) / t.hop).max(0.0) as usize).min(t.hz.len());
    let reference = k(REFERENCE_SECS.0)..k(REFERENCE_SECS.1);
    let (db, hz) = (
        median(t.db[reference.clone()].to_vec()),
        median(t.hz[reference].to_vec()),
    );
    let off = |i: usize| {
        t.db[i] < db - SETTLED_DB || (1200.0 * (t.hz[i] / hz).log2()).abs() > SETTLED_CENTS
    };
    let last = (0..k(SETTLED_SECS.1)).rev().find(|&i| off(i));
    let frame = last.map_or(0.0, |i| t.frame(i + 1));
    (frame as usize).clamp(
        (SETTLED_SECS.0 * rate) as usize,
        (SETTLED_SECS.1 * rate) as usize,
    )
}

/// The frame where the note speaks: the first at which the level over the next `ONSET_WINDOW_SECS`
/// reaches `share` of the loudest such level. A breath or click before a soft take is no strike.
pub(crate) fn speaking_frame(mono: &[f32], rate: u32, share: f32) -> Option<usize> {
    let window = ((ONSET_WINDOW_SECS * f64::from(rate)) as usize).clamp(1, mono.len().max(1));
    let mut sums = vec![0.0f64; mono.len() + 1];
    for (i, s) in mono.iter().enumerate() {
        sums[i + 1] = sums[i] + f64::from(*s).powi(2);
    }
    let level = |i: usize| sums[(i + window).min(mono.len())] - sums[i];
    let loudest = (0..mono.len()).map(level).fold(0.0, f64::max);
    let wanted = f64::from(share).powi(2) * loudest;
    if loudest == 0.0 {
        return None;
    }
    (0..mono.len()).find(|&i| level(i) >= wanted)
}

fn prepare(
    path: &Path,
    cfg: &Sustained,
    midi: u8,
    rate: Option<u32>,
) -> Result<(Take, u32), String> {
    let d = decode_file(path, rate)?;
    let (n, sr) = (usize::from(d.channels), f64::from(d.sample_rate));
    let heard = onsets::mono_of(&d.samples, n);
    let onset = speaking_frame(&heard, d.sample_rate, cfg.onset)
        .ok_or(format!("{}: silent", path.display()))?;
    let pre = pre_roll_frames(d.sample_rate);
    let swell = speaking_frame(&heard, d.sample_rate, cfg.onset * 0.3).unwrap_or(onset);
    let start = swell.max(onset.saturating_sub((ONSET_LEAD_SECS * sr) as usize));
    let (from, pad) = (start.saturating_sub(pre), pre.saturating_sub(start));
    let end = (from + (MAX_SOURCE_SECS * sr) as usize).min(d.samples.len() / n);
    let lead = onset - start;
    let channels: Vec<Vec<f32>> = (0..usize::from(d.channels))
        .map(|c| {
            let mut x = vec![0.0; pad];
            x.extend((from..end).map(|i| d.samples[i * n + c]));
            // The voice plays from `pre`; the lead rises from zero there, the pre-roll is silent.
            x[..pre].fill(0.0);
            for (k, s) in x[pre..pre + lead].iter_mut().enumerate() {
                *s *= 0.5 - 0.5 * (std::f32::consts::PI * k as f32 / lead as f32).cos();
            }
            x
        })
        .collect();
    let mono: Vec<f32> = (0..channels[0].len())
        .map(|i| channels.iter().map(|c| c[i]).sum::<f32>() / n as f32)
        .collect();
    let steady_part =
        (REFERENCE_SECS.0 * sr) as usize..((REFERENCE_SECS.1 * sr) as usize).min(mono.len());
    if steady_part.len() < sr as usize {
        return Err(format!(
            "{}: shorter than a second after 0.6 s",
            path.display()
        ));
    }
    let f = fundamental(&mono[steady_part.clone()], hz_of(midi), sr);
    let off = 1200.0 * (f / hz_of(midi)).log2();
    let share = half_multiples(&mono[steady_part.clone()], f, sr);
    if off.abs() > MAX_OFF_CENTS || share > MAX_HALF_MULTIPLE_SHARE {
        let name = path.display();
        return Err(format!(
            "{name}: not note {midi} ({off:+.0} ct, half-multiples {share:.2})"
        ));
    }
    let track = Track::new(&mono, f, sr);
    let settled = settled_frame(&track, sr);
    let window = (SWING_WINDOW_SECS * sr) as usize;
    let mut levels: Vec<f64> = mono[steady_part]
        .chunks_exact(window)
        .map(|w| {
            10.0 * (w.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / window as f64 + 1e-12)
                .log10()
        })
        .collect();
    levels.sort_by(f64::total_cmp);
    let swing_db = levels[levels.len() * 95 / 100] - levels[levels.len() * 5 / 100];
    let take = Take {
        channels,
        track,
        settled,
        swing_db,
    };
    Ok((take, d.sample_rate))
}

/// One take from its recording to the loop's end, the overtone phases those of `phases` (the
/// soft take's) where given; returns the take and the phases it used, per channel.
fn steadied(
    take: &Take,
    pos: &[f64],
    (f, rate): (f64, f64),
    (settled, start, end): (usize, usize, usize),
    keep: f64,
    phases: Option<&[Vec<f64>]>,
) -> (Built, Vec<Vec<f64>>) {
    let overtones = (MAX_OVERTONE_HZ / f) as usize;
    let fade = (settled - (FADE_SECS * rate) as usize, settled);
    let (mut used, mut loudness) = (Vec::new(), 0.0);
    let channels: Vec<Vec<f32>> = take
        .channels
        .iter()
        .enumerate()
        .map(|(c, x)| {
            let mut y = read(x, pos);
            let o = analyse(&y, f, rate, overtones, (STEADY_HOP_SECS * rate) as usize);
            let (level, own) = means(&o, settled, end);
            let phase = phases.map_or(own, |p| p[c].clone());
            steady(&mut y, &o, (f, rate), (&level, &phase), keep, fade);
            y.truncate(end);
            loudness += level
                .iter()
                .enumerate()
                .map(|(h, l)| l * l * a_weight((h + 1) as f64 * f))
                .sum::<f64>();
            used.push(phase);
            y
        })
        .collect();
    let n = channels.len();
    let audio: Vec<f32> = (0..end)
        .flat_map(|i| channels.iter().map(move |c| c[i]))
        .collect();
    let mono = onsets::mono_of(&audio, n);
    let w = (SEAM_WINDOW_SECS * rate) as usize;
    let seam = mismatch(decorrelation(&mono[end - w..end], &mono[start - w..start]));
    let loudness = 10.0 * (loudness / n as f64).max(1e-30).log10();
    let built = Built {
        audio,
        loudness,
        seam: seam as f32,
    };
    (built, used)
}

/// How far the source's quietest 100 ms lies below its median where the loop reads it, in dB.
fn dip_db(take: &Take, pos: &[f64], (start, end): (usize, usize), rate: f64) -> f64 {
    let w = (SWING_WINDOW_SECS * rate) as usize;
    let levels: Vec<f64> = (start..end.saturating_sub(w))
        .step_by(w)
        .map(|i| {
            let (a, b) = (pos[i] as usize, pos[i + w] as usize);
            let (n, sum) = take.channels.iter().fold((0, 0.0), |(n, sum), c| {
                let part = &c[a.min(c.len())..b.min(c.len())];
                (
                    n + part.len(),
                    sum + part.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>(),
                )
            });
            10.0 * (sum / n.max(1) as f64 + 1e-12).log10()
        })
        .collect();
    median(levels.clone()) - levels.iter().copied().fold(f64::INFINITY, f64::min)
}

/// The level each layer is set to at each root: a straight line over the keys through that
/// take's measured levels, the loud one lifted as a whole to lie at least `MIN_SPREAD_DB` above
/// the soft one at every key. A key whose pair is no true soft and loud one (`paired` false: a
/// quieter source layer stands in for the loud take) lies on both lines but fits neither, so it
/// cannot steer them or the lift.
pub(crate) fn curve(keys: &[f64], db: &[[f64; 2]], paired: &[bool]) -> Vec<[f64; 2]> {
    let fit = |l: usize| {
        let points: Vec<(f64, f64)> = (keys.iter().zip(db).zip(paired))
            .filter(|&(_, &fitted)| fitted || !paired.contains(&true))
            .map(|((k, d), _)| (*k, d[l]))
            .collect();
        let n = points.len() as f64;
        let mean_key = points.iter().map(|p| p.0).sum::<f64>() / n;
        let den: f64 = points.iter().map(|p| (p.0 - mean_key).powi(2)).sum();
        let mean = points.iter().map(|p| p.1).sum::<f64>() / n;
        let num: f64 = points.iter().map(|p| (p.0 - mean_key) * (p.1 - mean)).sum();
        let slope = if den > 0.0 { num / den } else { 0.0 };
        move |k: f64| mean + slope * (k - mean_key)
    };
    let (soft, loud) = (fit(0), fit(1));
    let lift = keys
        .iter()
        .map(|&k| soft(k) + MIN_SPREAD_DB - loud(k))
        .fold(0.0, f64::max);
    keys.iter().map(|&k| [soft(k), loud(k) + lift]).collect()
}

pub(crate) fn build(
    args: &Args,
    name: &str,
    dir: &Path,
    rate: Option<u32>,
    cfg: &Sustained,
) -> Result<(Manifest, Vec<String>), String> {
    if args.layers.is_some() || args.length.is_some() || args.root_step.is_some() {
        return Err("--layers, --length, --root-step: a sustained source names its own".into());
    }
    let notes = scan_named(dir, &cfg.pattern, cfg.octave_offset)?;
    let keys: std::collections::BTreeSet<u8> = notes
        .iter()
        .map(|n| n.midi)
        .filter(|m| cfg.roots.as_ref().is_none_or(|r| r.contains(m)))
        .collect();
    if let Some(m) = cfg.roots.iter().flatten().find(|m| !keys.contains(m)) {
        return Err(format!("sources.json: root {m} is not in the source"));
    }
    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
    let (mut log, mut format) = (Vec::new(), None);
    let mut built: Vec<(u8, usize, usize, [Built; 2])> = Vec::new();
    let mut paired = Vec::new();
    for &midi in &keys {
        let path = |layer: u32| {
            notes
                .iter()
                .find(|n| n.midi == midi && n.layer == layer)
                .map(|n| n.path.clone())
                .ok_or(format!("root {midi} has no file for source layer {layer}"))
        };
        let soft = prepare(&path(cfg.layers[0].0)?, cfg, midi, rate)?;
        let overridden = cfg.loud_override.iter().find(|(root, _)| *root == midi);
        let loud_layer = overridden.map_or(cfg.layers[1].0, |&(_, layer)| layer);
        paired.push(overridden.is_none());
        let loud = prepare(&path(loud_layer)?, cfg, midi, rate)?;
        let (sr, ch) = (soft.1, soft.0.channels.len());
        if *format.get_or_insert((sr, ch)) != (sr, ch)
            || (loud.1, loud.0.channels.len()) != (sr, ch)
        {
            return Err(format!(
                "root {midi}: rate or channels differ from the rest"
            ));
        }
        let rate_f = f64::from(sr);
        let nominal = hz_of(midi);
        let periods = (cfg.loop_secs * nominal).round();
        let len = (periods * rate_f / nominal).round() as usize;
        let f = periods * rate_f / len as f64;
        let settled = soft.0.settled.max(loud.0.settled);
        let fade = (settled - (FADE_SECS * rate_f) as usize, settled);
        let tail = (0.1 * rate_f) as usize;
        // The loader's cross-fade (`piano_core::fade_frames`) blends frames from before the
        // loop's start, and they must be steadied ones: a rough seam (a breathy take) makes
        // it long, so the loop starts later until the cross-fade fits behind the settling frame.
        let mut after = LOOP_AFTER_SETTLED_SECS;
        let (start, a, b) = loop {
            let start = settled + (after * rate_f) as usize;
            let end = start + len;
            let mut reads = Vec::new();
            for t in [&soft.0, &loud.0] {
                let pos = positions(&t.track, f, fade, end + tail);
                let source = t.channels[0].len();
                if pos.last().is_none_or(|p| *p + 32.0 >= source as f64) {
                    let moved = after > LOOP_AFTER_SETTLED_SECS;
                    return Err(format!(
                        "root {midi}: the steady part ends before the loop ({source} frames){}",
                        if moved {
                            ": the cross-fade never fit before the file's end"
                        } else {
                            ""
                        }
                    ));
                }
                let drop = dip_db(t, &pos, (start, end), rate_f);
                if drop > MAX_LOOP_DIP_DB {
                    return Err(format!(
                        "root {midi}: the source falls {drop:.0} dB inside the loop (the note \
                         ends before it: a shorter `loop_secs`)"
                    ));
                }
                reads.push(pos);
            }
            let at = (settled, start, end);
            let (a, phases) = steadied(&soft.0, &reads[0], (f, rate_f), at, cfg.keep, None);
            let (b, _) = steadied(&loud.0, &reads[1], (f, rate_f), at, cfg.keep, Some(&phases));
            let seam_loop = LoopPoints {
                start: start as u64,
                end: end as u64,
                seam_mismatch: a.seam.max(b.seam),
            };
            if fade_frames(&seam_loop, sr) <= start - settled {
                break (start, a, b);
            }
            after += LOOP_SEARCH_STEP_SECS;
        };
        log.push(format!(
            "m{midi:03}: tuned {:+.1} / {:+.1} ct, settled {:.2} s, own swing {:.1} / {:.1} dB, loudness {:.1} / {:.1} dB, seam {:.2} / {:.2}, loop starts {after:.1} s after settling",
            1200.0 * (soft.0.track.hz[soft.0.track.hz.len() / 2] / nominal).log2(),
            1200.0 * (loud.0.track.hz[loud.0.track.hz.len() / 2] / nominal).log2(),
            settled as f64 / rate_f, soft.0.swing_db, loud.0.swing_db, a.loudness, b.loudness, a.seam, b.seam
        ));
        built.push((midi, settled, start, [a, b]));
    }
    let (sample_rate, channels) = format.ok_or("the source holds no notes")?;
    let targets = curve(
        &built.iter().map(|b| f64::from(b.0)).collect::<Vec<_>>(),
        &built
            .iter()
            .map(|b| [b.3[0].loudness, b.3[1].loudness])
            .collect::<Vec<_>>(),
        &paired,
    );
    let level_db = [0, 1].map(|l| targets.iter().map(|t| t[l]).sum::<f64>() / targets.len() as f64);
    let mut roots = Vec::new();
    for ((midi, settled, start, mut takes), target) in built.into_iter().zip(targets) {
        let mut samples = Vec::new();
        for (i, take) in takes.iter_mut().enumerate() {
            let lift = 10f64.powf((target[i] - take.loudness) / 20.0) as f32;
            let gain =
                normalise_peak(&mut take.audio).map_err(|e| format!("m{midi:03}: {e}"))? * lift;
            let stem = args.out.join(format!("m{midi:03}_l{i}"));
            let file = encode(&stem, args.codec, channels as u16, sample_rate, &take.audio)?;
            let frames = take.audio.len() / channels;
            let looped = LoopPoints {
                start: start as u64,
                end: frames as u64,
                seam_mismatch: take.seam,
            };
            samples.push(Sample::new(file, frames as u64, gain, Some(looped), None));
        }
        roots.push(Root {
            midi,
            cents: 0.0,
            settled: Some(settled as u64),
            samples,
        });
    }
    let layers = cfg
        .layers
        .iter()
        .enumerate()
        .map(|(i, &(source_layer, velocity_centre))| Layer {
            source_layer,
            level_db: level_db[i] as f32,
            velocity_centre,
        })
        .collect();
    let mut manifest = Manifest {
        version: VERSION,
        name: name.to_string(),
        kind: SetKind::Wind,
        sample_rate,
        channels: channels as u16,
        codec: args.codec.name().to_string(),
        pre_roll_frames: pre_roll_frames(sample_rate) as u32,
        layers,
        roots,
        noises: None,
    };
    write_balanced(&args.out, &mut manifest)?;
    Ok((manifest, log))
}
