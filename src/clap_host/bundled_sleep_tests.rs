//! The bundled plugins' process statuses (`CLAP_PROCESS_SLEEP`, `TAIL`,
//! `CONTINUE_IF_NOT_QUIET`) through the real host: which ones sleep once
//! idle, which never do, and that a sleeping Reverb loses nothing a
//! never-sleeping one would have played (`sleep.rs`, `plugin_sleep.rs`).

use super::*;
use crate::instrument::{Instrument, TransportInfo};

const BLOCK: usize = 256;
const RATE: u32 = 48_000;

fn bundled(dir: &str, file: &str) -> ClapPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} must load (it is committed)", path.display()))
}

fn transport() -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    }
}

/// Block `block`'s full-scale noise, interleaved stereo.
fn noise(block: usize) -> Vec<f32> {
    let mut seed = (block as u32).wrapping_mul(2_654_435_761) | 1;
    (0..BLOCK * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        })
        .collect()
}

fn clap_effect(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
    effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap()
}

/// One block of `effect` on `input`, as the audio thread runs it.
fn process(effect: &mut Box<dyn Effect>, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    effect.set_transport(&transport(), 0);
    effect.process(&mut buffer, 2, RATE);
    buffer
}

/// Seconds of silence after a noise burst until `effect` sleeps, or
/// `None` within `limit_s`.
fn effect_sleeps_within(effect: &mut Box<dyn Effect>, limit_s: f64) -> Option<f64> {
    crate::audio_role::run_as_audio_role(|| {
        for block in 0..40 {
            process(effect, &noise(block));
        }
        let silence = vec![0.0f32; BLOCK * 2];
        let blocks = (limit_s * RATE as f64 / BLOCK as f64) as usize;
        (0..blocks).find_map(|block| {
            process(effect, &silence);
            clap_effect(effect)
                .is_asleep_for_test()
                .then(|| (block + 1) as f64 * BLOCK as f64 / RATE as f64)
        })
    })
}

/// Every bundled effect sleeps once its input stopped and whatever it
/// was still playing has died away, but those with a state that must keep
/// running (the Wummsgeber's cycle, the Transient Shaper's level follow)
/// never; each sleeper wakes on input again.
#[test]
fn bundled_effects_sleep_when_idle_unless_they_must_run() {
    // (dir, file, sleeps within this many seconds of silence)
    let cases = [
        ("slimphonic_compressor", "compressor.clap", Some(6.0)),
        ("slimphonic_gate", "gate.clap", Some(6.0)),
        ("slimphonic_limiter", "limiter.clap", Some(6.0)),
        ("slimphonic_parametric_eq", "parametric_eq.clap", Some(2.0)),
        ("slimphonic_saturation", "saturation.clap", Some(2.0)),
        // The default 2.5 s Decay: a 6.7 s tail.
        ("slimphonic_reverb", "reverb.clap", Some(8.0)),
        // 35 % feedback over 350 ms.
        ("slimphonic_delay", "delay.clap", Some(8.0)),
        ("slimphonic_wummsgeber", "wummsgeber.clap", None),
        ("slimphonic_transient_shaper", "transient_shaper.clap", None),
        ("slimphonic_stereo_imager", "stereo_imager.clap", None),
        ("slimphonic_meter_bridge", "meter_bridge.clap", None),
        ("slimphonic_chorus", "chorus.clap", Some(6.0)),
        ("slimphonic_flanger", "flanger.clap", Some(6.0)),
        // The default's tail is 0.15 s.
        ("slimphonic_phaser", "phaser.clap", Some(2.0)),
        // CONTINUE_IF_NOT_QUIET once the gain is at rest (the 15 ms release).
        ("slimphonic_deesser", "deesser.clap", Some(2.0)),
        // Idle (no key held, no linger counting) it answers CONTINUE_IF_NOT_QUIET: a second of
        // quiet input and output, the shifter's delay included.
        ("slimphonic_zuiver", "zuiver.clap", Some(3.0)),
    ];
    for (dir, file, sleeps_within) in cases {
        let (mut effect, _) =
            instantiate(&bundled(dir, file), RATE, BLOCK).expect("the bundled effect loads");
        let slept = effect_sleeps_within(&mut effect, sleeps_within.unwrap_or(3.0));
        match sleeps_within {
            Some(_) => {
                assert!(slept.is_some(), "{file} sleeps once idle");
                // A few blocks: the Compressor's lookahead delays it 10 ms,
                // and the Gate opens from its Range over about 100 ms.
                let out = crate::audio_role::run_as_audio_role(|| {
                    (0..30)
                        .map(|b| process(&mut effect, &noise(b)))
                        .last()
                        .unwrap()
                });
                assert!(
                    !clap_effect(&mut effect).is_asleep_for_test(),
                    "{file} wakes"
                );
                assert!(out.iter().any(|s| s.abs() > 1e-3), "{file} plays its input");
            }
            None => assert_eq!(slept, None, "{file} never sleeps"),
        }
    }
}

