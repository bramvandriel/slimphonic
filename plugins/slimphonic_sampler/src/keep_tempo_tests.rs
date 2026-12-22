//! Tests: Keys Keep Tempo: pitch, duration, latency, restart.
//! `process`'s install rule for a finished build, without a worker.

use super::*;
use clap_test_host::TestPlugin;

const BLOCK: usize = 256;
const RATE: f32 = 48_000.0;

fn serial() -> std::sync::MutexGuard<'static, ()> {
    crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn pcm_of(frames: u32, mut value_at: impl FnMut(u32) -> f32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    for i in 0..frames {
        for _ in 0..2 {
            bytes.extend_from_slice(&value_at(i).to_le_bytes());
        }
    }
    bytes
}

fn sine_pcm(frames: u32, hz: f32) -> Vec<u8> {
    pcm_of(frames, |i| {
        0.5 * (std::f32::consts::TAU * hz * i as f32 / RATE).sin()
    })
}

/// Silence, then a 440 Hz tone from `onset` on.
fn tone_after_silence_pcm(frames: u32, onset: u32) -> Vec<u8> {
    pcm_of(frames, |i| {
        if i < onset {
            0.0
        } else {
            0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / RATE).sin()
        }
    })
}

fn noise_pcm(frames: u32) -> Vec<u8> {
    let mut seed = 0x2468_ace1u32;
    pcm_of(frames, |_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
    })
}

fn audio(plugin: &TestPlugin) -> &AudioState {
    // SAFETY: the test thread is the only one processing this instance.
    unsafe { Plugin::audio_of(plugin.ptr()) }
}

/// Stretch on at the song's own tempo (so the asset is played as is), the envelope off,
/// Keys keep tempo as given.
fn sampler(pcm: &[u8], keys_keep_tempo: bool, extra: &[(u32, f64)]) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(pcm));
    let mut params = vec![
        (PARAM_STRETCH, 1.0),
        (PARAM_SAMPLE_TEMPO, 120.0),
        (PARAM_ENVELOPE_ACTIVE, 0.0),
        (PARAM_KEYS_KEEP_TEMPO, keys_keep_tempo as u8 as f64),
    ];
    params.extend_from_slice(extra);
    plugin.flush_values(&params);
    restart(&plugin);
    plugin.set_transport_tempo(Some(120.0));
    block(&plugin, &[]);
    block(&plugin, &[]);
    plugin
}

/// What a host does on `request_restart`: stop, deactivate, activate, start.
fn restart(plugin: &TestPlugin) {
    let ptr = plugin.ptr();
    // SAFETY: the test thread owns the instance and nothing is processing.
    unsafe {
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, RATE as f64, 1, 8192));
        assert!(((*ptr).start_processing)(ptr));
    }
}

fn block(plugin: &TestPlugin, keys: &[i16]) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process(None, &mut l, &mut r, keys);
    l
}

/// The note on `key` until its voice has ended (at most `max` frames), whole blocks.
fn play_out(plugin: &TestPlugin, key: i16, max: usize) -> Vec<f32> {
    let mut out = block(plugin, &[key]);
    while audio(plugin).voice_pool.active_voice_count() > 0 && out.len() < max {
        out.extend(block(plugin, &[]));
    }
    out
}

/// One stretcher interval at 48 kHz.
const INTERVAL: usize = 512;

/// Where the signal's level (a 128-frame RMS) first rises above, and last falls below,
/// half of the steady level of the middle.
fn half_level_edges(x: &[f32]) -> (usize, usize) {
    let win = 128;
    let rms = |at: usize| (x[at..at + win].iter().map(|v| v * v).sum::<f32>() / win as f32).sqrt();
    let steady = (0..8)
        .map(|k| rms(x.len() / 2 - 4 * win + k * win))
        .fold(0.0f32, f32::max);
    let mut loud = (0..x.len() - win).filter(|&i| rms(i) > 0.5 * steady);
    let first = loud.next().expect("sound");
    (first, loud.next_back().unwrap_or(first))
}

/// The frequency of a tone in `x[from..to]`, from its rising zero crossings.
fn frequency(x: &[f32], from: usize, to: usize) -> f32 {
    let rising: Vec<usize> = (from + 1..to)
        .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .collect();
    let (first, last) = (rising[0], *rising.last().unwrap());
    (rising.len() - 1) as f32 * RATE / (last - first) as f32
}

