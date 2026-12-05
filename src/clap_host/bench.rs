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
use crate::effects::{EffectChain, EffectSlot};
use crate::instrument::TransportInfo;
use crate::plugin_source::PluginSource;
use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::OscWave;
use chaos_osc::Kind;
use std::path::Path;
use std::time::Instant;

/// The Waveform value that plays `wave` (`chaos_osc::waveform`'s list).
fn wave(wave: OscWave) -> f32 {
    wave.index() as f32
}

const FRAMES: usize = 256;
const WARMUP_BLOCKS: usize = 200;
const BATCH_BLOCKS: usize = 1000;
const BATCHES: usize = 7;

/// A bundled plugin's `.clap`: the current one, or the baseline's copy.
fn plugin_path(dir: &str, file: &str, baseline: Option<&Path>) -> Option<PathBuf> {
    let path = match baseline {
        Some(baseline) => baseline.join(file),
        None => crate::plugin_library::bundled_clap(dir, file),
    };
    path.is_file().then_some(path)
}

fn plugin_info(path: &Path) -> ClapPluginInfo {
    plugins_in_file(path)
        .unwrap_or_default()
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
        ..Default::default()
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
    /// The 90th percentile of the single blocks.
    p90: f64,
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
    current: Subject,
    baseline: Option<Subject>,
    compare: bool,
) -> Measured {
    measure_sized(frames, BATCHES, BATCH_BLOCKS, current, baseline, compare)
}

/// `measure_frames` over `batches` batches of `batch_blocks` blocks.
fn measure_sized(
    frames: usize,
    batches: usize,
    batch_blocks: usize,
    mut current: Subject,
    mut baseline: Option<Subject>,
    compare: bool,
) -> Measured {
    let mut out_current = vec![0.0f32; frames * 2];
    let mut out_baseline = vec![0.0f32; frames * 2];
    let mut diffs = 0usize;
    let mut batches_current = Vec::with_capacity(batches);
    let mut batches_baseline = Vec::with_capacity(batches);
    let (mut worst_current, mut worst_baseline) = (0.0f64, 0.0f64);
    let (mut blocks_current, mut blocks_baseline) = (Vec::new(), Vec::new());
    let total = WARMUP_BLOCKS + batches * batch_blocks;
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
        blocks_current.push(t_current);
        if let Some(t) = t_baseline {
            blocks_baseline.push(t);
            batch_baseline += t;
            worst_baseline = worst_baseline.max(t);
        }
        if (block - WARMUP_BLOCKS + 1).is_multiple_of(batch_blocks) {
            batches_current.push(batch_current / batch_blocks as f64);
            batches_baseline.push(batch_baseline / batch_blocks as f64);
            batch_current = 0.0;
            batch_baseline = 0.0;
        }
    }
    let median = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    };
    let p90 = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(v.len() * 9 / 10).copied().unwrap_or(0.0)
    };
    let has_baseline = baseline.is_some();
    Measured {
        current: Timing {
            median: median(batches_current),
            p90: p90(blocks_current),
            worst: worst_current,
        },
        baseline: has_baseline.then(|| Timing {
            median: median(batches_baseline),
            p90: p90(blocks_baseline),
            worst: worst_baseline,
        }),
        diffs: (compare && has_baseline).then_some(diffs),
    }
}

/// An effect in a one-slot chain, fed `noise`; `moving` wiggles every
/// control each block. `preset` sets named controls once, up front.
fn effect_subject(path: &Path, moving: bool, preset: &[(&str, f32)]) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut effect, controls) = instantiate(&info, 48_000, FRAMES).expect("effect loads");
    for &(name, value) in preset {
        let c = controls
            .iter()
            .find(|c| c.has_name(name))
            .expect("preset control exists");
        c.value.set(value);
    }
    if preset.iter().any(|(name, _)| *name == "Mode") {
        // A Mode change reaches the plugin in a block, then the host restarts it.
        let mut block = vec![0.0f32; FRAMES * 2];
        crate::audio_role::run_as_audio_role(|| effect.process(&mut block, 2, 48_000));
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
            .run_restart_for_test();
    }
    let source = PluginSource::Clap {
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
            crate::effects::InputLateness::NONE,
            &mut scratch,
            &mut |_, _| None,
        );
    })
}