/// Half a second of a decaying 220 Hz tone, stereo.
fn tone() -> Vec<f32> {
    (0..RATE as usize / 2)
        .flat_map(|i| {
            let t = i as f32 / RATE as f32;
            let s = (std::f32::consts::TAU * 220.0 * t).sin() * (-t / 0.1).exp() * 0.5;
            [s, s]
        })
        .collect()
}

/// Gives the Sampler a sample and the Drum Kit its first pad (key 36), so
/// a note plays.
fn give_something_to_play(instrument: &mut Box<dyn Instrument>, file: &str) {
    let main = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("the main-thread half");
    match file {
        "sampler.clap" => {
            let samples = tone();
            let frames = samples.len() / 2;
            let buffer = crate::audio::AudioBuffer { samples, frames };
            assert!(main.load_sample(&buffer), "the sample loads");
        }
        "drumkit.clap" => {
            let dir = std::env::temp_dir().join(format!("slim_sleep_kit_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let wav = dir.join("pad0.wav");
            wav_writer::write_wav_f32(&wav, 2, RATE, &tone()).unwrap();
            assert!(
                main.load_drum_pad(0, &wav.to_string_lossy()),
                "the pad loads"
            );
            main.wait_for_sounds();
            let _ = std::fs::remove_dir_all(&dir);
        }
        _ => {}
    }
}

/// Every bundled instrument sleeps once its last note has rung out and
/// wakes for the next one.
#[test]
fn bundled_instruments_sleep_once_their_notes_ring_out() {
    let cases = [
        ("slimphonic_triadic_synth", "triadic_synth.clap"),
        ("slimphonic_luthier", "luthier.clap"),
        ("slimphonic_sampler", "sampler.clap"),
        ("slimphonic_drumkit", "drumkit.clap"),
        ("slimphonic_piano", "piano.clap"),
        ("slimphonic_winds", "winds.clap"),
    ];
    for (dir, file) in cases {
        let (mut instrument, _) = instantiate_instrument(&bundled(dir, file), RATE, BLOCK)
            .expect("the bundled instrument loads");
        give_something_to_play(&mut instrument, file);
        let key = if file == "drumkit.clap" { 36 } else { 60 };
        let t = transport();
        let mut out = vec![0.0f32; BLOCK * 2];
        let asleep = |i: &mut Box<dyn Instrument>| {
            i.as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .unwrap()
                .is_asleep_for_test()
        };
        let (heard, slept) = crate::audio_role::run_as_audio_role(|| {
            instrument.note_on_at(key, 100, 0, 0, false);
            let mut heard = false;
            for block in 0..20 {
                out.fill(0.0);
                instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
                heard |= out.iter().any(|s| s.abs() > 1e-3);
                assert!(!asleep(&mut instrument), "{file} awake while sounding");
                if block == 10 {
                    instrument.note_off_at(key, 0, 0, 0, false);
                }
            }
            // Within 20 s: the Luthier's strings ring a while.
            let slept = (0..20 * RATE as usize / BLOCK).find(|_| {
                out.fill(0.0);
                instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
                asleep(&mut instrument)
            });
            (heard, slept)
        });
        assert!(heard, "{file} plays the note");
        assert!(slept.is_some(), "{file} sleeps once its note rang out");
        let heard = crate::audio_role::run_as_audio_role(|| {
            instrument.note_on_at(key, 100, 0, 0, false);
            out.fill(0.0);
            instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
            out.iter().any(|s| s.abs() > 1e-4)
        });
        assert!(!asleep(&mut instrument), "{file} wakes for a note");
        assert!(heard, "{file} plays it at once");
    }
}

/// A Reverb that sleeps plays exactly what one that never sleeps plays
/// until its tail has rung out under -120 dBFS; it then sleeps (the other
/// goes on, quiet), and input wakes it to play on as the other does. Not
/// bit for bit after the wake: its modulation catches up on the time it
/// slept exactly (`SleepGap`), while the other's `f32` LFO phase drifts
/// about 0.01 rad a second, which moves its modulated reads; the level
/// stays the same.
#[test]
fn a_sleeping_reverb_rings_out_like_one_that_never_sleeps() {
    let info = bundled("slimphonic_reverb", "reverb.clap");
    let (mut sleeper, _) = instantiate(&info, RATE, BLOCK).unwrap();
    let (mut reference, _) = instantiate(&info, RATE, BLOCK).unwrap();
    clap_effect(&mut reference).forbid_sleep_for_test();
    let silence = vec![0.0f32; BLOCK * 2];
    crate::audio_role::run_as_audio_role(|| {
        for block in 0..20 {
            assert_eq!(
                process(&mut sleeper, &noise(block)),
                process(&mut reference, &noise(block))
            );
        }
        let mut slept_at = None;
        for block in 0..(15 * RATE as usize / BLOCK) {
            let a = process(&mut sleeper, &silence);
            let b = process(&mut reference, &silence);
            match slept_at {
                None => {
                    assert_eq!(a, b, "identical while awake, block {block}");
                    if clap_effect(&mut sleeper).is_asleep_for_test() {
                        slept_at = Some(block);
                    }
                }
                Some(_) => {
                    assert!(a.iter().all(|&s| s == 0.0), "asleep: silent");
                    let peak = b.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    assert!(peak <= 1.0e-6, "what it skips is quiet: {peak}");
                }
            }
        }
        let slept_at = slept_at.expect("the reverb sleeps once its tail rang out");
        // The default 2.5 s Decay rings about 5 s; its reported tail is 6.7.
        let seconds = slept_at as f64 * BLOCK as f64 / RATE as f64;
        assert!((4.0..8.0).contains(&seconds), "slept after {seconds} s");
        let (mut energy_a, mut energy_b) = (0.0f64, 0.0f64);
        for block in 0..200 {
            let a = process(&mut sleeper, &noise(100 + block));
            let b = process(&mut reference, &noise(100 + block));
            energy_a += a.iter().map(|&s| s as f64 * s as f64).sum::<f64>();
            energy_b += b.iter().map(|&s| s as f64 * s as f64).sum::<f64>();
        }
        let db = 10.0 * (energy_a / energy_b).log10();
        assert!(db.abs() < 0.1, "woken, the level is off by {db} dB");
    });
    assert!(!clap_effect(&mut sleeper).is_asleep_for_test());
}

/// Block `block` of a steady sung tone (220 Hz and seven harmonics), interleaved stereo; the
/// phase follows the absolute block so a gap of silence leaves the tone where it would be.
fn voice(block: usize) -> Vec<f32> {
    (0..BLOCK)
        .flat_map(|i| {
            let t = (block * BLOCK + i) as f32 / RATE as f32;
            let s: f32 = (1..=8)
                .map(|h| (std::f32::consts::TAU * 220.0 * h as f32 * t).sin() / h as f32)
                .sum::<f32>()
                * 0.25;
            [s, s]
        })
        .collect()
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&s| s as f64 * s as f64).sum()
}

fn largest_step(x: &[f32]) -> f32 {
    x.chunks(2)
        .map(|f| f[0])
        .collect::<Vec<_>>()
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// What differs between the runs of the Zuiver wake test.
#[derive(Clone, Copy)]
struct WakeCase {
    /// Mode Precise (its own engine and 107 ms latency) instead of Fast.
    precise: bool,
    /// The transport plays through the whole run, the song position advancing.
    playing: bool,
    /// MIDI on with Linger at Latch: an E4 held early in the voice, then released, stays the
    /// target (a latched chord sleeps only while stopped).
    latched: bool,
}

/// One block of `effect` as the audio thread runs it, in a transport that plays (the song
/// position following block `block`) or stands still, with `notes` falling due in it.
fn process_zuiver(
    effect: &mut Box<dyn Effect>,
    input: &[f32],
    block: usize,
    playing: bool,
    notes: &[crate::note_log::TapEvent],
) -> Vec<f32> {
    let mut buffer = input.to_vec();
    let transport = TransportInfo {
        playing,
        song_pos_beats: if playing {
            // 120 BPM: two beats a second.
            (block * BLOCK) as f64 / RATE as f64 * 2.0
        } else {
            0.0
        },
        ..transport()
    };
    effect.set_notes(notes);
    effect.set_transport(&transport, 0);
    effect.process(&mut buffer, 2, RATE);
    buffer
}

/// Zuiver asleep through a silence (nothing held) and woken by the voice again plays what a
/// never-sleeping one plays: the same level, delayed by its latency as ever, no click from
/// stale shifter state. It does not reset on the wake: it was quiet for a second, so its
/// history holds nothing of the earlier voice.
fn zuiver_wakes_like_it_never_slept(case: WakeCase) {
    use crate::note_log::{TapEvent, TapKind};
    let info = bundled("slimphonic_zuiver", "zuiver.clap");
    let (mut sleeper, sleeper_controls) = instantiate(&info, RATE, BLOCK).unwrap();
    let (mut reference, reference_controls) = instantiate(&info, RATE, BLOCK).unwrap();
    clap_effect(&mut reference).forbid_sleep_for_test();
    let silence = vec![0.0f32; BLOCK * 2];
    let set = |controls: &[crate::effects::EffectControl], name: &str, value: f32| {
        crate::effects::find_control(controls, name)
            .unwrap()
            .value
            .set(value);
    };
    for controls in [&sleeper_controls, &reference_controls] {
        set(controls, "Mode", f32::from(case.precise));
        if case.latched {
            set(controls, "MIDI", 1.0);
            set(controls, "Linger", 2000.0);
        }
    }
    let key = 64;
    let on = [TapEvent::new(TapKind::NoteOn, key, 0, 100.0, 0)];
    let off = [TapEvent::release(0, key)];
    crate::audio_role::run_as_audio_role(|| {
        let mut block = 0;
        let both = |sleeper: &mut Box<dyn Effect>,
                    reference: &mut Box<dyn Effect>,
                    x: &[f32],
                    block: usize| {
            let notes: &[TapEvent] = match block {
                _ if !case.latched => &[],
                0 => &on,
                100 => &off,
                _ => &[],
            };
            (
                process_zuiver(sleeper, x, block, case.playing, notes),
                process_zuiver(reference, x, block, case.playing, notes),
            )
        };
        // The Mode change reaches the plugin in a block, then the host restarts it.
        if case.precise {
            both(&mut sleeper, &mut reference, &silence, block);
            clap_effect(&mut sleeper).run_restart_for_test();
            clap_effect(&mut reference).run_restart_for_test();
            clap_effect(&mut reference).forbid_sleep_for_test();
        }
        for _ in 0..200 {
            let x = voice(block);
            let (a, b) = both(&mut sleeper, &mut reference, &x, block);
            assert_eq!(a, b);
            block += 1;
        }
        let mut slept = false;
        for _ in 0..(4 * RATE as usize / BLOCK) {
            let (a, b) = both(&mut sleeper, &mut reference, &silence, block);
            if slept {
                assert!(a.iter().all(|&s| s == 0.0), "asleep: silent");
                assert!(
                    b.iter().all(|&s| s.abs() <= 1.0e-6),
                    "what it skips is quiet"
                );
            } else {
                assert_eq!(a, b, "identical while awake");
            }
            slept |= clap_effect(&mut sleeper).is_asleep_for_test();
            block += 1;
        }
        assert!(slept, "the idle plugin sleeps");
        let (mut a_all, mut b_all) = (Vec::new(), Vec::new());
        for _ in 0..300 {
            let x = voice(block);
            let (a, b) = both(&mut sleeper, &mut reference, &x, block);
            a_all.extend(a);
            b_all.extend(b);
            block += 1;
        }
        assert!(!clap_effect(&mut sleeper).is_asleep_for_test());
        let db = 10.0 * (energy(&a_all) / energy(&b_all)).log10();
        let (step_a, step_b) = (largest_step(&a_all), largest_step(&b_all));
        println!("woken: level {db:+.3} dB, largest step {step_a:.4} against {step_b:.4}");
        assert!(db.abs() < 0.2, "level off by {db} dB");
        assert!(
            step_a <= 1.2 * step_b + 0.01,
            "a click: {step_a} against {step_b}"
        );
    });
}

#[test]
fn waking_after_sleep_gives_the_same_output_as_never_sleeping() {
    zuiver_wakes_like_it_never_slept(WakeCase {
        precise: false,
        playing: false,
        latched: false,
    });
}

#[test]
fn waking_after_sleep_gives_the_same_output_as_never_sleeping_in_precise() {
    zuiver_wakes_like_it_never_slept(WakeCase {
        precise: true,
        playing: false,
        latched: false,
    });
}

#[test]
fn waking_mid_song_gives_the_same_output_as_never_sleeping() {
    for precise in [false, true] {
        zuiver_wakes_like_it_never_slept(WakeCase {
            precise,
            playing: true,
            latched: false,
        });
    }
}

#[test]
fn waking_with_a_latched_chord_while_stopped_gives_the_same_output_as_never_sleeping() {
    zuiver_wakes_like_it_never_slept(WakeCase {
        precise: false,
        playing: false,
        latched: true,
    });
}

/// A shifted Precise voice woken from a sleep differs from a never-sleeping one in phase (its
/// overlapping blocks are cut from the voice at another offset when the sleep was not a whole
/// number of 1024-frame intervals long), never in level or by a click: the largest step is the
/// voice's own onset, after the latency, in both. `plugins/slimphonic_zuiver/src/pause_tests.rs`
/// shows the whole-interval sleeps bit-identical.
#[test]
fn waking_with_a_latched_chord_in_precise_gives_the_same_output_as_never_sleeping() {
    zuiver_wakes_like_it_never_slept(WakeCase {
        precise: true,
        playing: false,
        latched: true,
    });
}
