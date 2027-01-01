//! Voice stealing, the Voices cap and `clap.voice-info`.

use super::plugin_tests::{env_all, new_synth, param};
use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

const FRAMES: usize = 256;

fn audio(synth: &TestPlugin) -> &AudioState {
    // SAFETY: nothing else processes this instance while it's read here.
    unsafe { Plugin::audio_of(synth.ptr()) }
}

/// The notes of the voices that count against the cap, sorted.
fn sounding(synth: &TestPlugin) -> Vec<u8> {
    let mut notes: Vec<u8> = audio(synth)
        .voices
        .iter()
        .filter(|v| v.is_sounding())
        .map(|v| v.note)
        .collect();
    notes.sort_unstable();
    notes
}

/// How many slots hold any sound at all, fading ones included.
fn busy(synth: &TestPlugin) -> usize {
    audio(synth).voices.iter().filter(|v| v.alive).count()
}

/// One block per entry, each entry's events at their frames; the left
/// channel of all of them.
fn play(synth: &TestPlugin, blocks: &[Vec<TimedEvent>]) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let mut out = Vec::new();
    for events in blocks {
        synth.process_events(None, &mut l, &mut r, &EventList::new(events));
        out.extend_from_slice(&l);
    }
    out
}

fn empty_blocks(n: usize) -> impl Iterator<Item = Vec<TimedEvent>> {
    (0..n).map(|_| Vec::new())
}

/// The largest sample-to-sample jump.
fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// Sine on Osc 1, so a click would stand out from the waveform's own steps.
fn sine_patch(voices: f64) -> Vec<TimedEvent> {
    vec![param(osc_wave(0), SINE_WAVE), param(PARAM_VOICES, voices)]
}

#[test]
fn stealing_takes_the_quietest_released_voice_before_any_held_one() {
    let synth = new_synth();
    let mut chord = vec![param(PARAM_VOICES, MAX_VOICES as f64)];
    chord.extend(env_all(ENV_RELEASE, 200.0));
    chord.extend((40..56).map(|k| TimedEvent::On(0, k, 1.0)));
    let mut blocks = vec![chord.to_vec(), vec![TimedEvent::Off(0, 45)]];
    blocks.extend(empty_blocks(1));
    blocks.push(vec![TimedEvent::Off(0, 50)]);
    blocks.extend(empty_blocks(1));
    play(&synth, &blocks);
    assert_eq!(sounding(&synth).len(), 16);

    // 45 was released first, so it is quieter than 50.
    play(&synth, &[vec![TimedEvent::On(0, 60, 1.0)]]);
    let left = sounding(&synth);
    assert!(
        !left.contains(&45) && left.contains(&50) && left.contains(&60),
        "{left:?}"
    );
    assert_eq!(busy(&synth), 16, "its fade is over within the block");

    // Then the other released one, then the oldest held one.
    play(&synth, &[vec![TimedEvent::On(0, 61, 1.0)]]);
    assert!(!sounding(&synth).contains(&50));
    play(&synth, &[vec![TimedEvent::On(0, 62, 1.0)]]);
    let left = sounding(&synth);
    assert!(!left.contains(&40) && left.contains(&41), "{left:?}");
    assert_eq!(left.len(), 16);
}

/// Only the envelopes that contribute count: Osc 2 is silent with a long, full Release, so it
/// must not make the voice released first (and softer in Osc 1) look louder.
#[test]
fn stealing_weighs_only_the_contributing_envelopes() {
    let synth = new_synth();
    let mut setup = vec![
        param(PARAM_VOICES, 2.0),
        param(osc_level(0), 1.0),
        param(osc_level(1), 0.0),
        param(osc_level(2), 0.0),
        param(osc_env(0, ENV_RELEASE), 300.0),
        param(osc_env(1, ENV_RELEASE), 5000.0),
    ];
    setup.extend(env_all(ENV_ATTACK, 0.0));
    setup.extend(env_all(ENV_DECAY, 0.0));
    setup.extend(env_all(ENV_SUSTAIN, 1.0));
    setup.extend([TimedEvent::On(0, 50, 0.5), TimedEvent::On(0, 51, 0.6)]);
    // 51 is released first and 120 ms later its Osc 1 is at 0.6: 0.36 against 50's 0.5, though
    // Osc 2's near-full envelope would put it ahead (0.59 against 0.5).
    let mut blocks = vec![setup, vec![TimedEvent::Off(0, 51)]];
    blocks.extend(empty_blocks(22));
    blocks.push(vec![TimedEvent::Off(0, 50)]);
    blocks.push(vec![TimedEvent::On(0, 60, 1.0)]);
    play(&synth, &blocks);
    assert_eq!(sounding(&synth), vec![50, 60]);
}