/// Whether the instrument at `path` has a control for every name in
/// `preset`.
fn knows_every_control(path: &Path, preset: &[(&str, f32)]) -> bool {
    let info = plugin_info(path);
    let (_, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("synth loads");
    preset
        .iter()
        .all(|(name, _)| controls.iter().any(|c| c.has_name(name)))
}

/// Sets the control named `name`.
fn set_control(controls: &[EffectControl], name: &str, value: f32) {
    controls
        .iter()
        .find(|c| c.has_name(name))
        .unwrap_or_else(|| panic!("no control {name}"))
        .value
        .set(value);
}

/// A TriadicSynth patch with every oscillator, 5 unison voices on Osc 3,
/// FM then RM cross-mod, a resonant keytracked low-pass with both fades
/// and the LFO on pitch, filter and amp: its most expensive settings.
const SYNTH_FULL_PATCH: [(&str, f32); 20] = [
    ("Osc 2 Level", 0.8),
    ("Osc 3 Level", 0.6),
    ("Osc 2 Waveform", 2.0),
    ("Osc 3 Waveform", 4.0),
    ("Osc 3 Unison Voices", 5.0),
    ("Osc 3 Coarse", 7.0),
    ("Mod Osc 1 -> Osc 2 Type", 1.0),
    ("Mod Osc 1 -> Osc 2 Amount", 0.4),
    ("Mod Osc 2 -> Osc 3 Type", 3.0),
    ("Mod Osc 2 -> Osc 3 Amount", 0.7),
    ("Filter Type", 1.0),
    ("Filter Cutoff", 1200.0),
    ("Filter Resonance", 60.0),
    ("Filter Keytrack", 50.0),
    ("Filter Fade In Semitones", 12.0),
    ("Filter Fade Out Semitones", -12.0),
    ("LFO Pitch Depth", 40.0),
    ("LFO Filter Depth", 30.0),
    ("LFO Amp Depth", 50.0),
    ("Release", 50.0),
];

/// Three saws, Osc 3 a 7-voice stack fed FM by Osc 2, itself FM'd by
/// Osc 1, every oscillator at Chaos 0.4: each voice-frame draws about 23
/// basic-waveform samples, the synth's heaviest basic patch.
const SYNTH_STACKED_FM_SKEW: [(&str, f32); 13] = [
    ("Osc 2 Waveform", 3.0),
    ("Osc 3 Waveform", 3.0),
    ("Osc 2 Level", 0.7),
    ("Osc 3 Level", 0.5),
    ("Osc 3 Unison Voices", 7.0),
    ("Mod Osc 1 -> Osc 2 Type", 1.0),
    ("Mod Osc 1 -> Osc 2 Amount", 0.5),
    ("Mod Osc 2 -> Osc 3 Type", 1.0),
    ("Mod Osc 2 -> Osc 3 Amount", 0.5),
    ("Osc 1 Freedom", 0.4),
    ("Osc 2 Freedom", 0.4),
    ("Osc 3 Freedom", 0.4),
    ("Osc 3 Coarse", 12.0),
];

/// [`SYNTH_STACKED_FM_SKEW`] with every oscillator's Freedom (Chaos) at
/// `chaos`.
fn stacked_fm_at(chaos: f32) -> Vec<(&'static str, f32)> {
    SYNTH_STACKED_FM_SKEW
        .iter()
        .map(|&(name, value)| {
            (
                name,
                if name.ends_with("Freedom") {
                    chaos
                } else {
                    value
                },
            )
        })
        .collect()
}

/// The TriadicSynth: a four-note chord retriggered every 64 blocks.
/// `preset` sets named controls once, up front.
fn synth_subject(path: &Path, moving: bool, preset: &[(&str, f32)]) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut synth, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("synth loads");
    for &(name, value) in preset {
        set_control(&controls, name, value);
    }
    let transport = transport();
    Box::new(move |block, out| {
        if block % 64 == 0 {
            for n in [48, 55, 60, 64] {
                synth.note_off(n);
                synth.note_on_at(n, 100, 0, 0, false);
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
        instantiate_instrument(&info, 48_000, FRAMES).expect("sampler loads");
    // Envelope on, so a note-off releases its voice (50 ms): about one
    // voice at a time, so the timing shows per-block overhead rather than
    // dozens of overlapping voices.
    controls
        .iter()
        .find(|c| c.has_name("Envelope"))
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
            sampler.note_on_at(key, 100, 0, 0, false);
            last_key = Some(key);
        }
        out.fill(0.0);
        sampler.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The Sampler holding 64 voices at once (keys 36..=99 struck in block 0, never released,
/// Envelope off so each plays to the sample's end), at `interpolation` (1 Cubic, 2 Sinc):
/// the per-voice interpolation cost with every voice sounding.
fn sampler_chord_subject(path: &Path, interpolation: f32) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut sampler, controls) =
        instantiate_instrument(&info, 48_000, FRAMES).expect("sampler loads");
    for (name, value) in [
        ("Polyphony", 64.0),
        ("Envelope", 0.0),
        ("Interpolation", interpolation),
    ] {
        controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("a {name} control"))
            .value
            .set(value);
    }
    let frames = 48_000 * 10;
    let mut samples = vec![0.0f32; frames * 2];
    noise(7, &mut samples);
    let buffer = crate::audio::AudioBuffer { samples, frames };
    let main = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .expect("a main-thread half");
    assert!(main.load_sample(&buffer), "the sample loads");
    // Offline, as Export renders: the cubic path waits for its band-limited copy instead of
    // switching to it whenever the worker is done, so two runs compare bit for bit.
    let with_audio_lock = |f: &mut dyn FnMut()| {
        f();
        true
    };
    let ctx = crate::plugin_gui::RestartContext {
        heartbeat: None,
        with_audio_lock: &with_audio_lock,
    };
    crate::plugin_gui::NativeGui::set_render_offline(main, true, &ctx);
    let transport = transport();
    Box::new(move |block, out| {
        if block == 0 {
            for key in 36..=99u8 {
                sampler.note_on_at(key, 100, 0, 0, false);
            }
        }
        out.fill(0.0);
        sampler.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// Sixteen held keys over two octaves on a 10 s noise sample with Stretch and Keys keep
/// tempo on (Sinc, the song at the sample's tempo): every key but the root is stretched.
/// The instrument is restarted after the switch, as the host does for its latency change,
/// which is when the stretchers are built.
fn sampler_keys_subject(path: &Path) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut sampler, controls) =
        instantiate_instrument(&info, 48_000, FRAMES).expect("sampler loads");
    for (name, value) in [
        ("Polyphony", 64.0),
        ("Envelope", 0.0),
        ("Interpolation", 2.0),
        ("Stretch", 1.0),
        ("Sample Tempo", 120.0),
        ("Keys Keep Tempo", 1.0),
        // The keys stay held for the whole run, longer than the sample.
        ("Loop Mode", 1.0),
    ] {
        set_control(&controls, name, value);
    }
    let frames = 48_000 * 10;
    let mut samples = vec![0.0f32; frames * 2];
    noise(7, &mut samples);
    let buffer = crate::audio::AudioBuffer { samples, frames };
    let main = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .expect("a main-thread half");
    assert!(main.load_sample(&buffer), "the sample loads");
    let transport = transport();
    // One block so the params reach the plugin, then the restart that builds the stretchers.
    let mut scratch = vec![0.0f32; FRAMES * 2];
    sampler.render(&mut scratch, 2, 48_000, 1.0, 1.0, &transport);
    let main = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .expect("a main-thread half");
    let with_audio_lock = |f: &mut dyn FnMut()| {
        f();
        true
    };
    let ctx = crate::plugin_gui::RestartContext {
        heartbeat: None,
        with_audio_lock: &with_audio_lock,
    };
    let report = crate::plugin_gui::NativeGui::service_restart(main, &ctx);
    println!("[bench] sampler keys16 restart: {report:?}");
    Box::new(move |block, out| {
        if block == 0 {
            for i in 0..16u8 {
                sampler.note_on_at(48 + i * 3 / 2, 100, 0, 0, false);
            }
        }
        out.fill(0.0);
        sampler.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The Drum Kit playing a sixteenth-note pattern over three pads (a
/// 70 Hz kick, a noise snare, a short hat), its bus stages set by
/// `preset` (Glue, Transients, Warmth), so the bus cost shows against the voices'.
/// `expressive`: every hat hit carries all four note expressions (pan, tuning, pressure,
/// brightness), so each sounding hit pays for the ramps, the swell and the tilt.
fn drumkit_subject(path: &Path, preset: &[(&str, f32)], expressive: bool) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut kit, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("kit loads");
    for &(name, value) in preset {
        set_control(&controls, name, value);
    }
    let dir = std::env::temp_dir().join(format!("slim_bench_kit_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut noise_buf = vec![0.0f32; 24_000];
    noise(3, &mut noise_buf);
    let pads: [Vec<f32>; 3] = [
        (0..24_000)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.15).exp()
            })
            .collect(),
        noise_buf
            .iter()
            .enumerate()
            .map(|(i, s)| s * (-(i as f32) / 6_000.0).exp())
            .collect(),
        noise_buf[..4_800]
            .iter()
            .enumerate()
            .map(|(i, s)| s * 0.5 * (-(i as f32) / 900.0).exp())
            .collect(),
    ];
    let main = kit
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|k| k.main_thread_mut())
        .expect("the kit's main-thread half");
    for (pad, mono) in pads.iter().enumerate() {
        let wav = dir.join(format!("pad{pad}.wav"));
        let interleaved: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        wav_writer::write_wav_f32(&wav, 2, 48_000, &interleaved).unwrap();
        assert!(
            main.load_drum_pad(pad as u32, &wav.to_string_lossy()),
            "pad {pad} loads"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    let transport = transport();
    Box::new(move |block, out| {
        // A sixteenth at 120 BPM is ~23 blocks; kick on 1 and 3, snare on
        // 2 and 4, a hat on every sixteenth.
        if block % 23 == 0 {
            let step = block / 23;
            kit.note_on_at(38, 100, 0, 0, false);
            if expressive {
                use crate::midi_clip::NoteExpressionKind as K;
                for (kind, value) in [(K::Pan, -0.4), (K::Tuning, 0.5), (K::Pressure, 0.6)]
                    .into_iter()
                    .chain([(K::Brightness, 0.8)])
                {
                    kit.note_expression_at(38, 0, -1, kind, value, 0, false);
                }
            }
            if step % 8 == 0 {
                kit.note_on_at(36, 110, 0, 0, false);
            } else if step % 8 == 4 {
                kit.note_on_at(37, 100, 0, 0, false);
            }
        }
        out.fill(0.0);
        kit.render(out, 2, 48_000, 1.0, 1.0, &transport);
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
            let made = instantiate_instrument(&info, 48_000, frames).expect("loads");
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
                    .find(|c| c.has_name(name))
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
        .find(|c| c.has_name("Polyphony"))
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
                vital.note_on_at(k, 100, 0, 0, false);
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
    let compare = crate::env_switch::read_off_by_default("SLIMPHONIC_BENCH_COMPARE");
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
        ("slimphonic_stereo_imager", "stereo_imager.clap"),
        ("slimphonic_meter_bridge", "meter_bridge.clap"),
        ("slimphonic_transient_shaper", "transient_shaper.clap"),
        ("slimphonic_chorus", "chorus.clap"),
        ("slimphonic_delay", "delay.clap"),
        ("slimphonic_reverb", "reverb.clap"),
        ("slimphonic_wummsgeber", "wummsgeber.clap"),
        ("slimphonic_zuiver", "zuiver.clap"),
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
    // Zuiver's Precise engine (the rows above run its default, Fast); no baseline, an older
    // build has no Mode.
    let zuiver = plugin_path("slimphonic_zuiver", "zuiver.clap", None).expect("the current .clap");
    for (label, moving) in [("still", false), ("moving", true)] {
        let m = measure(
            effect_subject(&zuiver, moving, &[("Mode", 1.0)]),
            None,
            false,
        );
        report("zuiver precise", label, &m);
    }
    // Saturation's Custom curve has its own per-block cost, off by default.
    let m = pair("slimphonic_saturation", "saturation.clap", &|p| {
        effect_subject(p, false, &[("Character", 6.0)])
    });
    report("saturation", "custom", &m);
    // The band-limited nonlinear stages, switched on.
    let m = pair("slimphonic_delay", "delay.clap", &|p| {
        effect_subject(p, false, &[("Drive", 100.0)])
    });
    report("delay", "drive", &m);
    let m = pair(
        "slimphonic_transient_shaper",
        "transient_shaper.clap",
        &|p| effect_subject(p, false, &[("Ceiling", 1.0)]),
    );
    report("transient_shaper", "ceiling", &m);
    // The Stereo Imager's basic stages all engaged (the rows above run its defaults, which
    // skip every stage).
    let m = pair("slimphonic_stereo_imager", "stereo_imager.clap", &|p| {
        effect_subject(
            p,
            false,
            &[
                ("Width", 150.0),
                ("Pan", 30.0),
                ("Swap L/R", 1.0),
                ("\u{d8} L", 1.0),
            ],
        )
    });
    report("stereo_imager", "basic", &m);
    // Everything on: the head (Time, Shadow), Stereoize, the gains, Dual pan and the bands.
    let m = pair("slimphonic_stereo_imager", "stereo_imager.clap", &|p| {
        effect_subject(
            p,
            false,
            &[
                ("Width", 150.0),
                ("Pan", 30.0),
                ("Swap L/R", 1.0),
                ("\u{d8} L", 1.0),
                ("Mid gain", -3.0),
                ("Side gain", 3.0),
                ("Pan L", -60.0),
                ("Pan R", 80.0),
                ("Time", 60.0),
                ("Shadow", 70.0),
                ("Low width", 40.0),
                ("High width", 160.0),
                ("Stereoize", 60.0),
                ("Output", -2.0),
            ],
        )
    });
    report("stereo_imager", "everything", &m);
    let (dir, file) = ("slimphonic_triadic_synth", "triadic_synth.clap");
    for (label, moving) in [("still", false), ("moving", true)] {
        let m = pair(dir, file, &|p| synth_subject(p, moving, &[]));
        report("triadic_synth", label, &m);
    }
    let m = pair(dir, file, &|p| synth_subject(p, false, &SYNTH_FULL_PATCH));
    report("triadic_synth", "full", &m);
    // Each chaos generator on Osc 1 and 2 at once (four notes, so eight
    // generators); no baseline, an older synth has none.
    let synth = plugin_path(dir, file, None).expect("the current .clap");
    for kind in Kind::ALL {
        let preset = [
            ("Osc 1 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 2 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 2 Level", 0.7),
            ("Osc 1 Freedom", 0.3),
        ];
        let m = measure(synth_subject(&synth, false, &preset), None, false);
        report("triadic_synth", &format!("chaos {}", kind.name()), &m);
    }
    let m = pair("slimphonic_sampler", "sampler.clap", &sampler_subject);
    report("sampler", "arpegg", &m);
    for (label, interpolation) in [("chord64 cubic", 1.0), ("chord64 sinc", 2.0)] {
        let m = pair("slimphonic_sampler", "sampler.clap", &|p| {
            sampler_chord_subject(p, interpolation)
        });
        report("sampler", label, &m);
    }
    // Keys keep tempo; no baseline, an older sampler has no such switch.
    let sampler_clap =
        plugin_path("slimphonic_sampler", "sampler.clap", None).expect("the current .clap");
    let m = measure(sampler_keys_subject(&sampler_clap), None, false);
    report("sampler", "keys16", &m);
    for (label, warmth) in [("dry", 0.0), ("warmth", 70.0)] {
        let m = pair("slimphonic_drumkit", "drumkit.clap", &|p| {
            drumkit_subject(p, &[("Warmth", warmth)], false)
        });
        report("drumkit", label, &m);
    }
    // Transients away from neutral; no baseline, an older kit has no such knob.
    let kit = plugin_path("slimphonic_drumkit", "drumkit.clap", None).expect("the current .clap");
    let m = measure(
        drumkit_subject(&kit, &[("Transients", 80.0)], false),
        None,
        false,
    );
    report("drumkit", "transients", &m);
    // Every hat hit expressed; no baseline (an older kit has no pressure or brightness).
    let m = measure(drumkit_subject(&kit, &[], true), None, false);
    report("drumkit", "expressed", &m);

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

/// One A/B scenario: controls set once, then a script run before each
/// block (notes, MIDI, control moves).
type SynthScript = fn(usize, &mut dyn crate::instrument::Instrument, &[EffectControl]);

/// A scenario's name, the controls it sets up front and its script.
type SynthScenario = (String, Vec<(&'static str, f32)>, SynthScript);

/// Chords of four at varying velocities, changed every 24 blocks, each
/// note released after 16 (at nonzero offsets, to show whether both
/// builds treat event timing the same).
fn chords(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    let root = 36 + ((block / 24) * 5 % 36) as u8;
    let keys = [root, root + 7, root + 12, root + 16];
    if block.is_multiple_of(24) {
        for (i, &k) in keys.iter().enumerate() {
            let velocity = 20 + ((block / 24 * 37 + i * 29) % 108) as u8;
            synth.note_on_at(k, velocity, 0, (i * 17) as u32, false);
        }
    }
    if block % 24 == 16 {
        for (i, &k) in keys.iter().enumerate() {
            synth.note_off_at(k, 0, 0, (i * 31) as u32, false);
        }
    }
}

/// `chords`, plus a pitch bend sweeping the whole 14-bit range and the
/// mod wheel (CC 1) going up and down.
fn chords_bend_wheel(
    block: usize,
    synth: &mut dyn crate::instrument::Instrument,
    controls: &[EffectControl],
) {
    chords(block, synth, controls);
    let bend = ((block * 97) % 16384) as u16;
    synth.pitch_bend(bend);
    synth.control_change(1, (block % 256).abs_diff(128).min(127) as u8);
}

/// A 16-note chord every 48 blocks, its notes spread over the first half
/// of the block, released after 32: every voice starts at once.
fn chords16(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    let root = 30 + ((block / 48) * 5 % 12) as u8;
    if block.is_multiple_of(48) {
        for i in 0..16u8 {
            synth.note_on_at(root + 3 * i, 60 + 4 * i, 0, i as u32 * 8, false);
        }
    }
    if block % 48 == 32 {
        for i in 0..16u8 {
            synth.note_off_at(root + 3 * i, 0, 0, 0, false);
        }
    }
}

/// Twenty overlapping notes, never released until block 300: voices are
/// stolen, then everything releases.
fn steal(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    if block < 200 && block.is_multiple_of(10) {
        synth.note_on(30 + (block / 10) as u8 * 3, 100);
    }
    if block == 300 {
        for n in 0..20u8 {
            synth.note_off(30 + n * 3);
        }
    }
}

/// `chords`, with the sections a voice skips while they do nothing
/// switched on and off under held notes every 5 blocks: Osc 2 and 3's
/// Levels, both cross-mod Amounts, the three LFO depths, and Filter Type
/// through Off, LP and C1. A skipped section must come back exactly where
/// it would have been.
fn sections_toggling(
    block: usize,
    synth: &mut dyn crate::instrument::Instrument,
    controls: &[EffectControl],
) {
    chords(block, synth, controls);
    let on = (block / 5) % 2 == 1;
    let pick = |value: f32| if on { value } else { 0.0 };
    set_control(controls, "Osc 2 Level", pick(0.6));
    set_control(controls, "Osc 3 Level", pick(0.4));
    set_control(controls, "Mod Osc 1 -> Osc 2 Amount", pick(0.5));
    set_control(controls, "Mod Osc 2 -> Osc 3 Amount", pick(0.7));
    set_control(controls, "LFO Pitch Depth", pick(40.0));
    set_control(controls, "LFO Filter Depth", pick(30.0));
    set_control(controls, "LFO Amp Depth", pick(50.0));
    set_control(controls, "Filter Type", [0.0, 1.0, 4.0][(block / 7) % 3]);
}

/// `chords`, with every control moving each block (waveforms, filter and
/// cross-mod types included), and a transport-stop reset at block 400.
fn everything_moving(
    block: usize,
    synth: &mut dyn crate::instrument::Instrument,
    controls: &[EffectControl],
) {
    chords_bend_wheel(block, synth, controls);
    wiggle(controls, block);
    if block == 400 {
        synth.reset();
    }
}

/// Renders `blocks` blocks of `script` on `path`'s synth.
fn render_synth(
    path: &Path,
    preset: &[(&str, f32)],
    script: SynthScript,
    blocks: usize,
) -> Vec<f32> {
    let info = plugin_info(path);
    let (mut synth, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("synth loads");
    // The scenarios' 16-note chords and steals are written for 16 voices,
    // whatever the Voices default.
    set_control(&controls, "Voices", 16.0);
    for &(name, value) in preset {
        set_control(&controls, name, value);
    }
    let transport = transport();
    let mut out = vec![0.0f32; blocks * FRAMES * 2];
    for (block, chunk) in out.chunks_mut(FRAMES * 2).enumerate() {
        script(block, synth.as_mut(), &controls);
        synth.render(chunk, 2, 48_000, 1.0, 1.0, &transport);
    }
    out
}

/// The TriadicSynth with `keys` notes (16, or 17 to make a steal) from
/// `lowest` up in semitones, struck at block 0 and held, or struck every
/// `restrike` blocks and released halfway (each strike a note-on burst
/// into 16 idle voices, once the default 200 ms release has run out: its
/// block is the worst one; with 17 the last steals the first, which fades
/// out over 3 ms beside the other 16).
fn synth16_subject(
    path: &Path,
    preset: &[(&str, f32)],
    lowest: u8,
    restrike: Option<usize>,
    keys: u8,
) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut synth, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("synth loads");
    // All 16, whatever the Voices default.
    set_control(&controls, "Voices", 16.0);
    for &(name, value) in preset {
        set_control(&controls, name, value);
    }
    let transport = transport();
    Box::new(move |block, out| {
        if block == 0 || restrike.is_some_and(|n| block.is_multiple_of(n)) {
            for key in lowest..lowest + keys {
                synth.note_on_at(key, 100, 0, 0, false);
            }
        }
        if restrike.is_some_and(|n| block % n == n / 2) {
            for key in lowest..lowest + keys {
                synth.note_off(key);
            }
        }
        out.fill(0.0);
        synth.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// A `bench_triadic_synth_voices` line: its label, the controls it sets
/// its restrike period, if a burst, and how many keys it strikes.
type VoicesPatch = (&'static str, Vec<(&'static str, f32)>, Option<usize>, u8);

/// The TriadicSynth at 16 voices, from C3 and from C6, over the patches
/// the 2026-10-17 review priced, plus note-on bursts, as µs per block and
/// share of the block's 5333 µs. Against a baseline build when
/// `SLIMPHONIC_BENCH_BASELINE` names one (interleaved, as `measure` does;
/// `SLIMPHONIC_BENCH_COMPARE=1` bit-compares too):
/// `cargo test --release bench_triadic_synth_voices -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_triadic_synth_voices() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE").map(PathBuf::from);
    let compare = crate::env_switch::read_off_by_default("SLIMPHONIC_BENCH_COMPARE");
    let (dir, file) = ("slimphonic_triadic_synth", "triadic_synth.clap");
    let current = plugin_path(dir, file, None).expect("the current .clap");
    let old = baseline_dir
        .as_deref()
        .and_then(|b| plugin_path(dir, file, Some(b)));
    let lfo_lp: Vec<(&str, f32)> = vec![
        ("LFO Pitch Depth", 50.0),
        ("LFO Filter Depth", 50.0),
        ("LFO Rate", 5.0),
        ("Filter Type", 1.0),
        ("Filter Cutoff", 2000.0),
    ];
    let unison7: Vec<(&str, f32)> = SYNTH_STACKED_FM_SKEW[..5].to_vec();
    let chaos = |kind: Kind| -> Vec<(&str, f32)> {
        vec![
            ("Osc 1 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 2 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 2 Level", 0.7),
            ("Osc 1 Freedom", 0.5),
            ("Osc 2 Freedom", 0.5),
        ]
    };
    let comb = |filter_type: f32| -> Vec<(&str, f32)> {
        vec![("Filter Type", filter_type), ("Filter Resonance", 75.0)]
    };
    let skewed: Vec<(&str, f32)> = vec![
        ("Osc 1 Waveform", 1.0),
        ("Osc 1 Freedom", 0.5),
        ("Osc 2 Waveform", 2.0),
        ("Osc 2 Level", 0.7),
    ];
    // Sections set up but doing nothing: Osc 2 and a 7-voice Osc 3 at
    // Level 0, both routes FM at Amount 0, the LFO running at depth 0, the
    // filter Off with its controls set.
    let sections_off: Vec<(&str, f32)> = vec![
        ("Osc 2 Waveform", 1.0),
        ("Osc 3 Unison Voices", 7.0),
        ("Mod Osc 1 -> Osc 2 Type", 1.0),
        ("Mod Osc 2 -> Osc 3 Type", 1.0),
        ("LFO Rate", 5.0),
        ("Filter Cutoff", 1500.0),
        ("Filter Resonance", 50.0),
    ];
    let patches: Vec<VoicesPatch> = vec![
        ("default saw", Vec::new(), None, 16),
        ("sections off", sections_off, None, 16),
        ("saw + LFO + LP", lfo_lp.clone(), None, 16),
        // The same with Filter Chaos at 0.8 and a resonant filter: the
        // damping and clip path, the drift per frame.
        (
            "+ Filter Chaos .8",
            [
                lfo_lp,
                vec![("Filter Resonance", 80.0), ("Filter Chaos", 0.8)],
            ]
            .concat(),
            None,
            16,
        ),
        ("3 saws, uni 7", unison7, None, 16),
        (
            "+ FM 1>2>3, Chaos .4",
            SYNTH_STACKED_FM_SKEW.to_vec(),
            None,
            16,
        ),
        // The same at analog Chaos 0.8 (vintage) and 1 (caricature): each
        // basic oscillator copy runs its analog model, the stack's copies
        // stereo.
        ("+ FM 1>2>3, Chaos .8", stacked_fm_at(0.8), None, 16),
        ("+ FM 1>2>3, Chaos 1", stacked_fm_at(1.0), None, 16),
        // The heaviest patch with every LFO -> Osc row heard: Osc 1 Level,
        // Osc 2 Pan, Osc 3 (the 7-voice stack) Fine, Free, a phase-in.
        (
            "+ LFO Level/Pan/Fine",
            [
                stacked_fm_at(0.8),
                vec![
                    ("Osc LFO Rate", 5.0),
                    ("Osc LFO Retrig", 0.0),
                    ("Osc LFO Phase In", 100.0),
                    ("Osc 1 LFO Target", 2.0),
                    ("Osc 1 LFO Depth", 80.0),
                    ("Osc 2 LFO Target", 3.0),
                    ("Osc 2 LFO Depth", 100.0),
                    ("Osc 3 LFO Target", 4.0),
                    ("Osc 3 LFO Depth", 60.0),
                ],
            ]
            .concat(),
            None,
            16,
        ),
        // Every row heard, synced to the song: the clock read per grid step.
        (
            "+ LFO Sync",
            [
                stacked_fm_at(0.8),
                vec![
                    ("Osc LFO Sync", 1.0),
                    ("Osc LFO Retrig", 0.0),
                    ("Osc 1 LFO Target", 2.0),
                    ("Osc 1 LFO Depth", 80.0),
                    ("Osc 2 LFO Target", 3.0),
                    ("Osc 2 LFO Depth", 100.0),
                    ("Osc 3 LFO Target", 4.0),
                    ("Osc 3 LFO Depth", 60.0),
                ],
            ]
            .concat(),
            None,
            16,
        ),
        // The same with Jitter 1 and Osc 1's row on Chaos: per-row cursors
        // and the analog settings remade every grid step.
        (
            "+ LFO Jitter, Chaos",
            [
                stacked_fm_at(0.8),
                vec![
                    ("Osc LFO Rate", 5.0),
                    ("Osc LFO Retrig", 0.0),
                    ("Osc LFO Jitter", 1.0),
                    ("Osc 1 LFO Target", 1.0),
                    ("Osc 1 LFO Depth", 50.0),
                    ("Osc 2 LFO Target", 3.0),
                    ("Osc 2 LFO Depth", 100.0),
                    ("Osc 3 LFO Target", 4.0),
                    ("Osc 3 LFO Depth", 60.0),
                ],
            ]
            .concat(),
            None,
            16,
        ),
        ("Rössler 1+2", chaos(Kind::Rossler), None, 16),
        // The combs (Filter Type 4 C1, 5 C1 twice, 6 C2), at Resonance 75;
        // a baseline from before them reads these types as something else.
        ("saw, C1", comb(4.0), None, 16),
        ("saw, C1 twice", comb(5.0), None, 16),
        ("saw, C2", comb(6.0), None, 16),
        (
            "Rössler 1+2, C1",
            [chaos(Kind::Rossler), comb(4.0)].concat(),
            None,
            16,
        ),
        ("Triangle sk + Block", skewed, None, 16),
        ("burst: saw", Vec::new(), Some(96), 16),
        ("burst: Duffing 1+2", chaos(Kind::Duffing), Some(96), 16),
        // The 17th key steals: one voice fading out beside 16.
        ("burst: 17-note saw", Vec::new(), Some(96), 17),
    ];
    let budget = FRAMES as f64 / 48_000.0 * 1e6;
    println!(
        "[bench] triadic 16 voices, µs per {FRAMES}-frame block (median of 5 x 400){}",
        old.as_ref()
            .map_or(String::new(), |p| format!(", baseline {}", p.display()))
    );
    for (lowest, from) in [(48u8, "C3"), (84, "C6")] {
        for (label, preset, restrike, keys) in &patches {
            let make = |p: &Path| synth16_subject(p, preset, lowest, *restrike, *keys);
            // A baseline from before a patch's params existed has no row.
            let baseline = old.as_deref().filter(|p| knows_every_control(p, preset));
            let m = measure_sized(FRAMES, 5, 400, make(&current), baseline.map(make), compare);
            let mut line = format!(
                "[bench] {label:<20} {from} {:>8.1} µs {:>5.1} % (worst {:>6.0})",
                m.current.median,
                m.current.median / budget * 100.0,
                m.current.worst
            );
            if let Some(b) = m.baseline {
                line += &format!(
                    " | baseline {:>8.1} µs {:>5.1} % (worst {:>6.0}) | {:.2}x",
                    b.median,
                    b.median / budget * 100.0,
                    b.worst,
                    b.median / m.current.median
                );
            }
            if let Some(d) = m.diffs {
                line += &format!(" | {d} differing samples");
            }
            println!("{line}");
        }
    }
}

/// The Slim Piano's scenes, played through the `.clap`. The same keys, velocities and cycle as
/// `piano_core`'s `bench_piano_engine_counts`, which asserts the voice counts each one claims
/// (the plugin exposes none): `Worst` 64 held notes (32 of them blend pairs, the unison cap,
/// 16 release noises, the pedal down so the bank rings), `Chord10` a pedalled ten-note chord
/// restruck so its blends always sound, `Chord10Held` the same struck once, `Idle` nothing.
#[derive(Clone, Copy, PartialEq)]
enum PianoScene {
    Worst,
    Chord10,
    Chord10Held,
    Idle,
}

/// A `bench_piano_voices` row: its label, scene, parameters and budget text.
type PianoRow<'a> = (&'a str, PianoScene, &'a [(&'a str, f32)], &'a str);

/// A velocity that blends two layers on the real grand, and one that does not (`piano_core`
/// finds them by trying).
const PIANO_BLEND: u8 = 70;
const PIANO_PLAIN: u8 = 90;
/// Blocks in the cycle: shorter than the blend's 0.3 s and the shortest release noise.
const PIANO_CYCLE: usize = 48;
const PIANO_CHORD: [u8; 10] = [48, 52, 55, 60, 64, 67, 72, 76, 79, 84];

/// The Piano with `params` set, playing `scene`. The pedal is up for a strike and goes down
/// 16 frames later (a note struck over a ringing one with the pedal down keeps both).
fn piano_subject(path: &Path, scene: PianoScene, params: &[(&str, f32)]) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut piano, controls) = instantiate_instrument(&info, 48_000, FRAMES).expect("piano loads");
    for &(name, value) in params {
        set_control(&controls, name, value);
    }
    let transport = transport();
    Box::new(move |block, out| {
        let at = block % PIANO_CYCLE;
        match scene {
            PianoScene::Worst => {
                if at == 0 {
                    piano.control_change_at(64, 0, 0, 0, false);
                    for (i, key) in (33u8..97).enumerate() {
                        let velocity = if i % 2 == 0 { PIANO_BLEND } else { PIANO_PLAIN };
                        piano.note_on_at(key, velocity, 0, 0, false);
                    }
                }
                if at == 1 {
                    for key in (33u8..97).skip(1).step_by(4) {
                        piano.note_off_at(key, 64, 0, 0, false);
                    }
                }
                if at == 3 {
                    piano.control_change_at(64, 127, 0, 0, false);
                }
            }
            PianoScene::Chord10 | PianoScene::Chord10Held => {
                if block == 0 || (scene == PianoScene::Chord10 && at == 0) {
                    piano.control_change_at(64, 0, 0, 0, false);
                    for key in PIANO_CHORD {
                        piano.note_on_at(key, PIANO_BLEND, 0, 0, false);
                    }
                    piano.control_change_at(64, 127, 0, 16, false);
                }
            }
            PianoScene::Idle => {}
        }
        out.fill(0.0);
        piano.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The loudest sample of `blocks` blocks of `subject`: a build that played nothing would
/// otherwise pass any budget.
fn peak_of(mut subject: Subject<'static>, blocks: usize) -> f32 {
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut peak = 0.0f32;
    for block in 0..blocks {
        subject(block, &mut out);
        peak = out.iter().fold(peak, |p, s| p.max(s.abs()));
    }
    peak
}

/// The Slim Piano against the plan's CPU budgets (R1 `worst`, R2 `chord10`, R4 `electric_fx`),
/// µs per 256-frame block (median of batches, p90 and worst of single blocks) and the share of
/// the 5333 µs period; note `powerprofilesctl get`. The sound sets are read from
/// `<the .clap's folder>/../sounds/`. With `SLIMPHONIC_BENCH_BASELINE=<dir holding the old
/// piano.clap>` (its sets at `<dir>/../sounds/`) the old build runs interleaved
/// (`SLIMPHONIC_BENCH_COMPARE=1` bit-compares): both builds are asserted to have made sound
/// first. `cargo test --release bench_piano_voices -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_piano_voices() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE").map(PathBuf::from);
    let compare = crate::env_switch::read_off_by_default("SLIMPHONIC_BENCH_COMPARE");
    let (dir, file) = ("slimphonic_piano", "piano.clap");
    let current = plugin_path(dir, file, None).expect("the current .clap");
    let old = baseline_dir
        .as_deref()
        .and_then(|b| plugin_path(dir, file, Some(b)));
    let electric_fx: Vec<(&str, f32)> = vec![
        ("Sound", 2.0),
        ("Drive", 1.0),
        ("Chorus", 1.0),
        ("Tremolo", 1.0),
    ];
    let electric: Vec<(&str, f32)> = vec![("Sound", 2.0)];
    let scenes: [PianoRow; 6] = [
        ("worst", PianoScene::Worst, &[], "R1 <= 640 us (12 %)"),
        ("chord10", PianoScene::Chord10, &[], "R2 <= 213 us (4 %)"),
        ("chord10 held", PianoScene::Chord10Held, &[], ""),
        ("idle", PianoScene::Idle, &[], ""),
        ("electric chord10", PianoScene::Chord10, &electric, ""),
        (
            "electric_fx",
            PianoScene::Chord10,
            &electric_fx,
            "R4: fx - plain <= 20 us",
        ),
    ];
    let period = FRAMES as f64 / 48_000.0 * 1e6;
    println!(
        "[bench] piano, µs per {FRAMES}-frame block (period {period:.0} µs){}",
        old.as_ref()
            .map_or(String::new(), |p| format!(", baseline {}", p.display()))
    );
    for (label, scene, params, budget) in scenes {
        let make = |p: &Path| piano_subject(p, scene, params);
        if scene != PianoScene::Idle {
            assert!(
                peak_of(make(&current), 120) > 1e-3,
                "{label}: current is silent"
            );
            if let Some(old) = &old {
                assert!(
                    peak_of(make(old), 120) > 1e-3,
                    "{label}: baseline is silent"
                );
            }
        }
        let m = measure(make(&current), old.as_deref().map(make), compare);
        let mut line = format!(
            "[bench] {label:<17} {:>7.1} µs (p90 {:>7.1}, worst {:>7.1}) {:>5.2} % {budget}",
            m.current.median,
            m.current.p90,
            m.current.worst,
            m.current.median / period * 100.0
        );
        if let Some(b) = m.baseline {
            line += &format!(
                " | baseline {:>7.1} µs (p90 {:>7.1}, worst {:>7.1}) | {:.2}x",
                b.median,
                b.p90,
                b.worst,
                b.median / m.current.median
            );
        }
        if let Some(d) = m.diffs {
            line += &format!(" | {d} differing samples");
        }
        println!("{line}");
    }
}

/// Old vs new TriadicSynth, bit for bit, over scenarios covering every
/// waveform, unison, each cross-mod and filter type, both fade
/// directions, the LFO, envelope tension and hold, velocity, pitch bend,
/// mod wheel, voice stealing, note-off and reset. Needs
/// `SLIMPHONIC_BENCH_BASELINE=<dir holding the old triadic_synth.clap>`:
/// `cargo test --release ab_triadic_synth -- --ignored --nocapture`.
#[test]
#[ignore = "A/B against a baseline build: run by hand with SLIMPHONIC_BENCH_BASELINE set"]
fn ab_triadic_synth() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE")
        .map(PathBuf::from)
        .expect("SLIMPHONIC_BENCH_BASELINE names the old build's folder");
    let (dir, file) = ("slimphonic_triadic_synth", "triadic_synth.clap");
    let current = plugin_path(dir, file, None).expect("the current .clap");
    let old = plugin_path(dir, file, Some(&baseline_dir)).expect("the baseline .clap");

    let unison = |wave: f32| -> Vec<(&'static str, f32)> {
        vec![
            ("Osc 1 Waveform", wave),
            ("Osc 3 Unison Detune", 20.0),
            ("Osc 3 Unison Width", 100.0),
            ("Osc 2 Waveform", wave),
            ("Osc 2 Level", 0.5),
            ("Osc 2 Coarse", -12.0),
            ("Osc 2 Fine", 13.0),
            ("Osc 2 Pan", -0.6),
            ("Osc 3 Waveform", (wave + 1.0) % 5.0),
            ("Osc 3 Level", 0.3),
            ("Osc 3 Unison Voices", 5.0),
            ("Osc 3 Pan", 0.8),
        ]
    };
    let cross_mod = |kind: f32| -> Vec<(&'static str, f32)> {
        vec![
            ("Osc 2 Level", 0.7),
            ("Osc 3 Level", 0.5),
            ("Osc 2 Waveform", 1.0),
            ("Osc 3 Waveform", 2.0),
            ("Osc 3 Coarse", 12.0),
            ("Mod Osc 1 -> Osc 2 Type", kind),
            ("Mod Osc 1 -> Osc 2 Amount", 0.6),
            ("Mod Osc 2 -> Osc 3 Type", kind),
            ("Mod Osc 2 -> Osc 3 Amount", 0.9),
            ("Mod Osc 2 -> Osc 3 Mod Wheel", 1.0),
        ]
    };
    let filter = |kind: f32| -> Vec<(&'static str, f32)> {
        vec![
            ("Osc 3 Level", 0.5),
            ("Osc 3 Unison Voices", 3.0),
            ("Filter Type", kind),
            ("Filter Cutoff", 900.0),
            ("Filter Resonance", 80.0),
            ("Filter Keytrack", 100.0),
            ("LFO Filter Depth", 60.0),
            ("LFO Rate", 3.0),
        ]
    };
    let fade = |fade_in: f32, fade_out: f32| -> Vec<(&'static str, f32)> {
        vec![
            ("Filter Type", 1.0),
            ("Filter Cutoff", 2000.0),
            ("Filter Resonance", 40.0),
            ("Filter Fade In Time", 700.0),
            ("Filter Fade In Semitones", fade_in),
            ("Filter Fade Out Time", 300.0),
            ("Filter Fade Out Semitones", fade_out),
            ("Release", 400.0),
        ]
    };
    let envelope_lfo: Vec<(&'static str, f32)> = vec![
        ("Attack", 30.0),
        ("Attack Tension", 0.7),
        ("Hold", 20.0),
        ("Decay", 250.0),
        ("Decay Tension", -0.5),
        ("Sustain", 0.4),
        ("Release", 150.0),
        ("Release Tension", 0.4),
        ("LFO Rate", 7.0),
        ("LFO Pitch Depth", 100.0),
        ("LFO Amp Depth", 80.0),
    ];
    let steal_patch: Vec<(&'static str, f32)> = vec![("Release", 2000.0), ("Sustain", 1.0)];
    // Chaos generator `kind` on Osc 1 and 2, at two Freedoms.
    let chaos = |kind: Kind| -> Vec<(&'static str, f32)> {
        vec![
            ("Osc 1 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 1 Freedom", 0.3),
            ("Osc 2 Waveform", wave(OscWave::Chaos(kind))),
            ("Osc 2 Freedom", 0.8),
            ("Osc 2 Level", 0.6),
            ("Osc 2 Coarse", 7.0),
        ]
    };

    let mut scenarios: Vec<SynthScenario> = Vec::new();
    scenarios.push(("default patch".into(), Vec::new(), chords));
    for wave in 0..5 {
        scenarios.push((
            format!("waveform {wave} + unison"),
            unison(wave as f32),
            chords,
        ));
    }
    for (name, kind) in [("FM", 1.0), ("AM", 2.0), ("RM", 3.0)] {
        scenarios.push((
            format!("cross-mod {name}"),
            cross_mod(kind),
            chords_bend_wheel,
        ));
    }
    for (name, kind) in [("LP", 1.0), ("HP", 2.0), ("BP", 3.0)] {
        scenarios.push((format!("filter {name}"), filter(kind), chords));
    }
    scenarios.push(("fade +in/-out".into(), fade(24.0, -36.0), chords));
    scenarios.push(("fade -in/+out".into(), fade(-24.0, 12.0), chords));
    scenarios.push(("envelope + LFO".into(), envelope_lfo, chords_bend_wheel));
    scenarios.push(("pitch bend + wheel".into(), Vec::new(), chords_bend_wheel));
    scenarios.push(("voice stealing".into(), steal_patch.clone(), steal));
    for kind in Kind::ALL {
        scenarios.push((
            format!("chaos {} chords", kind.name()),
            chaos(kind),
            chords16,
        ));
    }
    scenarios.push((
        "chaos Duffing, stealing".into(),
        [chaos(Kind::Duffing), steal_patch].concat(),
        steal,
    ));
    // The skew on every basic waveform, unison and stacked cross-mod (FM
    // phases go negative), with the LFO on pitch and cutoff.
    let skew: Vec<(&'static str, f32)> = vec![
        ("Osc 1 Freedom", 0.4),
        ("Osc 2 Freedom", 0.7),
        ("Osc 3 Freedom", 0.25),
    ];
    for wave in 0..5 {
        scenarios.push((
            format!("skew, waveform {wave} + unison"),
            [unison(wave as f32), skew.clone()].concat(),
            chords,
        ));
    }
    scenarios.push((
        "skew, stacked FM, LFO".into(),
        [
            SYNTH_STACKED_FM_SKEW.to_vec(),
            vec![
                ("Filter Type", 1.0),
                ("Filter Cutoff", 1500.0),
                ("LFO Pitch Depth", 60.0),
                ("LFO Filter Depth", 40.0),
                ("LFO Rate", 4.0),
            ],
        ]
        .concat(),
        chords_bend_wheel,
    ));
    scenarios.push((
        "chaos Rössler, LFO, BP".into(),
        [
            chaos(Kind::Rossler),
            vec![
                ("Filter Type", 3.0),
                ("LFO Pitch Depth", 80.0),
                ("LFO Filter Depth", 50.0),
                ("LFO Rate", 6.0),
            ],
        ]
        .concat(),
        chords_bend_wheel,
    ));
    // Noise at Freedom 0 (white, which must stay as it was), on Osc 1 and
    // 2, and stacked into a unison Osc 3 by FM and RM.
    scenarios.push((
        "noise, Freedom 0, stacked".into(),
        vec![
            ("Osc 1 Waveform", wave(OscWave::Basic(BasicWave::Noise))),
            ("Osc 2 Waveform", wave(OscWave::Basic(BasicWave::Noise))),
            ("Osc 2 Level", 0.5),
            ("Osc 3 Level", 0.5),
            ("Osc 3 Unison Voices", 5.0),
            ("Mod Osc 1 -> Osc 2 Type", 1.0),
            ("Mod Osc 1 -> Osc 2 Amount", 0.3),
            ("Mod Osc 2 -> Osc 3 Type", 3.0),
            ("Mod Osc 2 -> Osc 3 Amount", 0.8),
        ],
        chords,
    ));
    // FM from a skewed Osc 1 into a chaos Osc 2, the wheel moving the
    // Amount; and Noise sloped pink and brown.
    scenarios.push((
        "chaos Duffing under FM".into(),
        [
            chaos(Kind::Duffing),
            vec![
                ("Osc 1 Waveform", wave(OscWave::Basic(BasicWave::Sine))),
                ("Osc 1 Freedom", 0.4),
                ("Mod Osc 1 -> Osc 2 Type", 1.0),
                ("Mod Osc 1 -> Osc 2 Amount", 0.5),
                ("Mod Osc 1 -> Osc 2 Mod Wheel", 1.0),
            ],
        ]
        .concat(),
        chords_bend_wheel,
    ));
    for (slope, freedom) in [("pink", 0.5), ("brown", 1.0)] {
        scenarios.push((
            format!("noise, {slope}"),
            vec![
                ("Osc 1 Waveform", wave(OscWave::Basic(BasicWave::Noise))),
                ("Osc 1 Freedom", freedom),
            ],
            chords,
        ));
    }
    scenarios.push((
        "full patch, all moving".into(),
        SYNTH_FULL_PATCH.to_vec(),
        everything_moving,
    ));
    // Sections skipped while they do nothing, switched on under held notes:
    // FM into a 5-voice stack, RM (silent at Amount 0) with pink Noise
    // feeding it, and AM into a chaos target with a sloped Noise source.
    let toggled = |kind: f32| -> Vec<(&'static str, f32)> {
        vec![
            ("Osc 2 Waveform", 1.0),
            ("Osc 3 Waveform", 2.0),
            ("Osc 3 Unison Voices", 5.0),
            ("Mod Osc 1 -> Osc 2 Type", kind),
            ("Mod Osc 2 -> Osc 3 Type", kind),
            ("Osc 1 Freedom", 0.3),
            ("LFO Rate", 5.0),
            ("Filter Cutoff", 1500.0),
            ("Filter Resonance", 60.0),
        ]
    };
    scenarios.push((
        "sections toggling, FM".into(),
        toggled(1.0),
        sections_toggling,
    ));
    scenarios.push((
        "sections toggling, RM, pink".into(),
        [
            toggled(3.0),
            vec![
                ("Osc 1 Waveform", wave(OscWave::Basic(BasicWave::Noise))),
                ("Osc 1 Freedom", 0.5),
            ],
        ]
        .concat(),
        sections_toggling,
    ));
    scenarios.push((
        "sections toggling, AM, chaos".into(),
        [
            toggled(2.0),
            vec![
                ("Osc 1 Waveform", wave(OscWave::Basic(BasicWave::Noise))),
                ("Osc 1 Freedom", 0.7),
                ("Osc 2 Waveform", wave(OscWave::Chaos(Kind::Rossler))),
            ],
        ]
        .concat(),
        sections_toggling,
    ));

    const BLOCKS: usize = 600;
    let mut worst = 0.0f32;
    for (name, preset, script) in &scenarios {
        let a = render_synth(&current, preset, *script, BLOCKS);
        let b = render_synth(&old, preset, *script, BLOCKS);
        let differing = a
            .iter()
            .zip(&b)
            .filter(|(x, y)| x.to_bits() != y.to_bits())
            .count();
        let max_diff = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        let peak = b.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
        println!(
            "[ab] {name:<26} {differing:>7} of {} samples differ, max |diff| {max_diff:e} (peak {peak:.3})",
            a.len()
        );
        assert!(peak > 0.01, "{name}: the scenario makes sound");
        worst = worst.max(max_diff);
    }
    assert!(worst < 1e-6, "max |diff| {worst:e} over every scenario");
}

/// One Luthier scenario: its name, controls set up front, and the script
/// run before each block.
type LuthierScenario = (&'static str, &'static [(&'static str, f32)], SynthScript);

fn no_notes(_: usize, _: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {}

/// A four-note pluck every 64 blocks, released after 20.
fn plucks(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    let keys = [45u8, 52, 57, 61];
    if block.is_multiple_of(64) {
        for &k in &keys {
            synth.note_on_at(k, 100, 0, 0, false);
        }
    }
    if block % 64 == 20 {
        for &k in &keys {
            synth.note_off_at(k, 0, 0, 0, false);
        }
    }
}

/// `plucks` while mic 1 walks round the box (its angle moved every
/// block, as automation or a drag would): the mics placed again each
/// sub-block. A Luthier without mics (an old build) just plucks.
fn plucks_mic_walking(
    block: usize,
    synth: &mut dyn crate::instrument::Instrument,
    controls: &[EffectControl],
) {
    plucks(block, synth, controls);
    if let Some(c) = controls.iter().find(|c| c.has_name("Mic 1 angle")) {
        c.value.set(-180.0 + (block % 360) as f32);
    }
}

/// A note every 320 blocks (1.7 s) over 24 keys, each released after 8: with
/// Sustain on, released voices pile up until they retire.
fn arpeggio(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    let key = |b: usize| 40 + ((b / 320) % 24) as u8 * 2;
    if block.is_multiple_of(320) {
        synth.note_on_at(key(block), 90, 0, 0, false);
    }
    if block % 320 == 8 {
        synth.note_off_at(key(block), 0, 0, 0, false);
    }
}

/// One four-note pluck at block 0, released at block 20, then nothing:
/// the released voices' tails and what runs once they are gone.
fn one_pluck(block: usize, synth: &mut dyn crate::instrument::Instrument, c: &[EffectControl]) {
    if block < 64 {
        plucks(block, synth, c);
    }
}

/// Sixteen held notes (E2 up in minor thirds), struck at block 0.
fn chord16(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    if block == 0 {
        for i in 0..16u8 {
            synth.note_on_at(40 + 3 * i, 100, 0, 0, false);
        }
    }
}

/// Eight held notes, struck at block 0.
fn chord8(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    if block == 0 {
        for i in 0..8u8 {
            synth.note_on_at(40 + 3 * i, 100, 0, 0, false);
        }
    }
}

/// `chord8` with the Damping knob swept every block (automation).
fn chord8_damping(
    block: usize,
    synth: &mut dyn crate::instrument::Instrument,
    c: &[EffectControl],
) {
    chord8(block, synth, c);
    let x = 0.5 + 0.4 * (block as f32 * 0.05).sin();
    set_control(c, "Damping", 2.0 + 20.0 * x);
}

/// `plucks` with the Root gliding (the background bank retunes).
fn plucks_root(block: usize, synth: &mut dyn crate::instrument::Instrument, c: &[EffectControl]) {
    plucks(block, synth, c);
    set_control(c, "Root", 48.0 + 12.0 * (block as f32 * 0.01).sin());
}

/// Four held bows on the High tier.
fn bows(block: usize, synth: &mut dyn crate::instrument::Instrument, _: &[EffectControl]) {
    if block == 0 {
        for k in [48u8, 52, 55, 60] {
            synth.note_on_at(k, 100, 0, 0, false);
        }
    }
}

const LUTHIER_SCENARIOS: &[LuthierScenario] = &[
    ("idle", &[], no_notes),
    ("one pluck + tail", &[], one_pluck),
    ("plucks", &[], plucks),
    ("arpeggio, Sustain on", &[("Sustain", 1.0)], arpeggio),
    ("plucks High", &[("Quality", 1.0)], plucks),
    (
        "hammers High",
        &[("Quality", 1.0), ("Exciter", 2.0)],
        plucks,
    ),
    ("16 held Eco", &[("Damping", 30.0)], chord16),
    (
        "16 held High",
        &[("Damping", 30.0), ("Quality", 1.0)],
        chord16,
    ),
    // The Grand must cost no more than the Upright (same modal bank,
    // same residual table length).
    (
        "16 held Eco Upright",
        &[("Damping", 30.0), ("Shape", 0.0)],
        chord16,
    ),
    (
        "16 held Eco Grand",
        &[("Damping", 30.0), ("Shape", 3.0)],
        chord16,
    ),
    (
        "16 held High Upright",
        &[("Damping", 30.0), ("Quality", 1.0), ("Shape", 0.0)],
        chord16,
    ),
    (
        "16 held High Grand",
        &[("Damping", 30.0), ("Quality", 1.0), ("Shape", 3.0)],
        chord16,
    ),
    ("8 held Damping moving", &[], chord8_damping),
    (
        "8 held vibrato",
        &[("Damping", 30.0), ("Vib depth", 50.0), ("Vib delay", 0.0)],
        chord8,
    ),
    ("4 bows High", &[("Exciter", 3.0), ("Quality", 1.0)], bows),
    (
        "plucks + 4 sympathetic",
        &[("Sympathetic strings", 4.0)],
        plucks,
    ),
    ("plucks + Wide", &[("Background range", 2.0)], plucks),
    ("plucks, mic 1 walking", &[], plucks_mic_walking),
    ("idle Wide", &[("Background range", 2.0)], no_notes),
    (
        "plucks + Wide, Root gliding",
        &[("Background range", 2.0)],
        plucks_root,
    ),
];

/// A Luthier running `script` with `preset`.
fn luthier_subject(
    path: &Path,
    preset: &'static [(&'static str, f32)],
    script: SynthScript,
) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut synth, controls) =
        instantiate_instrument(&info, 48_000, FRAMES).expect("luthier loads");
    for &(name, value) in preset {
        set_control(&controls, name, value);
    }
    let transport = transport();
    Box::new(move |block, out| {
        script(block, synth.as_mut(), &controls);
        out.fill(0.0);
        synth.render(out, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// Luthier CPU scenarios, old vs new interleaved in one process (plan
/// 26's audit items are judged by these): `SLIMPHONIC_BENCH_BASELINE=<dir
/// holding the old luthier.clap> cargo test --release bench_luthier --
/// --ignored --nocapture --test-threads=1`. Prints µs per 256-frame block
/// (median of 5 x 400) and new/old.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_luthier() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE").map(PathBuf::from);
    let compare = crate::env_switch::read_off_by_default("SLIMPHONIC_BENCH_COMPARE");
    let (dir, file) = ("slimphonic_luthier", "luthier.clap");
    let only = std::env::var("SLIMPHONIC_BENCH_ONLY").ok();
    for &(name, preset, script) in LUTHIER_SCENARIOS {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let current = luthier_subject(&plugin_path(dir, file, None).unwrap(), preset, script);
        let old = baseline_dir
            .as_deref()
            .and_then(|b| plugin_path(dir, file, Some(b)))
            .map(|p| luthier_subject(&p, preset, script));
        let m = measure_sized(FRAMES, 5, 400, current, old, compare);
        let ratio = m.baseline.map_or(String::new(), |b| {
            format!("  new/old {:.3}", m.current.median / b.median)
        });
        println!(
            "[bench] luthier {name:<28} {:>8.1} µs{}{ratio}{}",
            m.current.median,
            m.baseline
                .map_or(String::new(), |b| format!(" | old {:>8.1} µs", b.median)),
            m.diffs
                .map_or(String::new(), |d| format!(" | {d} differing samples")),
        );
    }
}

/// An effect in a one-slot chain gone idle: a burst of `noise`, then
/// silence until whatever it plays has died away (`idle_after` blocks),
/// then silence while measured. `sleep: false` keeps the host from letting
/// it sleep.
fn idle_effect_subject(path: &Path, idle_after: usize, sleep: bool) -> Subject<'static> {
    let info = plugin_info(path);
    let (mut effect, controls) = instantiate(&info, 48_000, FRAMES).expect("effect loads");
    if !sleep {
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .forbid_sleep_for_test();
    }
    let source = PluginSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let slot = EffectSlot::new(info.name.clone(), source, controls, effect, None);
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let transport = TransportInfo {
        playing: false,
        ..transport()
    };
    let mut scratch = Vec::new();
    let mut run = move |block: usize, out: &mut [f32], loud: bool| {
        if loud {
            noise(block, out);
        } else {
            out.fill(0.0);
        }
        chain.process(
            out,
            2,
            48_000,
            &transport,
            (block * FRAMES) as u64,
            crate::effects::InputLateness::NONE,
            &mut scratch,
            &mut |_, _| None,
        );
    };
    let mut out = vec![0.0f32; FRAMES * 2];
    for block in 0..idle_after {
        run(block, &mut out, block < 40);
    }
    Box::new(move |block, out| run(idle_after + block, out, false))
}

/// An instrument gone idle: one note, released, then `idle_after` blocks
/// for it to ring out before the measured silence. `sleep: false` keeps
/// the host from letting it sleep.
fn idle_instrument_subject(
    mut instrument: Box<dyn crate::instrument::Instrument>,
    idle_after: usize,
    sleep: bool,
) -> Subject<'static> {
    let render = idle_instrument(instrument.as_mut(), idle_after, sleep);
    Box::new(move |_, out| render(instrument.as_mut(), out))
}

/// `idle_instrument_subject` for a plugin created on its own main thread
/// (`OnMainThread`), which also destroys it there.
fn idle_live_subject(mut owner: OnMainThread, idle_after: usize, sleep: bool) -> Subject<'static> {
    let render = idle_instrument(owner.instrument(), idle_after, sleep);
    Box::new(move |_, out| render(owner.instrument(), out))
}

/// Plays `instrument` the note, rings it out, and returns how to render
/// one idle block.
fn idle_instrument(
    instrument: &mut dyn crate::instrument::Instrument,
    idle_after: usize,
    sleep: bool,
) -> impl Fn(&mut dyn crate::instrument::Instrument, &mut [f32]) {
    if !sleep {
        instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .unwrap()
            .forbid_sleep_for_test();
    }
    let transport = TransportInfo {
        playing: false,
        ..transport()
    };
    let mut out = vec![0.0f32; FRAMES * 2];
    instrument.note_on_at(60, 100, 0, 0, false);
    for block in 0..idle_after {
        if block == 20 {
            instrument.note_off_at(60, 0, 0, 0, false);
        }
        out.fill(0.0);
        instrument.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
    }
    move |instrument, out| {
        out.fill(0.0);
        instrument.render(out, 2, 48_000, 1.0, 1.0, &transport);
    }
}

/// What an idle plugin costs, sleeping against not:
/// `cargo test --release bench_idle_sleep -- --ignored --nocapture --test-threads=1`.
/// The bundled Reverb and Triadic Synth: this build's `.clap` (which lets
/// the host sleep it) against the same with sleeping forbidden, and against
/// `SLIMPHONIC_BENCH_BASELINE`'s older `.clap` if given (one that always
/// continues). A third-party instrument, `SLIMPHONIC_LIVE_CLAP` or else
/// `~/.clap/Actuate.clap` if installed, sleeping against forbidden. Each
/// pair interleaved block by block (`measure`), with its share of the
/// 256-frame block's budget.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_idle_sleep() {
    let baseline_dir = std::env::var_os("SLIMPHONIC_BENCH_BASELINE").map(PathBuf::from);
    let budget_us = FRAMES as f64 / 48_000.0 * 1e6;
    let line = |name: &str, label: &str, m: &Measured| {
        let mut text = format!(
            "[bench] idle {name:<14} {label:<18} {:>8.3} µs = {:>6.3} % (worst {:>5.0})",
            m.current.median,
            m.current.median / budget_us * 100.0,
            m.current.worst
        );
        if let Some(b) = m.baseline {
            text += &format!(
                " | against {:>8.3} µs = {:>6.3} % (worst {:>5.0})",
                b.median,
                b.median / budget_us * 100.0,
                b.worst
            );
        }
        println!("{text}");
    };
    println!("[bench] µs per idle {FRAMES}-frame block (median of {BATCHES} x {BATCH_BLOCKS})");
    // About 10 s of the Reverb's default 2.5 s Decay ringing out.
    let reverb = plugin_path("slimphonic_reverb", "reverb.clap", None).expect("the .clap");
    let idle_reverb = 2000;
    let m = measure(
        idle_effect_subject(&reverb, idle_reverb, true),
        Some(idle_effect_subject(&reverb, idle_reverb, false)),
        false,
    );
    line("reverb", "sleeps | never", &m);
    if let Some(old) = baseline_dir
        .as_deref()
        .and_then(|b| plugin_path("slimphonic_reverb", "reverb.clap", Some(b)))
    {
        let m = measure(
            idle_effect_subject(&reverb, idle_reverb, true),
            Some(idle_effect_subject(&old, idle_reverb, true)),
            false,
        );
        line("reverb", "new | baseline", &m);
    }
    let synth_at = |path: &Path| {
        instantiate_instrument(&plugin_info(path), 48_000, FRAMES)
            .expect("synth loads")
            .0
    };
    let triadic =
        plugin_path("slimphonic_triadic_synth", "triadic_synth.clap", None).expect("the .clap");
    let m = measure(
        idle_instrument_subject(synth_at(&triadic), 400, true),
        Some(idle_instrument_subject(synth_at(&triadic), 400, false)),
        false,
    );
    line("triadic_synth", "sleeps | never", &m);
    if let Some(old) = baseline_dir
        .as_deref()
        .and_then(|b| plugin_path("slimphonic_triadic_synth", "triadic_synth.clap", Some(b)))
    {
        let m = measure(
            idle_instrument_subject(synth_at(&triadic), 400, true),
            Some(idle_instrument_subject(synth_at(&old), 400, true)),
            false,
        );
        line("triadic_synth", "new | baseline", &m);
    }
    let live = std::env::var_os("SLIMPHONIC_LIVE_CLAP")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".clap/Actuate.clap")))
        .filter(|p| p.exists());
    let Some(live) = live else {
        println!("[bench] idle: no SLIMPHONIC_LIVE_CLAP and no ~/.clap/Actuate.clap, skipped");
        return;
    };
    let info = plugin_info(&live);
    // Created on a helper thread that stays the plugin's main thread, so
    // this one counts as the audio thread (see `OnMainThread`).
    let (sleeper, _) = OnMainThread::instantiate(&info, FRAMES);
    let (never, _) = OnMainThread::instantiate(&info, FRAMES);
    let m = measure(
        idle_live_subject(sleeper, 400, true),
        Some(idle_live_subject(never, 400, false)),
        false,
    );
    line(&info.name, "sleeps | never", &m);
}
