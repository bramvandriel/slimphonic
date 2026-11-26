//! Test-only: the sample message a dropped file sends the committed Sampler
//! (`ClapMainThread::load_sample`), and what the Sampler refuses instead.

use super::*;

fn bundled(dir: &str, file: &str) -> ClapPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} must load (it is committed)", path.display()))
}

fn sampler() -> Box<dyn crate::instrument::Instrument> {
    instantiate_instrument(&bundled("slimphonic_sampler", "sampler.clap"), 48_000, 512)
        .expect("hosting should succeed")
        .0
}

fn main_of(instrument: &mut Box<dyn crate::instrument::Instrument>) -> &mut ClapMainThread {
    instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .expect("the Sampler hosts through ClapInstrument")
        .main_thread_mut()
        .unwrap()
}

fn render(instrument: &mut dyn crate::instrument::Instrument) -> Vec<f32> {
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    let mut buf = vec![0.0f32; 512 * 2];
    instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
    buf
}

/// The real `load_sample` against the rebuilt `sampler.clap`: accepted, and the sample plays.
/// This is also the guard that host and plugin agree on the message's magic.
#[test]
fn a_dropped_sample_reaches_the_bundled_sampler() {
    let mut instrument = sampler();
    let buffer = crate::audio::AudioBuffer {
        samples: vec![0.25f32; 48_000 * 2],
        frames: 48_000,
    };
    assert!(main_of(&mut instrument).load_sample(&buffer));
    // The load installs at the next block; the note then sounds the constant sample.
    render(instrument.as_mut());
    instrument.note_on(60, 100);
    let mut heard = false;
    for _ in 0..8 {
        heard |= render(instrument.as_mut()).iter().any(|&s| s.abs() > 1e-4);
    }
    assert!(heard, "the dropped sample plays");
}

/// The Gate's saved state fed to the Sampler: refused, no crash, and the Sampler still works.
#[test]
fn another_plugins_state_is_refused_by_the_sampler() {
    let (mut gate, _) = instantiate(&bundled("slimphonic_gate", "gate.clap"), 48_000, 512)
        .expect("hosting should succeed");
    let gate_state = gate
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .main_thread_mut()
        .expect("the main-thread half")
        .save_state()
        .expect("the Gate saves");
    let mut instrument = sampler();
    assert!(!main_of(&mut instrument).load_state(&gate_state));
    let buffer = crate::audio::AudioBuffer {
        samples: vec![0.25f32; 100 * 2],
        frames: 100,
    };
    assert!(main_of(&mut instrument).load_sample(&buffer));
}
