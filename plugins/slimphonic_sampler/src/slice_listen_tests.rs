//! A listening file for Bram (run by hand): a break sliced by Onsets through the real plugin
//! code, played slice by slice, rearranged, and at 1.3 times its tempo with and without
//! Stretch, in Mono and in Poly, and in order with two slices reversed, written to
//! `~/.cache/slimphonic/live/slicer-listen/`.
//!
//! `SLIMPHONIC_SLICER_BREAK=<a WAV of two bars at 120 BPM> cargo test --quiet slicer_listening
//! -- --ignored --nocapture`; without it a synthesised two-bar break of kick, snare and hats.

use super::*;
use crate::handoff_tests::{shaped_pcm, state_with_path};
use crate::slice_play_tests::{audio_of, render};
use crate::slices_tests::{get_settings, set_settings, slices_ext};
use clap_test_host::TestPlugin;
use clap_test_host::TimedEvent::{self, On};
use std::time::{Duration, Instant};

const RATE: f64 = 48_000.0;
const BREAK_BPM: f64 = 120.0;

/// Two bars at 120 BPM (4 s): kick, snare and closed hats on sixteenths, each with a tail.
fn synthesised_break() -> Vec<u8> {
    let sixteenth = (RATE * 60.0 / BREAK_BPM / 4.0) as u32;
    let kicks = [0u32, 6, 8, 16, 22, 26];
    let snares = [4u32, 12, 20, 28, 31];
    shaped_pcm(sixteenth * 32, |i| {
        let step = i / sixteenth;
        let t = (i % sixteenth) as f32 / RATE as f32;
        let n = i.wrapping_mul(2_654_435_761) >> 16;
        let noise = (n & 0xFFFF) as f32 / 32_768.0 - 1.0;
        let mut v = 0.0;
        // Each hit rings on into the next sixteenths: tails a cut would chop.
        for back in 0..4u32 {
            let Some(hit) = step.checked_sub(back) else {
                continue;
            };
            let t = t + (back * sixteenth) as f32 / RATE as f32;
            if kicks.contains(&hit) {
                let f = 50.0 + 90.0 * (-t * 30.0).exp();
                v += 0.8 * (std::f32::consts::TAU * f * t).sin() * (-t * 9.0).exp();
            }
            if snares.contains(&hit) {
                v += (0.4 * noise + 0.3 * (std::f32::consts::TAU * 190.0 * t).sin())
                    * (-t * 18.0).exp();
            }
            if hit % 2 == 0 && back == 0 {
                v += 0.15 * noise * (-t * 60.0).exp();
            }
        }
        v.clamp(-1.0, 1.0)
    })
}

/// A Slicer holding the break, sliced by Onsets, its slices found.
fn sliced_break(params: &[(u32, f64)]) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_MODE, 1.0), (PARAM_SAMPLE_TEMPO, BREAK_BPM)]);
    plugin.flush_values(params);
    match std::env::var("SLIMPHONIC_SLICER_BREAK") {
        Ok(path) => assert!(plugin.load(&state_with_path(&path)), "{path} loads"),
        Err(_) => assert!(plugin.load(&synthesised_break())),
    }
    plugin.flush_values(&[(PARAM_MODE, 1.0), (PARAM_SAMPLE_TEMPO, BREAK_BPM)]);
    plugin.flush_values(params);
    // The Mode a state load set back is resolved on the main thread.
    plugin.on_main_thread();
    let deadline = Instant::now() + Duration::from_secs(10);
    while slices(&plugin).1 && Instant::now() < deadline {
        plugin.on_main_thread();
        render(&plugin, 1, |_| vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!slices(&plugin).1, "the onsets were found");
    // Onsets found at the load leave the loop above unrun: a block installs the sample.
    render(&plugin, 1, |_| vec![]);
    plugin
}

/// Each slice's `(start fraction, key)`, and whether the table is still provisional.
fn slices(plugin: &TestPlugin) -> (Vec<(f32, i16)>, bool) {
    let ext = slices_ext(plugin);
    let mut info = ClapSamplerSlicesInfo::default();
    let mut out = [ClapSamplerSlice::default(); CLAP_SAMPLER_MAX_SLICES as usize];
    // SAFETY: `out` holds the capacity passed.
    assert!(unsafe {
        (ext.get_slices)(
            plugin.ptr(),
            &mut info,
            out.as_mut_ptr(),
            CLAP_SAMPLER_MAX_SLICES,
        )
    });
    let list = out[..info.count as usize]
        .iter()
        .filter(|s| s.key >= 0)
        .map(|s| (s.start, s.key as i16))
        .collect();
    (list, info.provisional)
}

