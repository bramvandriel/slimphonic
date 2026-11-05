//! What a transport Stop does to a hosted synth: the sequence the engine runs
//! (`TrackHandle::apply_reset` + `apply_panic`) against the real Firefly
//! Synth 2, Vital and Surge XT (each test skipping if absent from `~/.clap`), and against the
//! fake plugin for the events themselves.

use super::fake_plugin::{fake_instrument, FakeState, SeenNoteEvent};
use super::*;
use crate::instrument::{Instrument, TransportInfo};

const BLOCK: usize = 256;
const RATE: u32 = 48_000;

fn render(instrument: &mut dyn Instrument, blocks: usize) -> Vec<f32> {
    let transport = TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    let mut all = Vec::new();
    let mut out = vec![0.0f32; BLOCK * 2];
    for _ in 0..blocks {
        out.fill(0.0);
        instrument.render(&mut out, 2, RATE, 1.0, 1.0, &transport);
        all.extend_from_slice(&out);
    }
    all
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

fn fake() -> (Arc<FakeState>, Box<dyn Instrument>) {
    let state = Arc::new(FakeState::default());
    state.record_events.store(true, Ordering::Relaxed);
    let (synth, _) = fake_instrument(state.clone(), "Fake Synth", BLOCK);
    (state, synth)
}

fn note_offs(state: &FakeState) -> Vec<(i16, i16)> {
    let events: Vec<SeenNoteEvent> = state.events_seen.lock().unwrap().clone();
    events
        .iter()
        .filter(|e| e.event_type == CLAP_EVENT_NOTE_OFF)
        .map(|e| (e.channel, e.key))
        .collect()
}

#[test]
fn a_reset_releases_every_sounding_note_in_the_block_after_it() {
    let (state, mut synth) = fake();
    synth.note_on_at(60, 100, 0, 0, false);
    synth.note_on_at(64, 100, 0, 0, false);
    render(synth.as_mut(), 1);
    assert!(note_offs(&state).is_empty());
    let resets = state.resets.load(Ordering::Relaxed);
    synth.reset();
    assert_eq!(state.resets.load(Ordering::Relaxed), resets + 1);
    render(synth.as_mut(), 1);
    assert_eq!(note_offs(&state), [(0, 60), (0, 64)]);
    let events = state.events_seen.lock().unwrap().clone();
    assert!(events
        .iter()
        .filter(|e| e.event_type == CLAP_EVENT_NOTE_OFF)
        .all(|e| e.time == 0));
}

#[test]
fn a_note_held_on_another_channel_is_released_on_its_own_channel() {
    let (state, mut synth) = fake();
    synth.note_on_at(62, 90, 5, 0, true);
    synth.note_on_at(60, 90, 0, 0, false);
    render(synth.as_mut(), 1);
    synth.reset();
    render(synth.as_mut(), 1);
    assert_eq!(note_offs(&state), [(0, 60), (5, 62)]);
}

#[test]
fn a_note_that_already_ended_is_not_released_again_by_a_reset() {
    let (state, mut synth) = fake();
    synth.note_on_at(60, 100, 0, 0, false);
    synth.note_off_at(60, 64, 0, 100, false);
    render(synth.as_mut(), 1);
    synth.reset();
    render(synth.as_mut(), 1);
    assert_eq!(note_offs(&state), [(0, 60)]);
}

#[test]
fn two_resets_in_a_row_release_a_note_once() {
    let (state, mut synth) = fake();
    synth.note_on_at(60, 100, 0, 0, false);
    render(synth.as_mut(), 1);
    synth.reset();
    synth.reset();
    render(synth.as_mut(), 1);
    assert_eq!(note_offs(&state), [(0, 60)]);
}

mod live {
    use super::*;

    fn installed(file: &str) -> Option<ClapPluginInfo> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        // Firefly installs as a bundle directory; Surge XT system-wide.
        let inner = format!("{file}/Contents/x86_64-linux/{file}");
        [
            home.join(".clap").join(file),
            home.join(".clap").join(inner),
            PathBuf::from("/usr/lib/clap").join(file),
        ]
        .into_iter()
        .filter(|p| p.is_file())
        .find_map(|p| plugins_in_file(&p).ok()?.into_iter().next())
    }

    /// The engine's Stop, step by step (`apply_reset`, `apply_panic`).
    #[derive(Clone, Copy, Debug)]
    enum Variant {
        FullStop,
        NoteOffOnly,
        ResetOnly,
        CcsOnly,
        NoteOffBeforeReset,
    }

    /// Plays C4 for 0.3 s, applies `variant`, renders 2 s; the RMS of the
    /// 0.3 s note and of the last 0.5 s.
    fn run(info: &ClapPluginInfo, variant: Variant) -> (f32, f32) {
        let (mut synth, _) = instantiate_instrument(info, RATE, BLOCK).expect("loads");
        // Let the plugin settle before the note.
        render(synth.as_mut(), 8);
        synth.note_on_at(60, 100, 0, 0, false);
        let played = render(synth.as_mut(), 56);
        let during = rms(&played[played.len() / 2..]);
        let ccs = |synth: &mut dyn Instrument| {
            for channel in 0..16 {
                synth.control_change_at(120, 0, channel, 0, false);
                synth.control_change_at(123, 0, channel, 0, false);
            }
        };
        match variant {
            Variant::FullStop => {
                synth.reset();
                synth.note_off(60);
                ccs(synth.as_mut());
            }
            Variant::NoteOffOnly => synth.note_off(60),
            Variant::ResetOnly => synth.reset(),
            Variant::CcsOnly => ccs(synth.as_mut()),
            Variant::NoteOffBeforeReset => {
                synth.note_off(60);
                render(synth.as_mut(), 1);
                synth.reset();
            }
        }
        let tail = render(synth.as_mut(), 375);
        let last = rms(&tail[tail.len() - 48_000..]);
        eprintln!(
            "[stop] {} {variant:?}: note {during:.5}, last 0.5 s {last:.6}",
            info.name
        );
        (during, last)
    }

    fn stop_silences(file: &str) {
        let Some(info) = installed(file) else {
            eprintln!("skipping: {file} not installed in ~/.clap");
            return;
        };
        for variant in [
            Variant::NoteOffOnly,
            Variant::ResetOnly,
            Variant::CcsOnly,
            Variant::NoteOffBeforeReset,
            Variant::FullStop,
        ] {
            run(&info, variant);
        }
        let (during, last) = run(&info, Variant::FullStop);
        assert!(during > 1e-3, "{file} sounded");
        assert!(last < 1e-5, "{file} rings on after a Stop: {last}");
    }

    #[test]
    #[ignore = "live: needs ~/.clap/FireflySynth2.clap"]
    fn firefly_stop_silences_a_held_note() {
        stop_silences("FireflySynth2.clap");
    }

    #[test]
    #[ignore = "live: needs ~/.clap/Vital.clap"]
    fn vital_stop_silences_a_held_note() {
        stop_silences("Vital.clap");
    }

    #[test]
    #[ignore = "live: needs /usr/lib/clap/Surge XT.clap"]
    fn surge_stop_silences_a_held_note() {
        stop_silences("Surge XT.clap");
    }
}