/// The oldest note goes, whatever slot it sits in, from the new note's
/// own frame.
#[test]
fn with_every_voice_held_stealing_takes_the_oldest() {
    let synth = new_synth();
    let mut blocks = vec![vec![param(PARAM_VOICES, MAX_VOICES as f64)]];
    blocks.extend((40..56).map(|k| vec![TimedEvent::On(0, k, 1.0)]));
    // 40 (slot 0) ends; 70 takes slot 0 as the newest note.
    blocks.push(vec![TimedEvent::Off(0, 40)]);
    blocks.extend(empty_blocks(60));
    blocks.push(vec![TimedEvent::On(0, 70, 1.0)]);
    play(&synth, &blocks);
    assert_eq!(audio(&synth).voices[0].note, 70);

    let (mut l, mut r) = (vec![0.0f32; 100], vec![0.0f32; 100]);
    synth.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::On(0, 71, 1.0)]),
    );
    let left = sounding(&synth);
    assert!(!left.contains(&41), "41 was the oldest held: {left:?}");
    assert!(left.contains(&70) && left.contains(&42) && left.contains(&71));
    assert_eq!(busy(&synth), 17, "41 is still fading out");
}

#[test]
fn voices_caps_polyphony() {
    for n in [1usize, 3, 8, 16] {
        let synth = new_synth();
        let mut blocks = vec![vec![param(PARAM_VOICES, n as f64)]];
        let keys: Vec<i16> = (0..n as i16 + 3).map(|i| 40 + i).collect();
        blocks.extend(keys.iter().map(|&k| vec![TimedEvent::On(0, k, 1.0)]));
        blocks.extend(empty_blocks(1));
        play(&synth, &blocks);
        let newest: Vec<u8> = keys[3..].iter().map(|&k| k as u8).collect();
        assert_eq!(sounding(&synth), newest, "Voices {n}");
        assert_eq!(busy(&synth), n, "Voices {n}: nothing else still sounds");
    }
}

/// A key struck again while held fades its held voice; a released one
/// rings on.
#[test]
fn a_key_holds_one_voice_and_its_release_rings_on() {
    let synth = new_synth();
    play(&synth, &[env_all(ENV_RELEASE, 200.0).to_vec()]);
    play(
        &synth,
        &[
            vec![TimedEvent::On(0, 60, 1.0)],
            Vec::new(),
            vec![TimedEvent::On(0, 60, 1.0)],
        ],
    );
    assert_eq!(sounding(&synth), vec![60]);
    assert_eq!(busy(&synth), 1, "the first one has faded out");

    play(
        &synth,
        &[
            vec![TimedEvent::Off(0, 60)],
            vec![TimedEvent::On(0, 60, 1.0)],
        ],
    );
    let released: Vec<bool> = audio(&synth)
        .voices
        .iter()
        .filter(|v| v.is_sounding())
        .map(|v| v.released)
        .collect();
    assert_eq!(released.len(), 2, "{released:?}");
    assert!(released.contains(&true));
}

/// `steal`'s output minus the same render without the stolen notes: the
/// stolen voices alone.
fn stolen_voices_alone(steal: &[Vec<TimedEvent>], without: &[Vec<TimedEvent>]) -> Vec<f32> {
    let a = play(&new_synth(), steal);
    let b = play(&new_synth(), without);
    a.iter().zip(&b).map(|(a, b)| a - b).collect()
}

/// Asserts `old` (stolen voices alone, stolen at frame `at`) fades out
/// with no jump bigger than twice its own steady ones, and is silent once
/// the fade is over.
fn assert_fades_without_a_click(old: &[f32], at: usize) {
    let fade = (STEAL_FADE_SECS * 48_000.0).round() as usize;
    let before = &old[at - 4 * FRAMES..at];
    let steady = max_step(before);
    assert!(
        peak(before) > 30.0 * steady,
        "a hard cut would jump up to {}, far above {steady}",
        peak(before)
    );
    let jump = max_step(&old[at - 1..at + fade + 2]);
    assert!(
        jump <= 2.0 * steady + 1e-5,
        "a {jump} jump at the steal against steady {steady}"
    );
    let tail = peak(&old[at + fade + 1..]);
    assert!(tail < 1e-5, "still {tail} after the fade");
}

