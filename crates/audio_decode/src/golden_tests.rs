//! The decoded PCM of every fixture, pinned in `testdata/decode_golden/<fixture>.txt`, and the
//! decode benchmark. A symphonia upgrade must keep the goldens (lossy formats: a stated, reported
//! peak difference). Regenerate deliberately: `SLIMPHONIC_UPDATE_GOLDEN=1 cargo test golden`.
//! The platform's C maths library rounds the last bit differently: a fixture that decodes to
//! other bits on Windows has `<fixture>.windows.txt` too. Each system regenerates its own file.

use super::*;
use std::path::PathBuf;
use std::time::Instant;

const FIXTURES: [&str; 6] = [
    "tone.wav",
    "tone.aiff",
    "tone.flac",
    "tone.mp3",
    "tone.ogg",
    "tone.m4a",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> PathBuf {
    root().join("test_fixtures").join(name)
}

/// FNV-1a over the sample bit patterns: exact, and no dependency.
fn pcm_hash(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325, |hash, s| {
        s.to_bits().to_le_bytes().iter().fold(hash, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        })
    })
}

fn summary(decoded: &DecodedAudio) -> String {
    let samples = &decoded.samples;
    let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    let rms = (samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>()
        / samples.len().max(1) as f64)
        .sqrt();
    format!(
        "rate {}\nchannels {}\nsamples {}\nhash {:016x}\npeak {peak:.6}\nrms {rms:.6}\n",
        decoded.sample_rate,
        decoded.channels,
        samples.len(),
        pcm_hash(samples),
    )
}

#[test]
fn every_fixture_decodes_to_its_golden() {
    let update = std::env::var_os("SLIMPHONIC_UPDATE_GOLDEN").is_some();
    for name in FIXTURES {
        let folder = root().join("testdata/decode_golden");
        let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
        let shared = folder.join(format!("{name}.txt"));
        let own = if cfg!(windows) {
            folder.join(format!("{name}.windows.txt"))
        } else {
            shared.clone()
        };
        let now = summary(&decode_audio_file(&fixture(name)).unwrap());
        if update && now != read(&shared) {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(&own, &now).unwrap();
        }
        let golden = if own.exists() { own } else { shared };
        assert_eq!(now, read(&golden), "{name}: {}", golden.display());
    }
}

#[test]
#[ignore = "benchmark: run by hand in release"]
fn bench_decode_fixtures() {
    const ROUNDS: usize = 50;
    let profile = std::env::var("SLIMPHONIC_BENCH_PROFILE").unwrap_or_default();
    for name in FIXTURES {
        let path = fixture(name);
        let mut times: Vec<f64> = (0..ROUNDS)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(decode_audio_file(&path).unwrap());
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / ROUNDS as f64;
        println!(
            "bench_decode_fixtures: {name}: min {:.1} us, mean {mean:.1} us ({ROUNDS} decodes, profile {profile})",
            times[0]
        );
    }
}
