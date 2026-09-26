//! Offline CPU benchmark of the host's own CLAP audio path, run by hand:
//! `cargo test --release bench_clap_host -- --ignored --nocapture --test-threads=1`.
//!
//! Times each bundled effect through a one-slot `EffectChain` and the
//! TriadicSynth through `Instrument::render`, 256-frame blocks at 48 kHz,
//! with every parameter still and with every parameter moving each block
//! (the host's param-sync path at its busiest), plus the Sampler playing a
//! rising arpeggio over a long sample. Prints µs per block (the median of
//! several batches) and the slowest single block.
//!
//! Vital (`~/.clap/Vital.clap`, skipped if absent) runs last, at 128 and
//! 512 frames, 1/8/16 held voices, still and with 8 params automated.
//!
//! **Comparing builds:** `SLIMPHONIC_BENCH_BASELINE=<dir>` names a folder
//! of older `.clap` files (flat: `gate.clap`, `reverb.clap`, ...). Each
//! plugin found there runs alongside the current one in the same process,
//! alternating block by block with the same input, so both see the same
//! CPU clock: this laptop's clocks swing by 3× between runs, which makes
//! separate runs useless for comparing. `SLIMPHONIC_BENCH_COMPARE=1` also
//! compares every output sample bit for bit and reports the differences.

use super::*;
use crate::effects::{EffectChain, EffectSlot, EffectSource};
use crate::instrument::TransportInfo;
use std::path::Path;
use std::time::Instant;

const FRAMES: usize = 256;
const WARMUP_BLOCKS: usize = 200;
const BATCH_BLOCKS: usize = 1000;
const BATCHES: usize = 7;

/// A bundled plugin's `.clap`: the current one, or the baseline's copy.
fn plugin_path(dir: &str, file: &str, baseline: Option<&Path>) -> Option<PathBuf> {
    let path = match baseline {
        Some(baseline) => baseline.join(file),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(dir)
            .join(file),
    };
    path.is_file().then_some(path)
}

fn plugin_info(path: &Path) -> ClapPluginInfo {
    plugins_in_file(path)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} loads", path.display()))
}

fn transport() -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: 0.0,
    }
}

/// Moves every control a little, as automation on all of them would.
fn wiggle(controls: &[EffectControl], block: usize) {
    for (i, c) in controls.iter().enumerate() {
        let x = 0.5 + 0.4 * ((block as f32) * 0.05 + i as f32).sin();
        c.value.set(c.min() + (c.max() - c.min()) * x);
    }
}

/// Block `block`'s input noise, the same for every subject.
fn noise(block: usize, out: &mut [f32]) {
    let mut seed = (block as u32).wrapping_mul(2_654_435_761) | 1;
    for s in out.iter_mut() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *s = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
    }
}

/// Something that renders block `block` into `out` (stereo, `FRAMES`
/// frames unless measured with `measure_frames`).
type Subject<'a> = Box<dyn FnMut(usize, &mut [f32]) + 'a>;

/// One subject's timing: median µs per block over the batches, and the
/// slowest single measured block.
#[derive(Clone, Copy)]
struct Timing {
    median: f64,
    worst: f64,
}

/// The result of `measure`.
struct Measured {
    current: Timing,
    baseline: Option<Timing>,
    /// Output samples that differed from the baseline's, if compared.
    diffs: Option<usize>,
}

/// Times `current` (and `baseline`, interleaved block by block, first
/// one then the other alternately, so ordering can't favour either).
fn measure(current: Subject, baseline: Option<Subject>, compare: bool) -> Measured {
    measure_frames(FRAMES, current, baseline, compare)
}