/// Reverses the slices numbered `which` (from 0) through the slices extension.
fn reverse_slices(plugin: &TestPlugin, which: &[usize]) {
    let ext = slices_ext(plugin);
    let mut info = ClapSamplerSlicesInfo::default();
    let mut out = [ClapSamplerSlice::default(); CLAP_SAMPLER_MAX_SLICES as usize];
    // SAFETY: `out` holds the capacity passed.
    assert!(unsafe {
        (ext.get_slices)(
            plugin.ptr(),
            &mut info,
            out.as_mut_ptr(),
            CLAP_SAMPLER_MAX_SLICES,
        )
    });
    let mut table = sample_asset::SliceTable::from_bytes(&get_settings(plugin)).0;
    for &i in which {
        let s = out[i];
        let slice = sample_asset::Slice {
            start: s.point,
            end: s.end,
            key: u8::try_from(s.key).ok(),
            gain_db: s.gain_db,
            pitch: s.pitch,
            reverse: s.reverse,
            manual: s.manual,
            active: s.active,
        };
        assert!(table.set_slice_reverse(&slice, true), "slice {i} reversed");
    }
    assert!(set_settings(plugin, &table.to_bytes()));
}

/// Slot `j` of the break plays slice `order(j)`, at the slot's time divided by `speed`.
fn play(plugin: &TestPlugin, speed: f64, order: impl Fn(usize) -> usize) -> Vec<f32> {
    let (list, _) = slices(plugin);
    let asset = &audio_of(plugin).asset;
    let secs = asset.frame_count() as f64 / f64::from(asset.sample_rate);
    let notes: Vec<(usize, i16)> = (0..list.len())
        .map(|j| {
            let at = (f64::from(list[j].0) * secs / speed * RATE).round() as usize;
            (at, list[order(j).min(list.len() - 1)].1)
        })
        .collect();
    let blocks = ((secs / speed + 1.0) * RATE / 256.0).ceil() as usize;
    let (l, r) = render(plugin, blocks, |b| {
        let range = b * 256..(b + 1) * 256;
        notes
            .iter()
            .filter(|(at, _)| range.contains(at))
            .map(|&(at, key)| On((at - range.start) as u32, key, 0.9))
            .collect::<Vec<TimedEvent>>()
    });
    l.iter().zip(&r).flat_map(|(&l, &r)| [l, r]).collect()
}

/// A 32-bit float stereo WAV at 48 kHz.
fn write_wav(path: &std::path::Path, interleaved: &[f32]) {
    let data_len = (interleaved.len() * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&(48_000u32 * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in interleaved {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

/// 1 3 2 4 5 7 6 8 ...: the middle two of every four swapped.
fn rearranged(j: usize) -> usize {
    match j % 4 {
        1 => j + 1,
        2 => j - 1,
        _ => j,
    }
}

#[test]
#[ignore = "writes listening files: run by hand"]
fn slicer_listening_files() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = std::env::var("HOME").expect("HOME");
    let dir = std::path::Path::new(&home).join(".cache/slimphonic/live/slicer-listen");
    std::fs::create_dir_all(&dir).unwrap();
    for (voices, voices_name) in [(0.0, "poly"), (1.0, "mono")] {
        for (name, speed, stretch, order) in [
            ("in-order", 1.0, false, false),
            ("rearranged", 1.0, false, true),
            ("tempo130-plain", 1.3, false, false),
            ("tempo130-stretch", 1.3, true, false),
            ("rearranged-tempo130-stretch", 1.3, true, true),
        ] {
            let plugin = sliced_break(&[
                (PARAM_SLICE_VOICES, voices),
                (PARAM_STRETCH, if stretch { 1.0 } else { 0.0 }),
            ]);
            if stretch {
                plugin.set_transport_tempo(Some(BREAK_BPM * speed));
                let deadline = Instant::now() + Duration::from_secs(10);
                let stretched = |p: &TestPlugin| audio_of(p).current_key().2 != derive::RATIO_ONE;
                while !stretched(&plugin) && Instant::now() < deadline {
                    render(&plugin, 1, |_| vec![]);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(stretched(&plugin), "the stretched build landed");
            }
            // Stretched, the slices already sit at the song's tempo: their times map with it.
            let out = play(&plugin, speed, |j| if order { rearranged(j) } else { j });
            let path = dir.join(format!("{name}-{voices_name}.wav"));
            write_wav(&path, &out);
            println!("{} ({} slices)", path.display(), slices(&plugin).0.len());
        }
        // The second and fourth slices backwards, the rest forward, in order.
        let plugin = sliced_break(&[(PARAM_SLICE_VOICES, voices)]);
        reverse_slices(&plugin, &[1, 3]);
        let out = play(&plugin, 1.0, |j| j);
        let path = dir.join(format!("reversed-{voices_name}.wav"));
        write_wav(&path, &out);
        println!("{}", path.display());
    }
}
