//! Glide and the voice modes (Poly, Mono, Legato; see `voice.rs`).

use super::plugin_tests::{new_synth, param};
use super::*;
use crate::voice::Voice;
use chaos_osc::waveform::OscWave;
use chaos_osc::Kind;
use clap_test_host::{EventList, TestPlugin, TimedEvent};
use envelope::Stage;

const SR: f64 = 48_000.0;
const FRAMES: usize = 256;
const MONO: f64 = 1.0;
const LEGATO: f64 = 2.0;

fn audio(synth: &TestPlugin) -> &AudioState {
    // SAFETY: nothing else processes this instance while it's read here.
    unsafe { Plugin::audio_of(synth.ptr()) }
}

/// One block of `frames` frames with `events` at frame 0; the left channel.
fn run(synth: &TestPlugin, events: &[TimedEvent], frames: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    synth.process_events(None, &mut l, &mut r, &EventList::new(events));
    l
}

/// `n` empty blocks; the left channel.
fn idle(synth: &TestPlugin, n: usize) -> Vec<f32> {
    (0..n).flat_map(|_| run(synth, &[], FRAMES)).collect()
}

/// The newest sounding voice playing `key`.
fn voice_on(synth: &TestPlugin, key: u8) -> &Voice {
    audio(synth)
        .voices
        .iter()
        .filter(|v| v.is_sounding() && v.note == key)
        .max_by_key(|v| v.age)
        .unwrap_or_else(|| panic!("no voice on {key}"))
}

/// Mono and Legato's one voice.
fn the_voice(synth: &TestPlugin) -> &Voice {
    let a = audio(synth);
    &a.voices[a.mono_voice.expect("a mono voice")]
}

fn sounding(synth: &TestPlugin) -> usize {
    audio(synth)
        .voices
        .iter()
        .filter(|v| v.is_sounding())
        .count()
}

fn frames_of(ms: f64) -> usize {
    (ms / 1000.0 * SR).round() as usize
}

fn pitch_hz(pitch: f64) -> f64 {
    440.0 * (2f64).powf((pitch - 69.0) / 12.0)
}

/// Sine on Osc 1 alone, an instant attack and full sustain, so a level is
/// easy to read and a click stands out.
fn sine_patch(mode: f64, glide_ms: f64) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), SINE_WAVE),
        param(osc_env(0, ENV_ATTACK), 0.0),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(PARAM_VOICE_MODE, mode),
        param(PARAM_GLIDE, glide_ms),
    ]
}