/// `measure` with `frames`-frame blocks.
fn measure_frames(
    frames: usize,
    mut current: Subject,
    mut baseline: Option<Subject>,
    compare: bool,
) -> Measured {
    let mut out_current = vec![0.0f32; frames * 2];
    let mut out_baseline = vec![0.0f32; frames * 2];
    let mut diffs = 0usize;
    let mut batches_current = Vec::with_capacity(BATCHES);
    let mut batches_baseline = Vec::with_capacity(BATCHES);
    let (mut worst_current, mut worst_baseline) = (0.0f64, 0.0f64);
    let total = WARMUP_BLOCKS + BATCHES * BATCH_BLOCKS;
    let (mut batch_current, mut batch_baseline) = (0.0f64, 0.0f64);
    for block in 0..total {
        let time = |subject: &mut Subject, out: &mut [f32]| {
            let start = Instant::now();
            subject(block, out);
            start.elapsed().as_secs_f64() * 1e6
        };
        let (t_current, t_baseline) = match baseline.as_mut() {
            Some(baseline) if block % 2 == 1 => {
                let b = time(baseline, &mut out_baseline);
                (time(&mut current, &mut out_current), Some(b))
            }
            Some(baseline) => {
                let c = time(&mut current, &mut out_current);
                (c, Some(time(baseline, &mut out_baseline)))
            }
            None => (time(&mut current, &mut out_current), None),
        };
        if compare && t_baseline.is_some() {
            diffs += out_current
                .iter()
                .zip(&out_baseline)
                .filter(|(a, b)| a.to_bits() != b.to_bits())
                .count();
        }
        if block < WARMUP_BLOCKS {
            continue;
        }
        batch_current += t_current;
        worst_current = worst_current.max(t_current);
        if let Some(t) = t_baseline {
            batch_baseline += t;
            worst_baseline = worst_baseline.max(t);
        }
        if (block - WARMUP_BLOCKS + 1).is_multiple_of(BATCH_BLOCKS) {
            batches_current.push(batch_current / BATCH_BLOCKS as f64);
            batches_baseline.push(batch_baseline / BATCH_BLOCKS as f64);
            batch_current = 0.0;
            batch_baseline = 0.0;
        }
    }
    let median = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    };
    let has_baseline = baseline.is_some();
    Measured {
        current: Timing {
            median: median(batches_current),
            worst: worst_current,
        },
        baseline: has_baseline.then(|| Timing {
            median: median(batches_baseline),
            worst: worst_baseline,
        }),
        diffs: (compare && has_baseline).then_some(diffs),
    }
}

/// An effect in a one-slot chain, fed `noise`; `moving` wiggles every
/// control each block. `preset` sets named controls once, up front.
fn effect_subject(path: &Path, moving: bool, preset: &[(&str, f32)]) -> Subject<'static> {
    let info = plugin_info(path);
    let (effect, controls) = instantiate(&info, 48_000, FRAMES, None).expect("effect loads");
    for &(name, value) in preset {
        let c = controls
            .iter()
            .find(|c| c.name == name)
            .expect("preset control exists");
        c.value.set(value);
    }
    let source = EffectSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let slot = EffectSlot::new(info.name.clone(), source, controls, effect, None);
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let transport = transport();
    let mut scratch = Vec::new();
    Box::new(move |block, out| {
        noise(block, out);
        if moving {
            wiggle(&slot.controls, block);
        }
        chain.process(
            out,
            2,
            48_000,
            &transport,
            (block * FRAMES) as u64,
            &mut scratch,
            &mut |_, _| false,
        );
    })
}

