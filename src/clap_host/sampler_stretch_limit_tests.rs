//! Test-only: the bounds the Sampler panel's Stretch readout shows are the length factor the
//! committed `sampler.clap` really plays, so the two cannot drift apart.

use super::*;
use crate::clip_mix::STRETCH_RATIO_RANGE;
use crate::instrument::TransportInfo;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// Seconds a note on a half-second sample sounds at `sample_bpm` in a `song_bpm` song with
/// Stretch on, once the plugin's render of the stretched sample has been installed.
fn stretched_length_secs(sample_bpm: f32, song_bpm: f32) -> f64 {
    let path = crate::plugin_library::bundled_clap("slimphonic_sampler", "sampler.clap");
    let info = plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the committed sampler loads");
    let (mut sampler, controls) =
        instantiate_instrument(&info, RATE, BLOCK).expect("sampler loads");
    let set = |name: &str, value: f32| {
        controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("no control {name}"))
            .value
            .set(value);
    };
    set("Stretch", 1.0);
    set("Sample Tempo", sample_bpm);
    let root = controls
        .iter()
        .find(|c| c.has_name("Root Key"))
        .expect("a Root Key")
        .value
        .get();
    let frames = RATE as usize / 2;
    let mut seed = 7u32;
    let samples = (0..frames * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
        })
        .collect();
    let buffer = crate::audio::AudioBuffer { samples, frames };
    let main = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .expect("a main-thread half");
    assert!(main.load_sample(&buffer), "the sample loads");
    let transport = TransportInfo {
        tempo_bpm: song_bpm,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        ..Default::default()
    };
    let mut block = vec![0.0f32; BLOCK * 2];
    let mut length = 0.0;
    // The stretched render is built on a worker and plays from the next note: play again
    // until a note is no longer the sample's own length.
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        sampler.note_on_at(root as u8, 100, 0, 0, false);
        let mut last_loud = 0usize;
        for n in 0..(RATE as usize * 6 / BLOCK) {
            block.fill(0.0);
            sampler.render(&mut block, 2, RATE, 1.0, 1.0, &transport);
            if let Some(at) = block.chunks(2).rposition(|f| f[0].abs() > 1e-4) {
                last_loud = n * BLOCK + at;
            }
        }
        sampler.reset();
        length = last_loud as f64 / f64::from(RATE);
        if (length - 0.5).abs() > 0.05 {
            break;
        }
    }
    length
}

#[test]
fn the_panels_stretch_bounds_are_the_length_factors_the_sampler_plays() {
    // A 0.5 s sample: 300 in a 60 BPM song asks for 5x and the plugin plays the upper bound.
    let hi = stretched_length_secs(300.0, 60.0);
    let upper = 0.5 * STRETCH_RATIO_RANGE.end();
    assert!(
        (hi - upper).abs() < 0.15,
        "played {hi} s, bound says {upper}"
    );
    // 40 in 240 asks for 1/6 and the plugin plays the lower bound.
    let lo = stretched_length_secs(40.0, 240.0);
    let lower = 0.5 * STRETCH_RATIO_RANGE.start();
    assert!(
        (lo - lower).abs() < 0.1,
        "played {lo} s, bound says {lower}"
    );
}