#[test]
fn with_keys_keep_tempo_a_fifth_up_lasts_as_long_as_the_root() {
    let _s = serial();
    let pcm = tone_after_silence_pcm(48_000, 12_000);
    let on = sampler(&pcm, true, &[]);
    let root = half_level_edges(&play_out(&on, 60, 200_000));
    let fifth = half_level_edges(&play_out(&sampler(&pcm, true, &[]), 67, 200_000));
    assert!(
        root.1.abs_diff(fifth.1) <= INTERVAL && root.0.abs_diff(fifth.0) <= INTERVAL,
        "root {root:?}, fifth {fifth:?}"
    );
    // Without it the fifth is tape-style: a third shorter.
    let off = sampler(&pcm, false, &[]);
    let tape = play_out(&off, 67, 200_000).len();
    assert!(tape + 10_000 < root.1, "{tape} frames against {}", root.1);
}

#[test]
fn keys_keep_tempo_without_stretch_holds_the_samples_own_length_and_reports_the_latency() {
    let _s = serial();
    let pcm = tone_after_silence_pcm(48_000, 12_000);
    let off = &[(PARAM_STRETCH, 0.0)];
    let root = half_level_edges(&play_out(&sampler(&pcm, true, off), 60, 200_000));
    let octave_plugin = sampler(&pcm, true, off);
    let octave = half_level_edges(&play_out(&octave_plugin, 72, 200_000));
    assert!(
        root.1.abs_diff(octave.1) <= INTERVAL && root.0.abs_diff(octave.0) <= INTERVAL,
        "root {root:?}, octave {octave:?}"
    );
    assert_eq!(
        octave_plugin.latency(),
        Some(resampling::keep_tempo_latency(48_000) as u32)
    );
    assert_eq!(sampler(&pcm, false, off).latency(), Some(0));
}

