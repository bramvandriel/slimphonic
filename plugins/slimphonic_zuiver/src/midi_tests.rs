//! The MIDI targets through `plugin_process`: notes at their frame, the readout, the voice
//! pulled to a played note, hostile input.

use super::tests::{cents, median_cents_from, set, vowel, A3, ONLY_A, SR, SRF};
use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// These tests are about From midi, which is not the default.
fn plugin() -> TestPlugin {
    let p = super::tests::plugin();
    set(&p, &[(PARAM_MIDI, 1.0)]);
    p
}

const B3: f64 = 246.9417;
/// B3 and B4 as keys.
const KEY_B3: i16 = 59;

fn readout(p: &TestPlugin) -> ClapZuiverReadouts {
    let ext = unsafe { p.extension::<ClapPluginZuiverReadouts>(CLAP_EXT_ZUIVER_READOUTS) }
        .expect("the readouts extension");
    let mut out = ClapZuiverReadouts::for_get();
    assert!(unsafe { (ext.get)(p.ptr(), &mut out) });
    out
}

/// `x` through `p` in blocks of `block`, with `events(block_start)` for each block.
fn run(
    p: &TestPlugin,
    x: &[f32],
    block: usize,
    events: impl Fn(usize) -> Vec<TimedEvent>,
) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for from in (0..x.len()).step_by(block) {
        let to = (from + block).min(x.len());
        p.process_timed(
            Some((&x[from..to], &x[from..to])),
            &mut l[from..to],
            &mut r[from..to],
            &events(from),
        );
    }
    l
}

fn window(x: &[f32], from_s: f64, to_s: f64, reference: f64) -> f64 {
    let (a, b) = ((from_s * SRF) as usize, (to_s * SRF) as usize);
    median_cents_from(&x[a..b], 0, reference)
}

#[test]
fn a_played_note_pulls_the_voice_to_it() {
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A)]);
    let x = vowel(A3, 4.0);
    let (on, off) = (SR as usize, 2 * SR as usize);
    let out = run(&p, &x, 512, |from| {
        let mut events = Vec::new();
        if from == on - on % 512 {
            events.push(TimedEvent::On((on % 512) as u32, KEY_B3, 1.0));
        }
        if from == off - off % 512 {
            events.push(TimedEvent::Off((off % 512) as u32, KEY_B3));
        }
        events
    });
    let lat = fast_latency_s();
    let before = window(&out, 0.5 + lat, 0.9 + lat, A3);
    let held = window(&out, 1.5 + lat, 2.0 + lat, B3);
    // Released at 2.0 s with the default Linger of 250 ms: the
    // voice stays on B for that long, then the voice is left alone (it is sung on A).
    let lingering = window(&out, 2.0 + lat + 0.05, 2.0 + lat + 0.15, B3);
    let back = window(&out, 2.0 + lat + 0.6, 3.5 + lat, A3);
    println!("before {before:.1}, held {held:.1}, lingering {lingering:.1}, back {back:.1} cents");
    assert!(before.abs() < 5.0, "{before}");
    assert!(held.abs() < 5.0, "{held} cents off B3");
    assert!(lingering.abs() < 5.0, "{lingering} cents off B3");
    assert!(back.abs() < 5.0, "{back} cents off A3");
}

fn fast_latency_s() -> f64 {
    super::tests::fast_latency() as f64 / SRF
}

#[test]
fn with_midi_off_a_played_note_is_ignored() {
    let x = vowel(A3, 2.0);
    let notes = |midi: f64| {
        let p = plugin();
        set(&p, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, midi)]);
        run(&p, &x, 512, |from| {
            if from == 0 {
                vec![TimedEvent::On(0, KEY_B3, 1.0)]
            } else {
                vec![]
            }
        })
    };
    let off = notes(0.0);
    assert!(window(&off, 1.0, 1.9, A3).abs() < 5.0);
    assert!(window(&notes(1.0), 1.0, 1.9, B3).abs() < 5.0);
    let p = plugin();
    set(&p, &[(PARAM_MIDI, 0.0)]);
    run(&p, &x[..4096], 512, |from| {
        if from == 0 {
            vec![TimedEvent::On(0, KEY_B3, 1.0)]
        } else {
            vec![]
        }
    });
    assert_eq!(readout(&p).held, 0, "nothing lights while MIDI is Off");
}

#[test]
fn a_note_on_mid_block_matches_the_block_split_at_its_frame() {
    let x = vowel(190.0, 0.5);
    let (n, at) = (9000, 4321);
    let run_once = |split: bool| {
        let p = plugin();
        set(&p, &[(PARAM_NOTES, ONLY_A)]);
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let event = |time| TimedEvent::On(time, 64, 1.0);
        if split {
            p.process_timed(Some((&x[..at], &x[..at])), &mut l[..at], &mut r[..at], &[]);
            p.process_timed(
                Some((&x[at..n], &x[at..n])),
                &mut l[at..],
                &mut r[at..],
                &[event(0)],
            );
        } else {
            p.process_timed(
                Some((&x[..n], &x[..n])),
                &mut l,
                &mut r,
                &[event(at as u32)],
            );
        }
        l
    };
    let (whole, split) = (run_once(false), run_once(true));
    assert!(whole == split, "the note must land on its own frame");
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A)]);
    let none = run(&p, &x[..n], n, |_| vec![]);
    assert!(whole != none, "the note must change the output");
}