/// Voices 1: a new note steals the held one, which fades out in about
/// 3 ms instead of being cut.
#[test]
fn a_steal_fades_out_without_a_click() {
    let mut first = sine_patch(1.0);
    first.push(TimedEvent::On(0, 45, 1.0));
    let mut steal = vec![first];
    let mut without = vec![sine_patch(1.0)];
    for blocks in [&mut steal, &mut without] {
        blocks.extend(empty_blocks(40));
        blocks.push(vec![TimedEvent::On(100, 57, 1.0)]);
        blocks.extend(empty_blocks(3));
    }
    let old = stolen_voices_alone(&steal, &without);
    assert_fades_without_a_click(&old, 41 * FRAMES + 100);
}

/// Voices lowered from 16 to 3 mid-block with eight notes held: the five
/// oldest fade out from that frame, without a click, and the three
/// newest play on.
#[test]
fn lowering_voices_fades_out_the_excess_without_clicks() {
    let keys = [33i16, 36, 38, 40, 43, 45, 48, 50];
    let chord = |keys: &[i16]| {
        let mut events = sine_patch(16.0);
        events.extend(keys.iter().map(|&k| TimedEvent::On(0, k, 0.5)));
        events
    };
    let mut steal = vec![chord(&keys)];
    let mut without = vec![chord(&keys[5..])];
    for blocks in [&mut steal, &mut without] {
        blocks.extend(empty_blocks(40));
        blocks.push(vec![param(PARAM_VOICES, 3.0).at(100)]);
        blocks.extend(empty_blocks(3));
    }
    let synth = new_synth();
    play(&synth, &steal);
    assert_eq!(sounding(&synth), vec![45, 48, 50]);
    assert_eq!(busy(&synth), 3);

    let old = stolen_voices_alone(&steal, &without);
    assert_fades_without_a_click(&old, 41 * FRAMES + 100);
}

#[test]
fn voice_info_reports_the_voices_param_out_of_sixteen() {
    let synth = new_synth();
    let plugin = &synth;
    assert_eq!(
        plugin.voice_info(),
        Some(ClapVoiceInfo {
            voice_count: 8,
            voice_capacity: 16,
            flags: 0,
        })
    );
    plugin.flush_values(&[(PARAM_VOICES as u32, 5.0)]);
    let info = plugin.voice_info().unwrap();
    assert_eq!((info.voice_count, info.voice_capacity), (5, 16));
    // Not a count of sounding voices.
    play(
        &synth,
        &[vec![TimedEvent::On(0, 60, 1.0), TimedEvent::On(0, 64, 1.0)]],
    );
    assert_eq!(plugin.voice_info().unwrap().voice_count, 5);
}

/// A Voices change in `process` asks for `on_main_thread`, once, which
/// calls the host's `changed`, on the main thread.
#[test]
fn a_voices_change_in_process_reaches_changed_on_the_main_thread() {
    let synth = new_synth();
    let plugin = &synth;
    play(&synth, &[Vec::new()]);
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (0, 0), "nothing changed yet");

    let requests = plugin.callback_requests();
    std::thread::scope(|s| {
        s.spawn(|| {
            play(&synth, &[vec![param(PARAM_VOICES, 4.0).at(10)], Vec::new()]);
        });
    });
    assert_eq!(plugin.callback_requests(), requests + 1, "one request");
    assert_eq!(plugin.voice_info_changed(), (0, 0), "not from process");

    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (1, 0));
    assert_eq!(plugin.voice_info().unwrap().voice_count, 4);
    plugin.on_main_thread();
    play(&synth, &[Vec::new()]);
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (1, 0), "no change, no call");
}

/// Width is how far the pairs sit from the centre: at 50 % halfway to each side.
#[test]
fn a_unison_stack_spreads_as_far_as_its_width() {
    let spread = render::UnisonSpread::new(3, 0.0, 50.0);
    for (k, pan) in [0.0, -0.5, 0.5].into_iter().enumerate() {
        let gains = (spread.gain_l[k], spread.gain_r[k]);
        assert_eq!(gains, dsp::pan_gains(pan), "voice {k}");
    }
}
