//! Renders every factory preset's opening (three notes over two bars) to
//! `target/live/presets_<tag>/<name>.f32`, then compares two such sets:
//! the proof that a change to how presets are stored (or to the voicing
//! rows) leaves every preset sounding as it did.
//!
//! ```text
//! SLIMPHONIC_PRESET_TAG=before cargo test --release --test preset_compare \
//!     diag_render_presets -- --ignored --nocapture
//! (change something)
//! SLIMPHONIC_PRESET_TAG=after cargo test --release --test preset_compare \
//!     diag_render_presets -- --ignored --nocapture
//! cargo test --release --test preset_compare diag_compare_presets -- --ignored --nocapture
//! ```

mod common;
#[path = "common/preset.rs"]
mod preset;

use preset::Ev;

const NAMES: [&str; 6] = [
    "Concert Grand",
    "Concert Harp",
    "Old Upright",
    "Resonant Cello",
    "Tango 12-string",
    "Three-String Violin",
];

fn dir(tag: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "{}/target/live/presets_{tag}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

fn render(name: &str) -> Vec<f32> {
    let mut inst = preset::preset_instrument(name, &[], 256);
    inst.set_budget_ns_at_48k(1e9);
    let events = [
        (0.0, Ev::On(48, 100)),
        (0.5, Ev::On(60, 100)),
        (1.0, Ev::On(72, 90)),
        (2.0, Ev::Off(48)),
        (2.0, Ev::Off(60)),
        (2.0, Ev::Off(72)),
    ];
    let (l, r) = preset::render_events(&mut inst, &events, 4.0, 256);
    l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect()
}

#[test]
#[ignore]
fn diag_render_presets() {
    let tag = std::env::var("SLIMPHONIC_PRESET_TAG").expect("SLIMPHONIC_PRESET_TAG");
    let dir = dir(&tag);
    std::fs::create_dir_all(&dir).unwrap();
    for name in NAMES {
        let x = render(name);
        let bytes: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(dir.join(format!("{name}.f32")), bytes).unwrap();
        println!("{name}: {} samples", x.len());
    }
}

#[test]
#[ignore]
fn diag_compare_presets() {
    let read = |tag: &str, name: &str| -> Vec<f32> {
        std::fs::read(dir(tag).join(format!("{name}.f32")))
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    };
    let (from, to) = (
        std::env::var("SLIMPHONIC_PRESET_FROM").unwrap_or("before".into()),
        std::env::var("SLIMPHONIC_PRESET_TO").unwrap_or("after".into()),
    );
    for name in NAMES {
        let (a, b) = (read(&from, name), read(&to, name));
        let mono = |x: &[f32]| -> Vec<f32> { x.chunks(2).map(|c| 0.5 * (c[0] + c[1])).collect() };
        let lu = common::loudness(&mono(&b)) - common::loudness(&mono(&a));
        assert_eq!(a.len(), b.len());
        let energy = |x: &mut dyn Iterator<Item = f64>| x.map(|v| v * v).sum::<f64>();
        let reference = energy(&mut a.iter().map(|v| *v as f64));
        let diff = energy(&mut a.iter().zip(&b).map(|(x, y)| (*x - *y) as f64));
        let identical = a == b;
        println!(
            "{name}: {} (difference {:.1} dB re the preset, loudness {lu:+.2} LU)",
            if identical {
                "bit-identical".to_string()
            } else {
                "differs".to_string()
            },
            10.0 * (diff.max(1e-300) / reference.max(1e-300)).log10()
        );
    }
}