#[test]
fn a_raw_midi_note_on_with_velocity_zero_is_a_release() {
    let p = plugin();
    let x = vowel(A3, 0.2);
    let n = 2048;
    let go = |events: &[TimedEvent]| {
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        p.process_timed(Some((&x[..n], &x[..n])), &mut l, &mut r, events);
    };
    go(&[TimedEvent::Midi(10, 0x90, 60, 100)]);
    assert_eq!(readout(&p).held, 1);
    go(&[TimedEvent::Midi(10, 0x90, 60, 0)]);
    assert_eq!(readout(&p).held, 0);
    go(&[
        TimedEvent::Midi(0, 0x91, 62, 100),
        TimedEvent::Midi(5, 0x81, 62, 0),
    ]);
    assert_eq!(readout(&p).held, 0, "a note-off of its own channel");
}

#[test]
fn the_readout_reports_held_lingering_and_latched_notes() {
    let p = plugin();
    let x = vowel(A3, 0.2);
    let n = 2048;
    let go = |events: &[TimedEvent]| {
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        p.process_timed(Some((&x[..n], &x[..n])), &mut l, &mut r, events);
    };
    go(&[TimedEvent::On(0, 60, 1.0), TimedEvent::On(0, 64, 1.0)]);
    assert_eq!(readout(&p).held, 1 | 1 << 4);
    go(&[TimedEvent::Off(100, 64)]);
    let r = readout(&p);
    assert_eq!(r.held, 1);
    assert!(r.lingering[4] > 200, "{:?}", r.lingering);
    assert_eq!(r.lingering[0], 0);
    set(&p, &[(PARAM_LINGER, 2000.0)]);
    go(&[TimedEvent::On(0, 67, 1.0)]);
    go(&[TimedEvent::Off(0, 60)]);
    // Two blocks (85 ms) on: the C is no longer part of the chord the G ends.
    go(&[]);
    go(&[]);
    go(&[TimedEvent::Off(0, 67)]);
    let r = readout(&p);
    assert_eq!(
        (r.held, r.latched),
        (0, 1 << 7),
        "Latch keeps the last chord"
    );
    assert_eq!(r.lingering, [0; 12]);
}

#[test]
fn a_reset_forgets_the_notes_that_were_held() {
    let p = plugin();
    let x = vowel(A3, 0.1);
    let (mut l, mut r) = (vec![0.0; 1024], vec![0.0; 1024]);
    p.process_timed(
        Some((&x[..1024], &x[..1024])),
        &mut l,
        &mut r,
        &[TimedEvent::On(0, 60, 1.0)],
    );
    assert_eq!(readout(&p).held, 1);
    p.reset();
    assert_eq!(readout(&p).held, 0);
    p.process_timed(Some((&x[..1024], &x[..1024])), &mut l, &mut r, &[]);
    assert_eq!(readout(&p).held, 0);
}

#[test]
fn ten_thousand_hostile_note_events_allocate_nothing_and_stay_sane() {
    let p = plugin();
    let x = vowel(A3, 0.3);
    let n = 4096;
    let events: Vec<TimedEvent> = (0..10_000u32)
        .map(|i| {
            let key = ((i * 37) % 300) as i16 - 20;
            let time = i * n as u32 / 10_000;
            match i % 3 {
                0 => TimedEvent::Off(time, key),
                1 => TimedEvent::Midi(
                    time,
                    0x90 | (i % 16) as u8,
                    (key & 0xFF) as u8,
                    (i % 128) as u8,
                ),
                _ => TimedEvent::On(time, key, 1.0),
            }
        })
        .collect();
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for tempo in [None, Some(f64::NAN), Some(0.0), Some(-90.0)] {
        p.set_transport_tempo(tempo);
        p.process_events(Some((&x[..n], &x[..n])), &mut l, &mut r, &list);
        let before = alloc_counter::thread_alloc_count();
        p.process_events(Some((&x[..n], &x[..n])), &mut l, &mut r, &list);
        assert_eq!(alloc_counter::thread_alloc_count() - before, 0);
        assert!(l.iter().chain(&r).all(|s| s.is_finite() && s.abs() < 4.0));
    }
    let out = readout(&p);
    assert!(out.held & !0xFFF == 0);
    let _ = cents(1.0, 1.0);
}