fn with(mut patch: Vec<TimedEvent>, more: &[TimedEvent]) -> Vec<TimedEvent> {
    patch.extend_from_slice(more);
    patch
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

/// A Poly glide: the new voice starts on the last note, is exactly
/// 60 + 12·k/N semitones on its k-th frame and the note itself from frame
/// N (the glide time) on; every oscillator steps at the gliding pitch,
/// Osc 3's unison voices keeping their detune ratios to it.
#[test]
fn a_glide_lands_on_its_note_exactly_at_the_glide_time_linear_in_semitones() {
    let synth = new_synth();
    let glide = 100.0;
    let n = frames_of(glide);
    run(
        &synth,
        &[
            param(PARAM_GLIDE, glide),
            param(osc_level(2), 0.5),
            param(PARAM_UNISON_VOICES, 3.0),
            TimedEvent::On(0, 60, 1.0),
        ],
        FRAMES,
    );
    // Each frame's pitch, and the phases after it.
    let mut pitches = Vec::new();
    let mut phases = Vec::new();
    for k in 0..n + 40 {
        let events: &[TimedEvent] = if k == 0 {
            &[TimedEvent::On(0, 72, 1.0)]
        } else {
            &[]
        };
        run(&synth, events, 1);
        let v = voice_on(&synth, 72);
        pitches.push(v.pitch);
        phases.push(v.phases);
    }
    for (k, &pitch) in pitches.iter().enumerate() {
        if k < n {
            let linear = 60.0 + 12.0 * k as f64 / n as f64;
            assert!(
                (pitch - linear).abs() < 1e-9,
                "frame {k}: {pitch} vs {linear}"
            );
        } else {
            assert_eq!(pitch, 72.0, "frame {k}");
        }
    }
    assert_eq!(voice_on(&synth, 60).pitch, 60.0, "the old note stays put");
    // From frame 1 on, each frame's phase step is the frame's pitch, and
    // Osc 3's unison voices keep their ratios to it.
    let step = |k: usize, o: usize, u: usize| phases[k][o][u] - phases[k - 1][o][u];
    let unison: Vec<f64> = (0..3).map(|u| step(1, 2, u) / step(1, 0, 0)).collect();
    for (k, &pitch) in pitches.iter().enumerate().skip(1) {
        let step0 = step(k, 0, 0);
        let want = pitch_hz(pitch) / SR;
        assert!(
            (step0 / want - 1.0).abs() < 1e-9,
            "frame {k}: {step0} vs {want}"
        );
        for (u, r) in unison.iter().enumerate() {
            let got = step(k, 2, u) / step0;
            assert!((got / r - 1.0).abs() < 1e-9, "frame {k}, unison {u}");
        }
    }
}

/// Poly: each new voice glides from the last note played; once all is
/// silent, a note starts on its own pitch.
#[test]
fn poly_glide_fans_out_from_the_last_note_and_starts_on_pitch_after_silence() {
    let synth = new_synth();
    run(
        &synth,
        &[param(PARAM_GLIDE, 50.0), TimedEvent::On(0, 60, 1.0)],
        FRAMES,
    );
    run(&synth, &[TimedEvent::On(0, 64, 1.0)], 1);
    assert_eq!(voice_on(&synth, 64).pitch, 60.0);
    idle(&synth, 2);
    run(&synth, &[TimedEvent::On(0, 67, 1.0)], 1);
    assert_eq!(voice_on(&synth, 67).pitch, 64.0);
    idle(&synth, 20);
    for key in [60, 64, 67] {
        assert_eq!(voice_on(&synth, key).pitch, key as f64);
    }
    run(
        &synth,
        &[
            TimedEvent::Off(0, 60),
            TimedEvent::Off(0, 64),
            TimedEvent::Off(0, 67),
        ],
        FRAMES,
    );
    let tail = idle(&synth, 60);
    assert!(tail[tail.len() - FRAMES..].iter().all(|&s| s == 0.0));
    run(&synth, &[TimedEvent::On(0, 72, 1.0)], 1);
    let v = voice_on(&synth, 72);
    assert_eq!((v.pitch, v.glide_frames), (72.0, 0));
}

/// Mono: one voice; every note glides from where the voice is, also after
/// a release, and retriggers the envelope from its level.
#[test]
fn mono_glides_on_every_note_and_after_a_release_from_where_it_was() {
    let synth = new_synth();
    let patch = [
        param(PARAM_VOICE_MODE, MONO),
        param(PARAM_GLIDE, 50.0),
        TimedEvent::On(0, 60, 1.0),
    ];
    run(&synth, &patch, FRAMES);
    idle(&synth, 40);
    assert_eq!(the_voice(&synth).env[0].stage(), Stage::Sustain);
    let level = the_voice(&synth).env[0].level();
    run(&synth, &[TimedEvent::On(0, 64, 0.8)], 1);
    let v = the_voice(&synth);
    assert_eq!((v.pitch, v.note), (60.0, 64));
    // All three envelopes start their attack again, from where each was.
    assert!(v.env.iter().all(|e| e.stage() == Stage::Attack));
    assert!(v.env[0].level() >= level, "rises from {level}, not from 0");
    assert_eq!(sounding(&synth), 1);
    idle(&synth, 40);
    assert_eq!(the_voice(&synth).pitch, 64.0);
    // Letting go of a key that isn't sounding changes nothing.
    run(&synth, &[TimedEvent::Off(0, 60)], FRAMES);
    assert!(!the_voice(&synth).released);
    run(&synth, &[TimedEvent::Off(0, 64)], FRAMES);
    assert!(the_voice(&synth).released);
    idle(&synth, 60);
    assert_eq!(sounding(&synth), 0);
    run(&synth, &[TimedEvent::On(0, 67, 1.0)], 1);
    let v = the_voice(&synth);
    assert_eq!((v.pitch, v.note, v.glide_frames), (64.0, 67, 2400));
    assert_eq!(sounding(&synth), 1);
}

/// Legato: an overlapping note glides and the envelope runs on (its level
/// measured, unbroken); a note after every key is up starts on its pitch,
/// the envelope retriggered from where the release had it.
#[test]
fn legato_glides_only_on_overlap_and_keeps_the_envelope_running() {
    let synth = new_synth();
    run(
        &synth,
        &[
            param(PARAM_VOICE_MODE, LEGATO),
            param(PARAM_GLIDE, 50.0),
            param(osc_env(0, ENV_DECAY), 400.0),
            TimedEvent::On(0, 60, 1.0),
        ],
        FRAMES,
    );
    idle(&synth, 4);
    let v = the_voice(&synth);
    assert_eq!(v.env[0].stage(), Stage::Decay);
    // The envelope over the overlap: one decay, uninterrupted.
    let mut levels = vec![v.env[0].level()];
    for k in 0..4800 {
        run(
            &synth,
            if k == 0 {
                &[TimedEvent::On(0, 67, 0.3)][..]
            } else {
                &[]
            },
            1,
        );
        let v = the_voice(&synth);
        assert_ne!(v.env[0].stage(), Stage::Attack, "frame {k}");
        levels.push(v.env[0].level());
    }
    assert!(
        levels.windows(2).all(|w| w[1] <= w[0]),
        "falls, never retriggers"
    );
    let v = the_voice(&synth);
    assert_eq!((v.pitch, v.note, v.velocity), (67.0, 67, 1.0));
    assert_eq!(sounding(&synth), 1);
    // All keys up: the release; a note in its tail starts fresh.
    run(
        &synth,
        &[TimedEvent::Off(0, 60), TimedEvent::Off(0, 67)],
        FRAMES,
    );
    assert!(the_voice(&synth).released);
    idle(&synth, 4);
    let tail = the_voice(&synth).env[0].level();
    assert!(tail > 0.05, "{tail}");
    run(&synth, &[TimedEvent::On(0, 64, 0.9)], 1);
    let v = the_voice(&synth);
    assert_eq!(
        (v.pitch, v.glide_frames, v.env[0].stage()),
        (64.0, 0, Stage::Attack)
    );
    assert!(
        v.env[0].level() >= tail,
        "picks the tail up, doesn't cut it"
    );
    assert_eq!(sounding(&synth), 1);
    // And after silence, too.
    run(&synth, &[TimedEvent::Off(0, 64)], FRAMES);
    idle(&synth, 60);
    run(&synth, &[TimedEvent::On(0, 65, 0.9)], 1);
    let v = the_voice(&synth);
    assert_eq!(
        (v.pitch, v.glide_frames, v.env[0].stage()),
        (65.0, 0, Stage::Attack)
    );
}

/// Mono and Legato: letting go of the sounding key goes back to the newest
/// key still held, gliding (or at once without Glide), never retriggering;
/// the last key up releases.
#[test]
fn the_note_stack_returns_to_the_newest_held_key_without_retriggering() {
    for mode in [MONO, LEGATO] {
        for glide in [0.0, 50.0] {
            let what = format!("mode {mode}, glide {glide}");
            let synth = new_synth();
            let set = [param(PARAM_VOICE_MODE, mode), param(PARAM_GLIDE, glide)];
            run(&synth, &set, FRAMES);
            for key in [60, 64, 67] {
                run(&synth, &[TimedEvent::On(0, key, 1.0)], FRAMES);
                idle(&synth, 30);
            }
            assert_eq!(the_voice(&synth).env[0].stage(), Stage::Sustain, "{what}");
            run(&synth, &[TimedEvent::Off(0, 67)], 1);
            let v = the_voice(&synth);
            assert_eq!((v.note, v.env[0].stage()), (64, Stage::Sustain), "{what}");
            let expected = if glide > 0.0 { 67.0 } else { 64.0 };
            assert_eq!(v.pitch, expected, "{what}: the first frame");
            idle(&synth, 12);
            assert_eq!(the_voice(&synth).pitch, 64.0, "{what}");
            // 60 is held but not sounding: nothing happens.
            run(&synth, &[TimedEvent::Off(0, 60)], FRAMES);
            let v = the_voice(&synth);
            assert_eq!((v.note, v.env[0].stage()), (64, Stage::Sustain), "{what}");
            run(&synth, &[TimedEvent::Off(0, 64)], FRAMES);
            assert!(the_voice(&synth).released, "{what}");
            assert_eq!(sounding(&synth), 1, "{what}");
        }
    }
}

/// The filter's keytrack follows the glide: a sine under an LP keytracked
/// at 100 % keeps one level all the way (pitch and cutoff move together),
/// two octaves up; and the comb's delay is the gliding pitch's period.
#[test]
fn the_comb_and_the_keytrack_follow_the_gliding_pitch() {
    let glide = 400.0;
    let synth = new_synth();
    let patch = with(
        sine_patch(MONO, glide),
        &[
            param(PARAM_FILTER_TYPE, 1.0),
            param(PARAM_FILTER_CUTOFF, 100.0),
            param(PARAM_FILTER_KEYTRACK, 100.0),
            TimedEvent::On(0, 48, 1.0),
        ],
    );
    run(&synth, &patch, FRAMES);
    idle(&synth, 20);
    // Long blocks, so a keytrack set once a block would lag by semitones.
    let mut out = run(&synth, &[TimedEvent::On(0, 72, 1.0)], 4096);
    for _ in 0..6 {
        out.extend(run(&synth, &[], 4096));
    }
    // 10 ms windows: one level from start to end, within 1 dB (a cutoff
    // left at the target's would be about 20 dB off at the start).
    let window = frames_of(10.0);
    let levels: Vec<f32> = out.chunks(window).map(peak).collect();
    let end = levels[levels.len() - 2];
    for (i, level) in levels[..levels.len() - 1].iter().enumerate() {
        let db = 20.0 * (level / end).log10();
        assert!(db.abs() < 1.0, "window {i}: {db:+.2} dB");
    }

    let synth = new_synth();
    let patch = with(
        sine_patch(MONO, glide),
        &[
            param(PARAM_FILTER_TYPE, FILTER_C1 as f64),
            param(PARAM_FILTER_RESONANCE, 50.0),
            TimedEvent::On(0, 48, 1.0),
        ],
    );
    run(&synth, &patch, FRAMES);
    idle(&synth, 20);
    run(&synth, &[TimedEvent::On(0, 72, 1.0)], FRAMES);
    let (start, end) = (SR / pitch_hz(48.0), SR / pitch_hz(72.0));
    let mut mid_glide = 0;
    for b in 0..100 {
        let v = the_voice(&synth);
        let want = SR / pitch_hz(v.pitch);
        let delay = v.comb.delay();
        // The delay's 3 ms slew lags a fast glide by about 1 %.
        let tolerance = if b < 80 { 0.02 } else { 1e-4 };
        assert!(
            (delay / want - 1.0).abs() < tolerance,
            "block {b}: {delay} vs {want}"
        );
        if v.glide_frames > 0 {
            assert!(delay < start && delay > end, "block {b}: {delay}");
            mid_glide += 1;
        }
        run(&synth, &[], FRAMES);
    }
    assert!(mid_glide > 60, "{mid_glide}");
}

/// A chaos generator's time follows the glide too: at Freedom 0 a Rössler
/// is tuned on the way (halfway up, about the pitch halfway) and lands on
/// the note.
#[test]
fn a_chaos_generator_follows_the_glide() {
    let synth = new_synth();
    let rossler = wave_value(OscWave::Chaos(Kind::ALL[0]));
    let patch = with(
        sine_patch(MONO, 2000.0),
        &[param(osc_wave(0), rossler), TimedEvent::On(0, 48, 1.0)],
    );
    run(&synth, &patch, FRAMES);
    idle(&synth, 40);
    let mut out = run(&synth, &[TimedEvent::On(0, 54, 1.0)], FRAMES);
    out.extend(idle(&synth, 470));
    let measure = |from: usize, len: usize, pitch: f64| {
        let expected = SR / pitch_hz(pitch);
        let (period, corr) =
            chaos_osc::analysis::measure_period(&out[from..from + len], expected, 4);
        let cents = chaos_osc::analysis::cents(SR / period, pitch_hz(pitch));
        assert!(corr > 0.3, "at {from}: r {corr:.2}");
        cents
    };
    let half = measure(frames_of(1000.0) - 1250, 2500, 51.0);
    assert!(half.abs() < 25.0, "halfway: {half:+.1} cents");
    let landed = measure(frames_of(2200.0), 9600, 54.0);
    assert!(landed.abs() < 5.0, "landed: {landed:+.1} cents");
}

/// A Mono note over a sounding one doesn't click: the envelope rises from
/// its level and the velocity moves over 3 ms, so no step is larger than a
/// lone note's own at full level.
#[test]
fn a_mono_retrigger_does_not_click() {
    let patch = |more: &[TimedEvent]| {
        with(
            sine_patch(MONO, 0.0),
            &[
                &[
                    param(osc_env(0, ENV_ATTACK), 20.0),
                    param(osc_env(0, ENV_SUSTAIN), 0.8),
                ][..],
                more,
            ]
            .concat(),
        )
    };
    let alone = new_synth();
    let mut reference = run(&alone, &patch(&[TimedEvent::On(0, 64, 1.0)]), FRAMES);
    reference.extend(idle(&alone, 20));
    let bound = max_step(&reference);

    let synth = new_synth();
    run(&synth, &patch(&[TimedEvent::On(0, 60, 1.0)]), FRAMES);
    idle(&synth, 20);
    let mut out = run(&synth, &[TimedEvent::On(0, 64, 1.0)], FRAMES);
    out.extend(idle(&synth, 20));
    assert!(peak(&out) > 0.1);
    assert!(
        max_step(&out) <= bound * 1.02,
        "{} vs {bound}",
        max_step(&out)
    );

    // A new velocity is reached over 3 ms, never in one step.
    let synth = new_synth();
    run(&synth, &patch(&[TimedEvent::On(0, 60, 0.3)]), FRAMES);
    run(&synth, &[TimedEvent::On(0, 64, 1.0)], 1);
    let first = the_voice(&synth).velocity;
    assert!(first > 0.3 && first < 0.31, "{first}");
    run(&synth, &[], frames_of(3.0));
    assert_eq!(the_voice(&synth).velocity, 1.0);
}

/// A Voice Mode change releases what sounds (no cut, so no click) and
/// forgets the held keys.
#[test]
fn switching_voice_mode_releases_the_voices_without_a_click() {
    let synth = new_synth();
    run(&synth, &sine_patch(0.0, 0.0), FRAMES);
    let mut out = run(
        &synth,
        &[TimedEvent::On(0, 60, 0.5), TimedEvent::On(0, 64, 0.5)],
        FRAMES,
    );
    out.extend(idle(&synth, 10));
    let before = max_step(&out);
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let events = EventList::new(&[param(PARAM_VOICE_MODE, MONO).at(100)]);
    synth.process_events(None, &mut l, &mut r, &events);
    assert!(audio(&synth)
        .voices
        .iter()
        .filter(|v| v.alive)
        .all(|v| v.released));
    let mut after = l.clone();
    after.extend(idle(&synth, 4));
    assert!(
        max_step(&after) <= before * 1.01,
        "{} vs {before}",
        max_step(&after)
    );

    // Mono to Legato with a key held: released, the stack forgotten.
    run(&synth, &[TimedEvent::On(0, 67, 0.5)], FRAMES);
    idle(&synth, 4);
    run(&synth, &[param(PARAM_VOICE_MODE, LEGATO)], FRAMES);
    let a = audio(&synth);
    assert!(a.mono_voice.is_none() && a.note_stack.is_empty());
    assert!(a.voices.iter().filter(|v| v.alive).all(|v| v.released));
    // A note now is fresh, on its pitch, whatever was held before.
    run(&synth, &[TimedEvent::On(0, 69, 0.5)], 1);
    let v = the_voice(&synth);
    assert_eq!((v.pitch, v.env[0].stage()), (69.0, Stage::Attack));
}

/// Mono ignores Voices: at Voices 1 a mode switch's release tails ring
/// out (a Poly cap would steal them).
#[test]
fn mono_ignores_the_voices_cap() {
    let synth = new_synth();
    run(&synth, &sine_patch(0.0, 0.0), FRAMES);
    run(
        &synth,
        &[TimedEvent::On(0, 60, 0.5), TimedEvent::On(0, 64, 0.5)],
        FRAMES,
    );
    run(
        &synth,
        &[param(PARAM_VOICE_MODE, MONO), param(PARAM_VOICES, 1.0)],
        FRAMES,
    );
    run(&synth, &[TimedEvent::On(0, 67, 0.5)], FRAMES);
    let a = audio(&synth);
    assert_eq!(a.voices.iter().filter(|v| v.steal_left > 0).count(), 0);
    assert_eq!(a.voices.iter().filter(|v| v.alive).count(), 3);
}

/// Notes on and off in every mode with Glide on, the mode switched
/// between, chaos and a comb included.
fn glide_blocks() -> Vec<EventList> {
    (0..90u32)
        .map(|block| {
            let mut events = Vec::new();
            if block == 0 {
                events.extend([
                    param(PARAM_GLIDE, 30.0),
                    param(osc_wave(0), wave_value(OscWave::Chaos(Kind::ALL[1]))),
                    param(osc_level(2), 0.5),
                    param(PARAM_UNISON_VOICES, 4.0),
                    param(PARAM_FILTER_TYPE, FILTER_C2 as f64),
                    param(PARAM_FILTER_KEYTRACK, 40.0),
                ]);
            }
            if block % 30 == 0 {
                events.push(param(PARAM_VOICE_MODE, (block / 30) as f64));
            }
            if block % 3 == 0 {
                events.push(TimedEvent::On(0, 40 + (block * 7 % 30) as i16, 0.7));
            }
            if block % 4 == 1 {
                events.push(TimedEvent::Off(0, 40 + ((block - 1) * 7 % 30) as i16));
            }
            EventList::new(&events)
        })
        .collect()
}

#[test]
fn glide_and_the_voice_modes_neither_allocate_nor_free() {
    let blocks = glide_blocks();
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process_events(None, &mut l, &mut r, &blocks[0]);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    let mut heard = 0.0f32;
    for events in &blocks[1..] {
        synth.process_events(None, &mut l, &mut r, events);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        heard = heard.max(peak(&l));
    }
    let allocs = alloc_counter::thread_alloc_count() - allocs;
    let frees = alloc_counter::thread_free_count() - frees;
    assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
    assert!(heard > 0.05);
}

/// After a reset, a Mono glide plays as on a fresh instance: no held keys,
/// no voice to glide from.
#[test]
fn reset_forgets_the_held_keys_and_the_glide_source() {
    let play = |synth: &TestPlugin| {
        let mut out = run(
            synth,
            &with(sine_patch(MONO, 40.0), &[TimedEvent::On(0, 62, 0.8)]),
            FRAMES,
        );
        out.extend(run(synth, &[TimedEvent::On(0, 65, 0.8)], FRAMES));
        out.extend(idle(synth, 10));
        out
    };
    let fresh = play(&new_synth());
    let used = new_synth();
    for events in glide_blocks().iter().take(45) {
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        used.process_events(None, &mut l, &mut r, events);
    }
    // The patch `glide_blocks` set, back to `sine_patch`'s.
    run(
        &used,
        &[
            param(osc_level(2), 0.0),
            param(PARAM_UNISON_VOICES, 1.0),
            param(PARAM_FILTER_TYPE, 0.0),
            param(PARAM_FILTER_KEYTRACK, 0.0),
        ],
        0,
    );
    used.reset();
    assert_eq!(play(&used), fresh);
}

/// A Glide under 1 ms is off: Poly renders bit for bit as at 0.
#[test]
fn a_glide_under_a_millisecond_is_off() {
    let render = |glide: f64| {
        let synth = new_synth();
        let mut out = run(
            &synth,
            &[param(PARAM_GLIDE, glide), TimedEvent::On(0, 60, 1.0)],
            FRAMES,
        );
        out.extend(run(&synth, &[TimedEvent::On(0, 67, 1.0)], FRAMES));
        out.extend(idle(&synth, 4));
        out
    };
    let (off, under) = (render(0.0), render(0.9));
    assert!(off
        .iter()
        .zip(&under)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
    assert_ne!(off, render(5.0));
}

#[test]
fn the_glide_and_voice_mode_params() {
    assert_eq!(PARAM_SPECS[PARAM_GLIDE].name, "Glide");
    assert_eq!(
        (
            PARAM_SPECS[PARAM_GLIDE].max,
            PARAM_SPECS[PARAM_GLIDE].default
        ),
        (2000.0, 0.0)
    );
    assert_eq!(PARAM_SPECS[PARAM_VOICE_MODE].name, "Voice Mode");
    assert_eq!(PARAM_SPECS[PARAM_VOICE_MODE].default, 0.0);
    assert_eq!(VoiceMode::from_value(0.0), VoiceMode::Poly);
    assert_eq!(VoiceMode::from_value(1.0), VoiceMode::Mono);
    assert_eq!(VoiceMode::from_value(2.0), VoiceMode::Legato);
    assert_eq!(glide_frames(0.9, SR), 0);
    assert_eq!(glide_frames(100.0, SR), 4800);
    assert_eq!(glide_frames(f64::NAN, SR), 0);
}

/// The newest sounding voice's Osc `o`, unison voice `u` phase step per frame over its note's
/// own, for frames 1..=`frames` (`events` land on frame 0: a step needs the frame before).
fn pitch_ratios(
    synth: &TestPlugin,
    events: &[TimedEvent],
    frames: usize,
    o: usize,
    u: usize,
) -> Vec<f64> {
    let newest = |synth: &TestPlugin| {
        audio(synth)
            .voices
            .iter()
            .filter(|v| v.is_sounding())
            .max_by_key(|v| v.age)
            .map(|v| (v.phases[o][u], v.pitch))
    };
    run(synth, events, 1);
    let mut before = newest(synth).expect("a voice").0;
    (1..=frames)
        .map(|_| {
            run(synth, &[], 1);
            let (phase, pitch) = newest(synth).expect("a voice");
            let step = (phase - before).rem_euclid(1.0);
            before = phase;
            step / (pitch_hz(pitch) / SR)
        })
        .collect()
}

fn pitch_patch(extra: &[TimedEvent]) -> Vec<TimedEvent> {
    with(
        sine_patch(0.0, 0.0),
        &[&[param(osc_env(0, ENV_RELEASE), 2000.0)], extra].concat(),
    )
}

/// Both Semitones at 0 leave the render bit for bit what it is without the module, whatever the times.
#[test]
fn a_pitch_fade_of_zero_semitones_is_the_plain_note_at_any_time() {
    let render = |extra: &[TimedEvent]| {
        let synth = new_synth();
        let mut out = run(
            &synth,
            &with(pitch_patch(extra), &[TimedEvent::On(0, 60, 1.0)]),
            FRAMES,
        );
        out.extend(idle(&synth, 20));
        out.extend(run(&synth, &[TimedEvent::Off(0, 60)], FRAMES));
        out.extend(idle(&synth, 40));
        out
    };
    let timed = [
        param(PARAM_PITCH_START_TIME, 777.0),
        param(PARAM_PITCH_END_TIME, 123.0),
    ];
    assert_eq!(render(&[]), render(&timed));
}

/// The pitch starts `semitones` off and lands linearly in octaves over 30 ms, then is the note.
#[test]
fn a_pitch_start_lands_on_the_note_over_its_time() {
    let n = SR * 0.030;
    for semitones in [24.0, -12.0] {
        let synth = new_synth();
        run(
            &synth,
            &pitch_patch(&[param(PARAM_PITCH_START_SEMITONES, semitones)]),
            1,
        );
        let ratios = pitch_ratios(&synth, &[TimedEvent::On(0, 60, 1.0)], frames_of(60.0), 0, 0);
        for (i, ratio) in ratios.iter().enumerate() {
            let k = (i + 1) as f64;
            let want = (semitones / 12.0 * (1.0 - k / n).max(0.0)).exp2();
            let cents = chaos_osc::analysis::cents(*ratio, want);
            assert!(
                cents.abs() < 2.0,
                "{semitones:+} st, frame {k}: {cents:+.2} cents"
            );
        }
        let at_35_ms = chaos_osc::analysis::cents(ratios[frames_of(35.0)], 1.0);
        assert!(
            at_35_ms.abs() < 5.0,
            "{semitones:+} st at 35 ms: {at_35_ms:+.2} cents"
        );
    }
}

/// From the note-off the pitch moves 12 semitones down over 200 ms, while the Release sounds.
#[test]
fn a_pitch_end_moves_away_from_the_note_after_the_note_off() {
    let synth = new_synth();
    let patch = with(
        pitch_patch(&[param(PARAM_PITCH_END_SEMITONES, -12.0)]),
        &[TimedEvent::On(0, 60, 1.0)],
    );
    run(&synth, &patch, FRAMES);
    idle(&synth, 20);
    let held = pitch_ratios(&synth, &[], 100, 0, 0);
    assert!(
        held.iter().all(|r| (r - 1.0).abs() < 1e-9),
        "the note is on pitch while held"
    );
    let ratios = pitch_ratios(&synth, &[TimedEvent::Off(0, 60)], frames_of(220.0), 0, 0);
    let near_end = chaos_osc::analysis::cents(ratios[frames_of(199.0)], 0.5);
    let half = chaos_osc::analysis::cents(ratios[frames_of(100.0)], 0.5f64.sqrt());
    assert!(near_end.abs() < 20.0, "near the end: {near_end:+.1} cents");
    assert!(half.abs() < 5.0, "halfway: {half:+.1} cents");
    let landed = chaos_osc::analysis::cents(ratios[frames_of(215.0)], 0.5);
    assert!(landed.abs() < 1.0, "landed: {landed:+.2} cents");
}

/// Every oscillator and every unison voice follows the fade together: their step ratios to the
/// note's hold at every frame of it (a stack's detune and FM stay harmonic).
#[test]
fn a_pitch_fade_moves_every_oscillator_and_unison_voice_together() {
    let synth = new_synth();
    let patch = pitch_patch(&[
        param(PARAM_PITCH_START_SEMITONES, 24.0),
        param(osc_wave(1), SINE_WAVE),
        param(osc_level(1), 0.5),
        param(osc_level(2), 0.5),
        param(PARAM_UNISON_VOICES, 3.0),
    ]);
    run(&synth, &patch, 1);
    let events = [TimedEvent::On(0, 60, 1.0)];
    let reference = pitch_ratios(&synth, &events, frames_of(60.0), 0, 0);
    assert!(reference[0] > 3.0, "the fade runs: {}", reference[0]);
    for (o, u) in [(1, 0), (2, 0), (2, 1), (2, 2)] {
        let synth = new_synth();
        run(&synth, &patch, 1);
        let got = pitch_ratios(&synth, &events, frames_of(60.0), o, u);
        let settled = got[got.len() - 1] / reference[reference.len() - 1];
        for (k, (g, r)) in got.iter().zip(&reference).enumerate() {
            assert!(
                (g / r / settled - 1.0).abs() < 1e-6,
                "osc {o} voice {u}, frame {k}"
            );
        }
    }
}

/// Mono restarts the Start fade on every note, Legato only on a detached one.
#[test]
fn mono_restarts_the_pitch_start_on_each_note_and_legato_only_on_a_detached_one() {
    for (mode, overlapped, restarts) in [
        (MONO, false, true),
        (MONO, true, true),
        (LEGATO, false, true),
        (LEGATO, true, false),
    ] {
        let synth = new_synth();
        let patch = with(
            sine_patch(mode, 0.0),
            &[
                param(osc_env(0, ENV_RELEASE), 2000.0),
                param(PARAM_PITCH_START_SEMITONES, 24.0),
                TimedEvent::On(0, 60, 1.0),
            ],
        );
        run(&synth, &patch, FRAMES);
        idle(&synth, 40);
        if !overlapped {
            run(&synth, &[TimedEvent::Off(0, 60)], FRAMES);
        }
        let ratios = pitch_ratios(&synth, &[TimedEvent::On(0, 64, 1.0)], 1, 0, 0);
        let restarted = ratios[0] > 3.0;
        assert_eq!(
            restarted, restarts,
            "mode {mode}, overlapped {overlapped}: {}",
            ratios[0]
        );
    }
}