/// The TriadicSynth: a four-note chord retriggered every 64 blocks.
fn synth_subject(path: &Path, moving: bool) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut synth, controls) =
        instantiate_instrument(&info, 48_000, FRAMES, None).expect("synth loads");
    let transport = transport();
    Box::new(move |block, out| {
        if block % 64 == 0 {
            for n in [48, 55, 60, 64] {
                synth.note_off(n);
                synth.note_on_at(n, 100, 0);
            }
        }
        if moving {
            wiggle(&controls, block);
        }
        out.fill(0.0);
        synth.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The Sampler with a 10 s stereo sample and a rising arpeggio (a new note
/// every 4 blocks, C4..C7, most above the root key), so the cubic path's
/// band-limit cutoff keeps changing. Whole-sample work on the audio thread
/// shows up in the worst block, not the median.
fn sampler_subject(path: &Path) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut sampler, controls) =
        instantiate_instrument(&info, 48_000, FRAMES, None).expect("sampler loads");
    // Envelope on, so a note-off releases its voice (50 ms): about one
    // voice at a time, so the timing shows per-block overhead rather than
    // dozens of overlapping voices.
    controls
        .iter()
        .find(|c| c.name == "Envelope")
        .expect("an Envelope switch")
        .value
        .set(1.0);
    let frames = 48_000 * 10;
    let mut samples = vec![0.0f32; frames * 2];
    noise(7, &mut samples);
    let buffer = crate::audio::AudioBuffer { samples, frames };
    let loaded = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .map(|main| main.load_sample(&buffer));
    assert_eq!(loaded, Some(true), "the sample loads");
    let transport = transport();
    let mut last_key = None;
    Box::new(move |block, out| {
        if block % 4 == 0 {
            if let Some(key) = last_key {
                sampler.note_off(key);
            }
            let key = 60 + ((block / 4) % 37) as u8;
            sampler.note_on_at(key, 100, 0);
            last_key = Some(key);
        }
        out.fill(0.0);
        sampler.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The Vital parameters `vital_subject` automates when `moving`: continuous
/// ones a typical automation lane would drive.
const VITAL_MOVING: [&str; 8] = [
    "Filter 1 Cutoff",
    "Filter 1 Resonance",
    "Oscillator 1 Wave Frame",
    "Oscillator 1 Pan",
    "Oscillator 2 Level",
    "Macro 1",
    "Macro 2",
    "Volume",
];

/// An instrument created, and later destroyed, on a helper thread that
/// stays alive in between: the host's `thread-check` calls that thread the
/// main thread, so the bench thread counts as the audio thread. Rendering
/// on the main thread makes Vital's CLAP helpers build an error string
/// every block, and destroying it elsewhere logs misbehaviour.
struct OnMainThread {
    instrument: Option<Box<dyn crate::instrument::Instrument>>,
    give_back: std::sync::mpsc::Sender<Box<dyn crate::instrument::Instrument>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl OnMainThread {
    fn instantiate(info: &ClapPluginInfo, frames: usize) -> (Self, Vec<EffectControl>) {
        let info = info.clone();
        let (made_tx, made_rx) = std::sync::mpsc::channel();
        let (give_back, back_rx) =
            std::sync::mpsc::channel::<Box<dyn crate::instrument::Instrument>>();
        let thread = std::thread::spawn(move || {
            let made = instantiate_instrument(&info, 48_000, frames, None).expect("loads");
            made_tx.send(made).expect("bench alive");
            drop(back_rx.recv());
        });
        let (instrument, controls) = made_rx.recv().expect("instantiated");
        let owned = Self {
            instrument: Some(instrument),
            give_back,
            thread: Some(thread),
        };
        (owned, controls)
    }

    fn instrument(&mut self) -> &mut dyn crate::instrument::Instrument {
        self.instrument.as_deref_mut().expect("until dropped")
    }
}

impl Drop for OnMainThread {
    fn drop(&mut self) {
        if let Some(instrument) = self.instrument.take() {
            let _ = self.give_back.send(instrument);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Vital (default patch, polyphony raised to fit) holding `voices` notes,
/// re-struck every ~2 s;
/// `moving` sweeps `VITAL_MOVING` by ±10 % around their defaults each
/// block.
fn vital_subject(
    info: &ClapPluginInfo,
    frames: usize,
    voices: u8,
    moving: bool,
) -> Subject<'static> {
    let (mut vital, controls) = OnMainThread::instantiate(info, frames);
    let moving: Vec<EffectControl> = if moving {
        VITAL_MOVING
            .iter()
            .map(|name| {
                controls
                    .iter()
                    .find(|c| c.name == *name)
                    .unwrap_or_else(|| panic!("Vital has no {name}"))
                    .clone()
            })
            .collect()
    } else {
        Vec::new()
    };
    // The default patch allows 8 voices; Polyphony's 0..1 maps to 1..32.
    controls
        .iter()
        .find(|c| c.name == "Polyphony")
        .expect("Vital has Polyphony")
        .value
        .set((voices.max(8) - 1) as f32 / 31.0);
    let keys: Vec<u8> = (0..voices).map(|v| 36 + v * 3).collect();
    let restrike = (2 * 48_000 / frames).max(1);
    let transport = transport();
    Box::new(move |block, out| {
        let vital = vital.instrument();
        if block % restrike == 0 {
            for &k in &keys {
                vital.note_off(k);
                vital.note_on_at(k, 100, 0);
            }
        }
        for (i, c) in moving.iter().enumerate() {
            let x = 0.1 * ((block as f32) * 0.05 + i as f32).sin();
            c.value
                .set((c.default() + (c.max() - c.min()) * x).clamp(c.min(), c.max()));
        }
        out.fill(0.0);
        vital.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// One line: current (and baseline) median and worst, and the diffs.
fn report(name: &str, label: &str, m: &Measured) {
    let mut line = format!(
        "[bench] {name:<16} {label:<7} {:>9.2} µs (worst {:>6.0})",
        m.current.median, m.current.worst
    );
    if let Some(b) = m.baseline {
        line += &format!(" | baseline {:>9.2} µs (worst {:>6.0})", b.median, b.worst);
    }
    if let Some(d) = m.diffs {
        line += &format!(" | {d} differing samples");
    }
    println!("{line}");
}

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_clap_host() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE").map(PathBuf::from);
    let compare = std::env::var_os("SLIMPHONIC_BENCH_COMPARE").is_some();
    let baseline = baseline_dir.as_deref();
    println!(
        "[bench] µs per {FRAMES}-frame block (median of {BATCHES} x {BATCH_BLOCKS}){}",
        baseline.map_or(String::new(), |d| format!(", baseline {}", d.display()))
    );
    let effects = [
        ("slimphonic_gate", "gate.clap"),
        ("slimphonic_compressor", "compressor.clap"),
        ("slimphonic_limiter", "limiter.clap"),
        ("slimphonic_parametric_eq", "parametric_eq.clap"),
        ("slimphonic_saturation", "saturation.clap"),
        ("slimphonic_delay", "delay.clap"),
        ("slimphonic_reverb", "reverb.clap"),
        ("slimphonic_wummsgeber", "wummsgeber.clap"),
        ("slimphonic_portable_gain", "portable_gain.clap"),
    ];
    let pair = |dir: &str, file: &str, make: &dyn Fn(&Path) -> Subject<'static>| {
        let current = make(&plugin_path(dir, file, None).expect("the current .clap"));
        let old = baseline
            .and_then(|b| plugin_path(dir, file, Some(b)))
            .map(|p| make(&p));
        measure(current, old, compare)
    };
    for (dir, file) in effects {
        let name = file.trim_end_matches(".clap");
        for (label, moving) in [("still", false), ("moving", true)] {
            let m = pair(dir, file, &|p| effect_subject(p, moving, &[]));
            report(name, label, &m);
        }
    }
    // Saturation's Custom curve has its own per-block cost, off by default.
    let m = pair("slimphonic_saturation", "saturation.clap", &|p| {
        effect_subject(p, false, &[("Custom Curve", 1.0)])
    });
    report("saturation", "custom", &m);
    let (dir, file) = ("slimphonic_triadic_synth", "triadic_synth.clap");
    for (label, moving) in [("still", false), ("moving", true)] {
        let m = pair(dir, file, &|p| synth_subject(p, moving));
        report("triadic_synth", label, &m);
    }
    let m = pair("slimphonic_sampler", "sampler.clap", &sampler_subject);
    report("sampler", "arpegg", &m);

    // Vital, if installed: no baseline (not ours), one line per block size,
    // voice count and automation, with its share of the block's budget.
    if let Some(vital) = super::contract_tests::installed_vital() {
        for frames in [128usize, 512] {
            let budget_us = frames as f64 / 48_000.0 * 1e6;
            for voices in [1u8, 8, 16] {
                for (label, moving) in [("still", false), ("moving", true)] {
                    let m = measure_frames(
                        frames,
                        vital_subject(&vital, frames, voices, moving),
                        None,
                        false,
                    );
                    println!(
                        "[bench] vital {frames:>3} fr {voices:>2} voices {label:<7} {:>8.2} µs \
                         (worst {:>6.0}) = {:>5.1} % of the {budget_us:.0} µs budget",
                        m.current.median,
                        m.current.worst,
                        m.current.median / budget_us * 100.0
                    );
                }
            }
        }
    } else {
        println!("[bench] vital: not installed in ~/.clap, skipped");
    }
}