/// The readout shows B3 (the voice at A3 snapped to the played note) first `latency - lag`
/// after the note, give or take a hop: the estimate that sees the note is made within a hop of
/// it, stamped `lag` earlier, and the readout describes the audio heard at that moment.
#[test]
fn a_note_is_shown_once_its_estimate_reaches_the_audio_heard() {
    let mut engine = engine::Engine::new(SR, Mode::Fast);
    let latency = engine.latency_in(Mode::Fast) as usize;
    let tracker = pitch_detect::PitchTracker::new(SR, 100.0, 1000.0);
    let (hop, lag) = (tracker.hop_frames(), tracker.estimate_lag_frames());
    let x = vowel(A3, 1.5);
    // Glide 0 snaps, so the output is the note itself once an estimate has seen it.
    let params = CorrectionParams::new(ONLY_A as u32, 0.0, 100.0, 0.0, 100.0, 0.0);
    let note_frame = 40_000usize;
    let mut first_b = None;
    let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
    let mut frame = 0;
    while frame + 64 <= x.len() {
        if frame == note_frame {
            engine.midi().event(&clap_plugin_support::NoteEvent::On {
                key: 59,
                channel: 0,
                note_id: None,
                velocity: 1.0,
            });
        }
        engine.stage_input(Some((&x[frame..frame + 64], &x[frame..frame + 64])), 64);
        let heard = engine.process_staged(&mut l, &mut r, &params, 0.0);
        if heard.voiced && cents(f64::from(heard.output_hz), B3).abs() < 5.0 {
            first_b.get_or_insert(frame);
        }
        frame += 64;
    }
    let first = first_b.expect("the output reached B3");
    let earliest = note_frame + latency - lag - hop;
    assert!(
        (earliest..earliest + 2 * hop + 64 + 480).contains(&first),
        "first B at {first}, expected near {}",
        note_frame + latency - lag
    );
}

/// A note reaches the audio heard `latency - lag` after it was played: positive in both
/// Modes (the detector's lag is part of the latency), so no note is ever too late to use.
#[test]
fn a_note_is_heard_after_the_latency_less_the_detector_lag() {
    for (mode, floor) in [(Mode::Fast, 100.0), (Mode::Precise, 70.0)] {
        let latency = engine::Engine::new(SR, mode).latency_in(mode) as i64;
        let tracker = pitch_detect::PitchTracker::new(SR, floor, 1000.0);
        let lag = tracker.estimate_lag_frames() as i64;
        let ms = |f: i64| f as f64 / SRF * 1000.0;
        println!(
            "{mode:?}: latency {:.1} ms, estimate lag {:.1} ms, hop {:.1} ms: a note is heard {:.1} ms after it was played",
            ms(latency),
            ms(lag),
            ms(tracker.hop_frames() as i64),
            ms(latency - lag)
        );
        assert!(latency > lag, "{mode:?}");
    }
}

/// One 512-frame block of silence through `p`, with `events`; the plugin's process status.
fn silent_block(p: &TestPlugin, events: &[TimedEvent]) -> i32 {
    let zero = [0.0f32; 512];
    let (mut l, mut r) = ([0.0f32; 512], [0.0f32; 512]);
    p.process_timed(Some((&zero, &zero)), &mut l, &mut r, events)
}

#[test]
fn silence_with_nothing_held_lets_the_plugin_sleep() {
    let p = plugin();
    assert_eq!(silent_block(&p, &[]), CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    // A held key keeps it on `CONTINUE`; the host also keeps an effect with a held note awake.
    assert_eq!(
        silent_block(&p, &[TimedEvent::On(0, 60, 1.0)]),
        CLAP_PROCESS_CONTINUE
    );
    assert_eq!(silent_block(&p, &[]), CLAP_PROCESS_CONTINUE);
    // Released with no Linger: nothing is left to count.
    set(&p, &[(PARAM_LINGER, 0.0)]);
    assert_eq!(
        silent_block(&p, &[TimedEvent::Off(0, 60)]),
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        "no linger, nothing held"
    );
}

#[test]
fn a_running_linger_keeps_it_awake() {
    let p = plugin();
    // The default Linger, 250 ms: 12000 frames.
    silent_block(&p, &[TimedEvent::On(0, 60, 1.0)]);
    let mut frames = 512;
    assert_eq!(
        silent_block(&p, &[TimedEvent::Off(0, 60)]),
        CLAP_PROCESS_CONTINUE
    );
    let mut asleep_at = None;
    for _ in 0..80 {
        frames += 512;
        let status = silent_block(&p, &[]);
        if status == CLAP_PROCESS_CONTINUE_IF_NOT_QUIET {
            asleep_at = Some(frames);
            break;
        }
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
    }
    let at = asleep_at.expect("it may sleep once the linger ran out");
    assert!((12_000..=13_600).contains(&at), "idle from frame {at}");
    assert_eq!(
        readout(&p).lingering,
        [0; 12],
        "nothing lingers when it may sleep"
    );
}

#[test]
fn a_latched_chord_sleeps_while_stopped_and_not_in_a_playing_song() {
    for (playing, expected) in [
        (false, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET),
        (true, CLAP_PROCESS_CONTINUE),
    ] {
        let p = plugin();
        if playing {
            p.set_transport_tempo(Some(120.0));
        }
        set(&p, &[(PARAM_LINGER, 2000.0)]);
        silent_block(&p, &[]);
        silent_block(&p, &[TimedEvent::On(0, 60, 1.0)]);
        silent_block(&p, &[TimedEvent::Off(0, 60)]);
        assert_eq!(readout(&p).latched, 1);
        assert_eq!(silent_block(&p, &[]), expected, "playing: {playing}");
    }
}