#[test]
fn with_keys_keep_tempo_a_step_up_lasts_as_long_as_the_root_and_is_tuned_once() {
    let _s = serial();
    let pcm = tone_after_silence_pcm(48_000, 12_000);
    let played = |extra: &[(u32, f64)]| {
        let plugin = sampler(&pcm, true, extra);
        // The tune is baked into the build; wait for it before the note.
        for _ in 0..5_000 {
            if extra.is_empty() || audio(&plugin).current_key().5.is_some() {
                break;
            }
            block(&plugin, &[]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        play_out(&plugin, 60, 200_000)
    };
    let (root, up) = (played(&[]), played(&[(PARAM_COARSE_TUNE, 7.0)]));
    let (root_edges, up_edges) = (half_level_edges(&root), half_level_edges(&up));
    assert!(
        root_edges.1.abs_diff(up_edges.1) <= INTERVAL
            && root_edges.0.abs_diff(up_edges.0) <= INTERVAL,
        "root {root_edges:?}, up {up_edges:?}"
    );
    let hz = frequency(&up, up_edges.0 + 4_000, up_edges.0 + 14_000);
    assert!(
        (hz - 440.0 * 2f32.powf(7.0 / 12.0)).abs() < 4.0,
        "{hz} Hz, once not twice"
    );
}

#[test]
fn the_pitch_of_a_shifted_key_is_its_key() {
    let _s = serial();
    let plugin = sampler(&sine_pcm(48_000, 440.0), true, &[(PARAM_ROOT_KEY, 69.0)]);
    let out = play_out(&plugin, 81, 200_000);
    let hz = frequency(&out, 12_000, 36_000);
    assert!((hz - 880.0).abs() < 3.0, "{hz} Hz");
    let down = play_out(
        &sampler(&sine_pcm(48_000, 440.0), true, &[(PARAM_ROOT_KEY, 69.0)]),
        57,
        200_000,
    );
    let hz = frequency(&down, 12_000, 36_000);
    assert!((hz - 220.0).abs() < 3.0, "{hz} Hz an octave down");
}

#[test]
fn all_keys_line_up_after_the_reported_latency() {
    let _s = serial();
    let pcm = tone_after_silence_pcm(48_000, 12_000);
    let mut onsets = Vec::new();
    for key in [60, 65, 55] {
        let plugin = sampler(&pcm, true, &[]);
        let latency = plugin.latency().expect("latency") as usize;
        let (onset, _) = half_level_edges(&play_out(&plugin, key, 200_000));
        assert!(
            onset.abs_diff(12_000 + latency) <= INTERVAL,
            "key {key}: onset {onset}, expected {}",
            12_000 + latency
        );
        onsets.push(onset);
    }
    assert!(onsets[0].abs_diff(onsets[1]) <= INTERVAL, "{onsets:?}");
}

#[test]
fn switching_it_requests_a_restart_and_reports_the_latency() {
    let _s = serial();
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert_eq!(plugin.latency(), Some(0));
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut set = |values: &[(u32, f64)]| {
        let events: Vec<_> = values
            .iter()
            .map(|&(id, v)| clap_test_host::param_event(0, id, v))
            .collect();
        plugin.process_params(None, &mut l, &mut r, &events);
    };
    set(&[(PARAM_KEYS_KEEP_TEMPO, 1.0)]);
    let wanted = resampling::keep_tempo_latency(48_000) as u32;
    assert!(wanted > 0);
    assert_eq!(plugin.latency(), Some(wanted));
    assert_eq!(plugin.restart_requests(), 1);
    set(&[(PARAM_STRETCH, 1.0)]);
    assert_eq!(plugin.restart_requests(), 1, "Stretch moves no latency");
    set(&[]);
    assert_eq!(plugin.restart_requests(), 1, "asked once");
    set(&[(PARAM_KEYS_KEEP_TEMPO, 0.0)]);
    assert_eq!(plugin.latency(), Some(0));
    assert_eq!(plugin.restart_requests(), 2);
    // Through a flush too (the host's parameter write while idle).
    plugin.flush_values(&[(PARAM_KEYS_KEEP_TEMPO, 1.0)]);
    assert_eq!(plugin.latency(), Some(wanted));
    assert_eq!(plugin.restart_requests(), 3);
}

#[test]
fn off_by_default_and_bit_for_bit_as_before() {
    let _s = serial();
    assert_eq!(PARAM_SPECS[PARAM_KEYS_KEEP_TEMPO as usize].default, 0.0);
    let pcm = noise_pcm(20_000);
    let untouched = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(untouched.load(&pcm));
    untouched.set_transport_tempo(Some(120.0));
    block(&untouched, &[]);
    let stretch_on = sampler(&pcm, false, &[(PARAM_ENVELOPE_ACTIVE, 1.0)]);
    let reference = play_out(&untouched, 67, 100_000);
    assert_eq!(reference, play_out(&stretch_on, 67, 100_000));
}

#[test]
fn a_crossfaded_loop_stays_finite_and_bounded_with_keys_keep_tempo_on() {
    let _s = serial();
    let plugin = sampler(
        &sine_pcm(24_000, 440.0),
        true,
        &[(PARAM_LOOP_MODE, 1.0), (PARAM_LOOP_CROSSFADE, 0.3)],
    );
    let mut out = block(&plugin, &[67]);
    for _ in 0..600 {
        out.extend(block(&plugin, &[]));
    }
    assert!(out.iter().all(|v| v.is_finite() && v.abs() < 1.0));
    let tail = &out[out.len() - 48_000..];
    let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
    assert!(rms > 0.15, "still sounding after three loops: rms {rms}");
}

#[test]
fn process_allocates_nothing_with_keys_keep_tempo_on() {
    let _s = serial();
    // Four voices of four keys at different pitches, retriggered so the oldest is stolen
    // and a stretcher goes back and forth between voices.
    let plugin = sampler(
        &noise_pcm(480_000),
        true,
        &[(PARAM_POLYPHONY, 4.0), (PARAM_LOOP_MODE, 1.0)],
    );
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut run = |n: usize| {
        let keys: &[i16] = match n % 8 {
            0 => &[48, 55, 60, 64],
            4 => &[67, 72],
            _ => &[],
        };
        plugin.process(None, &mut l, &mut r, keys);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    };
    for n in 0..40 {
        run(n);
    }
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in 40..200 {
        run(n);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    assert!(audio(&plugin).voice_pool.active_voice_count() > 0);
}

/// A fifth-up key on noise, rendered in blocks of `len` frames: `frames` in all.
fn stretched_key_in_blocks(len: usize, frames: usize, keep_tempo: bool) -> Vec<f32> {
    let plugin = sampler(&noise_pcm(48_000), keep_tempo, &[]);
    let mut out = Vec::new();
    for (i, _) in (0..frames).step_by(len).enumerate() {
        let (mut l, mut r) = (vec![0.0f32; len], vec![0.0f32; len]);
        plugin.process(None, &mut l, &mut r, if i == 0 { &[67] } else { &[] });
        out.extend(l);
    }
    out
}

#[test]
fn a_stretched_key_renders_the_same_bits_whatever_the_host_block_size() {
    let _s = serial();
    let frames = 53 * 100;
    let whole = stretched_key_in_blocks(frames, frames, true);
    assert!(whole.iter().any(|v| v.abs() > 0.01), "the key sounds");
    // The key really goes through a stretcher: a tape-style key (Keep Tempo off) differs.
    assert!(whole != stretched_key_in_blocks(frames, frames, false));
    let cut = stretched_key_in_blocks(53, frames, true);
    let bits = |x: &[f32]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert!(bits(&cut) == bits(&whole), "53-frame blocks");
}
