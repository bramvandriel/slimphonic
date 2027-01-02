use super::*;
use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::{waveforms, OscWave};
use chaos_osc::Kind;
use clap_test_host::{whole_and_split, EventList, TestPlugin, TimedEvent};

/// The Waveform value of chaos generator `kind` (its index in `Kind::ALL`).
fn chaos_wave(kind: usize) -> f64 {
    wave_value(OscWave::Chaos(Kind::ALL[kind]))
}

/// A created, activated, processing synth at 48 kHz.
pub(super) fn new_synth() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// Parameter `id` set to `value` at the first frame.
pub(super) fn param(id: usize, value: f64) -> TimedEvent {
    TimedEvent::Param(0, id as u32, value)
}

/// Envelope param `field` (`ENV_*`) of every oscillator set to `value`.
pub(super) fn env_all(field: usize, value: f64) -> [TimedEvent; NUM_OSC] {
    std::array::from_fn(|o| param(osc_env(o, field), value))
}

const NOISE_WAVE: f64 = wave_value(OscWave::Basic(BasicWave::Noise));

const FRAMES: usize = 256;

/// A patch using everything at once: three oscillators with unison, both
/// cross-mod slots, a resonant filter with keytracking and both fades,
/// vibrato, the Filter LFO, and the LFO -> Osc on every row.
fn busy_patch() -> Vec<TimedEvent> {
    let mut patch = vec![
        param(osc_level(1), 0.8),
        param(osc_level(2), 0.6),
        param(osc_wave(1), 2.0),
        param(osc_wave(2), 4.0),
        param(PARAM_UNISON_VOICES, 5.0),
        param(osc_coarse(2), 7.0),
        param(osc_fine(1), -12.0),
        param(mod_type(0), MOD_FM as f64),
        param(mod_amount(0), 0.4),
        param(mod_type(1), MOD_RM as f64),
        param(mod_amount(1), 0.7),
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_FILTER_CUTOFF, 1200.0),
        param(PARAM_FILTER_RESONANCE, 60.0),
        param(PARAM_FILTER_KEYTRACK, 50.0),
        param(PARAM_FILTER_FADE_IN_SEMITONES, 7.0),
        param(PARAM_FILTER_FADE_OUT_SEMITONES, -12.0),
        param(PARAM_VIBRATO_DEPTH, 20.0),
        param(PARAM_FILTER_LFO_DEPTH, 30.0),
        param(osc_freedom(0), 0.5),
        param(osc_freedom(1), 0.3),
        // The LFO -> Osc on every row, Free.
        param(PARAM_OSC_LFO_SHAPE, 3.0),
        param(PARAM_OSC_LFO_RATE, 6.0),
        param(PARAM_OSC_LFO_RETRIG, 0.0),
        param(osc_lfo_target(0), 1.0),
        param(osc_lfo_depth(0), 60.0),
        param(osc_lfo_target(1), 2.0),
        param(osc_lfo_depth(1), -80.0),
        param(osc_lfo_target(2), 3.0),
        param(osc_lfo_depth(2), 50.0),
        param(PARAM_OSC_LFO_JITTER, 0.8),
        param(PARAM_FILTER_CHAOS, 0.7),
    ];
    patch.extend(env_all(ENV_RELEASE, 20.0));
    patch
}

/// 120 blocks of the busy patch: notes on and off (past 16 voices, so
/// voices are stolen), every waveform and filter type in turn, pitch bend
/// and mod wheel moving.
fn busy_blocks() -> Vec<EventList> {
    (0..120u32)
        .map(|block| {
            let mut events = if block == 0 { busy_patch() } else { Vec::new() };
            if block % 3 == 0 {
                for n in 0..4 {
                    events.push(TimedEvent::On(
                        0,
                        40 + ((block + n * 5) % 40) as i16,
                        0.3 + 0.1 * n as f64,
                    ));
                }
            }
            if block % 5 == 0 {
                events.push(TimedEvent::Off(0, 40 + (block % 40) as i16));
            }
            if block % 10 == 0 {
                // Every waveform Osc 1 has, the chaos generators included.
                let wave = (block / 10) as f64 % (NOISE_WAVE + 1.0);
                events.push(param(osc_wave(0), wave));
                // Every filter type, the combs once and twice included.
                events.push(param(PARAM_FILTER_TYPE, (block / 10 % 8) as f64));
                events.push(param(PARAM_FILTER_MIX, (block * 7 % 101) as f64));
            }
            let bend = 8192 + ((block as i32 * 331) % 8000) - 4000;
            events.push(TimedEvent::Midi(
                0,
                0xE0,
                (bend & 0x7F) as u8,
                (bend >> 7) as u8,
            ));
            events.push(TimedEvent::Midi(0, 0xB0, 1, (block % 128) as u8));
            EventList::new(&events)
        })
        .collect()
}

fn render(blocks: &[EventList]) -> Vec<f32> {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let mut out = Vec::new();
    for events in blocks {
        assert_ne!(
            synth.process_events(None, &mut l, &mut r, events),
            CLAP_PROCESS_ERROR
        );
        out.extend_from_slice(&l);
        out.extend_from_slice(&r);
    }
    out
}

#[test]
fn every_choice_shows_a_name_not_a_number() {
    let text = |id: usize, value: f64| Shared::value_to_text(id as u32, value).unwrap();
    assert_eq!(text(osc_wave(0), SAW_WAVE), "Saw");
    assert_eq!(text(osc_wave(0), NOISE_WAVE), "Noise");
    assert_eq!(text(osc_wave(2), 4.0), "Saw-Block");
    assert_eq!(text(PARAM_FILTER_TYPE, FILTER_C1_TWICE as f64), "C1 x2");
    assert_eq!(text(PARAM_VOICE_MODE, 2.0), "Legato");
    assert_eq!(text(mod_type(1), MOD_RM as f64), "RM");
    assert_eq!(text(PARAM_OSC_LFO_DIVISION, 7.0), "1/4");
    assert_eq!(text(osc_lfo_target(2), 5.0), "Width");

    // The words follow the enums they name.
    assert_eq!(MOD_ROW_TARGET_LABELS.len(), lfo::OscTarget::MOD_ROW.len());
    assert_eq!(
        UNISON_ROW_TARGET_LABELS.len(),
        lfo::OscTarget::UNISON_ROW.len()
    );
    assert_eq!(LFO_SHAPE_LABELS.len(), lfo::LfoShape::OSC_ROW.len());
    assert_eq!(FILTER_TYPE_LABELS.len(), FILTER_BP_TWICE as usize + 1);

    // Every stepped parameter but the plain counts and semitones is a choice with a word per
    // value, and no word is a number.
    let mut plain = Vec::new();
    for (id, spec) in PARAM_SPECS.iter().enumerate() {
        if !spec.is_stepped() {
            continue;
        }
        if spec.labels().is_empty() {
            plain.push(spec.name.to_string());
            continue;
        }
        assert_eq!(spec.labels().len() as f64, spec.max + 1.0, "{}", spec.name);
        for (value, label) in spec.labels().iter().enumerate() {
            assert_eq!(text(id, value as f64), *label, "{}", spec.name);
            assert!(label.parse::<f64>().is_err(), "{}: {label}", spec.name);
        }
    }
    assert_eq!(
        plain,
        [
            "Osc 1 Coarse",
            "Osc 2 Coarse",
            "Osc 3 Coarse",
            "Osc 3 Unison Voices",
            "Filter Fade In Semitones",
            "Filter Fade Out Semitones",
            "Voices",
            "Pitch Start Semitones",
            "Pitch End Semitones",
        ]
    );
}

#[test]
fn a_fractional_filter_type_plays_the_choice_it_shows() {
    let note = |filter: f64| {
        let blocks: Vec<EventList> = (0..4)
            .map(|block| {
                let mut events = vec![param(PARAM_FILTER_CUTOFF, 900.0)];
                if block == 0 {
                    events.push(param(PARAM_FILTER_TYPE, filter));
                    events.push(TimedEvent::On(0, 57, 0.8));
                }
                EventList::new(&events)
            })
            .collect();
        render(&blocks)
    };
    // 3.6 is the C1 comb (4), not the band-pass (3) a truncation plays.
    assert_eq!(note(3.6), note(FILTER_C1 as f64));
    assert_ne!(note(3.6), note(3.0));

    let synth = new_synth();
    synth.flush_values(&[(PARAM_FILTER_TYPE as u32, 3.6)]);
    let shown = synth.get_value(PARAM_FILTER_TYPE as u32).unwrap();
    assert_eq!(shown, FILTER_C1 as f64);
    assert_eq!(
        Shared::value_to_text(PARAM_FILTER_TYPE as u32, shown).as_deref(),
        Some("C1")
    );
}

#[test]
fn a_note_sounds_then_releases_to_silence() {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::On(0, 60, 1.0)]),
    );
    assert!(l.iter().any(|s| s.abs() > 0.01), "the note sounds");
    synth.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::Off(0, 60)]),
    );
    // The default Release is 5 ms, under one block.
    for _ in 0..2 {
        synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
    }
    assert!(
        l.iter().chain(&r).all(|&s| s == 0.0),
        "silent after release"
    );
}

#[test]
fn the_busy_scenario_renders_finite_nonsilent_audio() {
    let out = render(&busy_blocks());
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(out.iter().any(|s| s.abs() > 0.01));
}

#[test]
fn param_defaults_come_from_the_table() {
    let synth = new_synth();
    for (id, spec) in PARAM_SPECS.iter().enumerate() {
        assert_eq!(synth.get_value(id as u32), Some(spec.default));
    }
}

/// Output Gain scales the finished mix by its dB once its slew has
/// settled: +12 against the default -9 is 21 dB louder.
#[test]
fn output_gain_scales_the_mix_by_its_db() {
    let patch = [param(osc_env(0, ENV_SUSTAIN), 1.0)];
    let (quiet, _) = hold_c3(&new_synth(), &patch, 40);
    let mut loud_patch = patch.to_vec();
    loud_patch.push(param(PARAM_OUTPUT_GAIN, 12.0));
    let (loud, _) = hold_c3(&new_synth(), &loud_patch, 40);
    let settled = 20 * FRAMES;
    let gain = power_db(&loud[settled..]) - power_db(&quiet[settled..]);
    assert!((gain - 21.0).abs() < 1e-3, "{gain} dB");
}

/// A jump of Output Gain from its bottom to its top under a held sine is
/// slewed: no sample moves further than the sine itself does at the new
/// gain (a step would, by about 40 times).
#[test]
fn an_output_gain_jump_does_not_step() {
    let synth = new_synth();
    let patch = [
        param(osc_wave(0), SINE_WAVE),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(PARAM_OUTPUT_GAIN, -24.0),
    ];
    let (l, _) = hold_c3(&synth, &patch, 20);
    let mut out = l;
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    for b in 0..20 {
        let events = if b == 0 {
            EventList::new(&[param(PARAM_OUTPUT_GAIN, 12.0).at(100)])
        } else {
            EventList::new(&[])
        };
        synth.process_events(None, &mut l, &mut r, &events);
        out.extend_from_slice(&l);
    }
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let steady = step(&out[out.len() - 4 * FRAMES..]);
    let jump = step(&out[19 * FRAMES..22 * FRAMES]);
    assert!(jump <= steady * 1.05, "{jump} against {steady}");
}

mod alloc_tests {
    use super::*;

    clap_test_host::standard_plugin_tests! {
        entry: &clap_entry, id: PLUGIN_ID, instrument: true,
        shared: Shared,
    }

    /// Every feature at once, including voice stealing and every event
    /// kind: `process` neither allocates nor frees.
    #[test]
    fn the_busy_scenario_neither_allocates_nor_frees() {
        let blocks = busy_blocks();
        let synth = new_synth();
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        synth.process_events(None, &mut l, &mut r, &blocks[0]);
        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        for events in &blocks[1..] {
            synth.process_events(None, &mut l, &mut r, events);
        }
        let allocs = alloc_counter::thread_alloc_count() - allocs;
        let frees = alloc_counter::thread_free_count() - frees;
        assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
    }
}

/// Every param survives `clap.state` through the real C ABI.
#[test]
fn the_state_round_trips_every_parameter() {
    let plugin = new_synth();
    let values: Vec<(u32, f64)> = plugin
        .params()
        .into_iter()
        .map(|(id, min, max)| {
            let value = min + (max - min) * ((id % 7) as f64 + 1.0) / 9.0;
            (
                id,
                if PARAM_SPECS[id as usize].is_stepped() {
                    value.round()
                } else {
                    value
                },
            )
        })
        .collect();
    plugin.flush_values(&values);
    let bytes = plugin.save().expect("save");
    let other = new_synth();
    assert!(other.load(&bytes));
    for (id, value) in values {
        let loaded = other.get_value(id).unwrap();
        assert!(
            (loaded - value).abs() < 1e-5 * value.abs().max(1.0),
            "param {id}: {loaded} != {value}"
        );
    }
}

#[test]
fn a_panic_in_process_returns_error_silences_and_poisons_the_instance() {
    use super::panic_tests::PANIC_IN_PROCESS;
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let note = EventList::new(&[TimedEvent::On(0, 60, 1.0)]);
    assert_eq!(
        synth.process_events(None, &mut l, &mut r, &note),
        CLAP_PROCESS_CONTINUE
    );

    PANIC_IN_PROCESS.with(|p| p.set(true));
    l.fill(1.0);
    r.fill(1.0);
    let status = synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
    PANIC_IN_PROCESS.with(|p| p.set(false));
    assert_eq!(status, CLAP_PROCESS_ERROR);
    assert!(l.iter().chain(&r).all(|&s| s == 0.0), "outputs silenced");

    l.fill(1.0);
    let status = synth.process_events(None, &mut l, &mut r, &note);
    assert_eq!(status, CLAP_PROCESS_ERROR, "poisoned from now on");
    assert!(l.iter().all(|&s| s == 0.0));
}

/// A note at frame 100 is silent before it and sounds from there on.
#[test]
fn a_note_starts_on_its_own_frame() {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::On(100, 60, 1.0)]),
    );
    assert!(
        l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
        "silent before frame 100"
    );
    assert!(
        l[100..].iter().any(|s| s.abs() > 0.001),
        "sounds from frame 100"
    );
}

/// The top key with every pitch source at its maximum (Step +24, Fine +100, both pitch bends
/// +48 semitones, the wheel up, the LFO's Fine at full depth, a stacked Osc 3 fed by FM) plays
/// past Nyquist on every waveform at several Chaos amounts: no panic, every sample finite.
/// (Before the ceiling, a saw-block at Chaos > 0 above about 7 kHz panicked a clamp.)
#[test]
fn the_top_key_at_every_pitch_maximum_renders_finite_on_every_waveform() {
    for wave in 0..waveforms(true).len() {
        for chaos in [0.0, 0.3, 1.0] {
            let synth = new_synth();
            let mut setup = vec![
                param(PARAM_UNISON_VOICES, 7.0),
                param(mod_type(0), MOD_FM as f64),
                param(mod_amount(0), 0.5),
                param(mod_type(1), MOD_FM as f64),
                param(mod_amount(1), 0.5),
                param(PARAM_PITCH_START_SEMITONES, 48.0),
                param(PARAM_PITCH_END_SEMITONES, 48.0),
                param(PARAM_OSC_LFO_RATE, 6.0),
                TimedEvent::Midi(0, 0xE0, 127, 127),
                TimedEvent::On(0, 127, 1.0),
            ];
            for o in 0..NUM_OSC {
                setup.extend([
                    param(osc_wave(o), wave as f64),
                    param(osc_level(o), 0.5),
                    param(osc_coarse(o), 24.0),
                    param(osc_fine(o), 100.0),
                    param(osc_freedom(o), chaos),
                    param(osc_lfo_target(o), 3.0),
                    param(osc_lfo_depth(o), 100.0),
                ]);
            }
            let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
            for block in 0..8 {
                let mut events = if block == 0 {
                    setup.clone()
                } else {
                    Vec::new()
                };
                if block == 4 {
                    events.push(TimedEvent::Off(0, 127));
                }
                let status = synth.process_events(None, &mut l, &mut r, &EventList::new(&events));
                assert_ne!(status, CLAP_PROCESS_ERROR, "waveform {wave}, chaos {chaos}");
                assert!(
                    l.iter().chain(&r).all(|s| s.is_finite()),
                    "waveform {wave}, chaos {chaos}, block {block}"
                );
            }
        }
    }
}

/// Above the pitch ceiling (0.45 of the sample rate) a higher Step changes nothing: key 127 at
/// Step +12 and +24 are both past it and render the same bits.
#[test]
fn a_pitch_above_the_ceiling_renders_as_the_ceiling() {
    let render_step = |step: f64| {
        let synth = new_synth();
        let events = [
            param(osc_level(1), 0.0),
            param(osc_level(2), 0.0),
            param(PARAM_FILTER_TYPE, 0.0),
            param(osc_coarse(0), step),
            TimedEvent::On(0, 127, 1.0),
        ];
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        synth.process_events(None, &mut l, &mut r, &EventList::new(&events));
        l
    };
    let (twelve, twenty_four) = (render_step(12.0), render_step(24.0));
    assert!(twelve.iter().any(|s| s.abs() > 0.001), "sounds");
    assert_eq!(twelve, twenty_four);
}

/// A release and a param change mid-block render exactly as if the block
/// had been split at their frames: the same audio, bit for bit.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    let setup = [
        param(PARAM_VIBRATO_DEPTH, 20.0),
        param(PARAM_DRIVE, 60.0),
        TimedEvent::On(0, 57, 0.8),
    ];
    let events = [
        param(osc_level(0), 0.3).at(70),
        param(PARAM_DRIVE, 20.0).at(130),
        TimedEvent::Off(190, 57),
    ];
    let (whole, split) = whole_and_split(new_synth, &setup, &events);
    assert_eq!(whole, split);
}

/// After a reset (the host's Stop), a note sounds exactly as on a fresh
/// instance: no leftover pitch bend, mod wheel, LFO position or voices.
#[test]
fn reset_returns_to_the_start_up_state() {
    let play = |synth: &TestPlugin| {
        // Params are settings a reset keeps: set every one `busy_blocks`
        // moves, so both instances start from the same patch.
        let mut events = busy_patch();
        events.push(param(osc_wave(0), PARAM_SPECS[osc_wave(0)].default));
        events.push(param(
            PARAM_FILTER_MIX,
            PARAM_SPECS[PARAM_FILTER_MIX].default,
        ));
        events.push(param(PARAM_DRIVE, 60.0));
        events.push(TimedEvent::On(0, 60, 0.9));
        let mut blocks = vec![EventList::new(&events)];
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut out = Vec::new();
        for events in &blocks {
            synth.process_events(None, &mut l, &mut r, events);
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        out
    };
    let fresh = play(&new_synth());

    let used = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    // A raised Drive: the smoother and the voices' clip histories are state a reset restores.
    used.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[param(PARAM_DRIVE, 60.0)]),
    );
    for events in busy_blocks().iter().take(37) {
        used.process_events(None, &mut l, &mut r, events);
    }
    used.reset();
    assert_eq!(play(&used), fresh);
}

/// With the fades at 0 semitones a note renders exactly as with fade
/// times of 0 (no sweep either way).
#[test]
fn zero_fade_semitones_render_like_no_fade_at_all() {
    let run = |fade_ms: f64| {
        let mut blocks = vec![EventList::new(&env_all(ENV_RELEASE, 200.0))];
        blocks.push(EventList::new(&[
            param(PARAM_FILTER_TYPE, 1.0),
            param(PARAM_FILTER_CUTOFF, 1500.0),
            param(PARAM_FILTER_FADE_IN_TIME, fade_ms),
            param(PARAM_FILTER_FADE_OUT_TIME, fade_ms),
            TimedEvent::On(0, 60, 0.8),
        ]));
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        blocks.push(EventList::new(&[TimedEvent::Off(0, 60)]));
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        render(&blocks)
    };
    let (a, b) = (run(0.0), run(700.0));
    assert!(a.iter().any(|v| v.abs() > 0.01));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

/// The block a fade scenario releases its note on: about 300 ms in.
const FADE_OFF_BLOCK: usize = 56;

/// A C4 held from block 0 under `patch`, released on `FADE_OFF_BLOCK`,
/// with `changes` sent at their block, rendered for 150 blocks.
fn fade_scenario(patch: &[TimedEvent], changes: &[(usize, TimedEvent)]) -> Vec<f32> {
    let blocks: Vec<EventList> = (0..150)
        .map(|b| {
            let mut events: Vec<TimedEvent> = if b == 0 { patch.to_vec() } else { Vec::new() };
            events.extend(changes.iter().filter(|c| c.0 == b).map(|c| c.1));
            if b == 0 {
                events.extend(env_all(ENV_RELEASE, 200.0));
                events.push(TimedEvent::On(0, 60, 0.8));
            }
            if b == FADE_OFF_BLOCK {
                events.push(TimedEvent::Off(0, 60));
            }
            EventList::new(&events)
        })
        .collect();
    render(&blocks)
}

fn assert_bit_identical(a: &[f32], b: &[f32], what: &str) {
    assert!(a.iter().any(|v| v.abs() > 0.01), "{what}: silent");
    let differing = a
        .iter()
        .zip(b)
        .filter(|(x, y)| x.to_bits() != y.to_bits())
        .count();
    assert_eq!(differing, 0, "{what}: samples differ");
}

/// A Fade Out of 0 semitones leaves an unfinished Fade In alone: the note
/// renders bit for bit the same whatever the Fade Out time (it used to
/// cut the Fade In short and head back to the cutoff over that time).
#[test]
fn a_zero_fade_out_lets_an_unfinished_fade_in_carry_on() {
    for filter_type in [1.0, 2.0, 3.0] {
        let run = |fade_out_ms: f64, fade_out_st: f64| {
            fade_scenario(
                &[
                    param(PARAM_FILTER_TYPE, filter_type),
                    param(PARAM_FILTER_CUTOFF, 800.0),
                    param(PARAM_FILTER_FADE_IN_SEMITONES, 24.0),
                    param(PARAM_FILTER_FADE_IN_TIME, 1500.0),
                    param(PARAM_FILTER_FADE_OUT_SEMITONES, fade_out_st),
                    param(PARAM_FILTER_FADE_OUT_TIME, fade_out_ms),
                ],
                &[],
            )
        };
        let base = run(0.0, 0.0);
        assert_bit_identical(&base, &run(2000.0, 0.0), &format!("type {filter_type}"));
        assert_ne!(base, run(2000.0, -12.0), "a nonzero Fade Out still sweeps");
    }
}

/// With both fades at 0 semitones the fade times change nothing, even
/// with the Cutoff moving during the Fade In and the release, keytrack
/// and the LFO on the filter (the fade used to glide from the old cutoff).
#[test]
fn zero_fades_follow_a_moving_cutoff_exactly() {
    for filter_type in [1.0, 2.0, 3.0] {
        let run = |fade_ms: f64| {
            fade_scenario(
                &[
                    param(PARAM_FILTER_TYPE, filter_type),
                    param(PARAM_FILTER_CUTOFF, 1500.0),
                    param(PARAM_FILTER_KEYTRACK, 60.0),
                    param(PARAM_FILTER_LFO_DEPTH, 50.0),
                    param(PARAM_FILTER_LFO_RATE, 3.0),
                    param(PARAM_FILTER_FADE_IN_TIME, fade_ms),
                    param(PARAM_FILTER_FADE_OUT_TIME, fade_ms),
                ],
                &[
                    (10, param(PARAM_FILTER_CUTOFF, 400.0)),
                    (30, param(PARAM_FILTER_CUTOFF, 3000.0)),
                    (70, param(PARAM_FILTER_CUTOFF, 600.0)),
                ],
            )
        };
        assert_bit_identical(&run(0.0), &run(1500.0), &format!("type {filter_type}"));
    }
}

/// On a comb the fades move the wet share; a Fade Out of 0 leaves an
/// unfinished Fade In alone there too.
#[test]
fn a_zero_fade_out_lets_a_comb_s_fade_in_carry_on() {
    for filter_type in [FILTER_C1, FILTER_C2] {
        let run = |fade_out_ms: f64| {
            fade_scenario(
                &[
                    param(PARAM_FILTER_TYPE, filter_type as f64),
                    param(PARAM_FILTER_RESONANCE, 60.0),
                    param(PARAM_FILTER_FADE_IN_SEMITONES, -48.0),
                    param(PARAM_FILTER_FADE_IN_TIME, 1500.0),
                    param(PARAM_FILTER_FADE_OUT_TIME, fade_out_ms),
                ],
                &[],
            )
        };
        assert_bit_identical(&run(0.0), &run(2000.0), &format!("type {filter_type}"));
    }
}

/// On a comb with both fades at 0 semitones the times change nothing,
/// with the Filter Mix moving during the note and the release.
#[test]
fn zero_comb_fades_follow_a_moving_filter_mix_exactly() {
    for filter_type in [FILTER_C1, FILTER_C2_TWICE] {
        let run = |fade_ms: f64| {
            fade_scenario(
                &[
                    param(PARAM_FILTER_TYPE, filter_type as f64),
                    param(PARAM_FILTER_RESONANCE, 60.0),
                    param(PARAM_FILTER_MIX, 70.0),
                    param(PARAM_FILTER_FADE_IN_TIME, fade_ms),
                    param(PARAM_FILTER_FADE_OUT_TIME, fade_ms),
                ],
                &[
                    (10, param(PARAM_FILTER_MIX, 30.0)),
                    (70, param(PARAM_FILTER_MIX, 90.0)),
                ],
            )
        };
        assert_bit_identical(&run(0.0), &run(2000.0), &format!("type {filter_type}"));
    }
}

/// Unison: Osc 3 alone, a saw at C3, `voices` deep, plus `extra`.
fn unison_patch(voices: f64, extra: &[TimedEvent]) -> Vec<TimedEvent> {
    let mut patch = vec![
        param(osc_level(0), 0.0),
        param(osc_level(2), 1.0),
        param(PARAM_UNISON_VOICES, voices),
        param(osc_env(2, ENV_SUSTAIN), 1.0),
    ];
    patch.extend_from_slice(extra);
    patch
}

/// `blocks` of a C3 held from the first, on `synth`, as (left, right).
pub(super) fn hold_c3(
    synth: &TestPlugin,
    patch: &[TimedEvent],
    blocks: usize,
) -> (Vec<f32>, Vec<f32>) {
    let mut first = patch.to_vec();
    first.push(TimedEvent::On(0, 48, 1.0));
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let events = EventList::new(if b == 0 { &first } else { &[] });
        synth.process_events(None, &mut l, &mut r, &events);
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

/// The mod wheel adds up to 25 points to both routes' Amounts, never past 100 % (a Mod amount
/// row on top included); at the bottom the knob plays alone.
#[test]
fn the_mod_wheel_adds_to_both_mod_amounts() {
    let mod_amount_row = crate::lfo::OscTarget::MOD_ROW
        .iter()
        .position(|t| *t == crate::lfo::OscTarget::ModAmount)
        .unwrap() as f64;
    for slot in 0..2 {
        let render = |knob: f64, wheel: u8, row_depth: f64| {
            let patch = [
                param(osc_level(slot + 1), 1.0),
                param(mod_type(slot), MOD_FM as f64),
                param(mod_amount(slot), knob),
                param(osc_lfo_target(slot), mod_amount_row),
                param(osc_lfo_depth(slot), row_depth),
                param(PARAM_OSC_LFO_RATE, 10.0),
                TimedEvent::Midi(0, 0xB0, 1, wheel),
            ];
            hold_c3(&new_synth(), &patch, 20).0
        };
        let knob = render(0.5, 0, 0.0);
        let full = render(0.5, 127, 0.0);
        assert!(knob != full, "slot {slot}: the wheel is heard");
        assert_bit_identical(&full, &render(0.75, 0, 0.0), "full wheel is 25 points");
        let top = render(1.0, 0, 0.0);
        assert_bit_identical(&render(0.9, 127, 0.0), &top, "it stops at 100 %");
        assert_bit_identical(&render(0.75, 127, 100.0), &top, "with a row on top too");
        assert_bit_identical(
            &render(0.5, 127, -100.0),
            &render(0.75, 0, -100.0),
            "a row moves from the wheeled Amount",
        );
    }
}

fn power_db(x: &[f32]) -> f64 {
    let e: f64 = x.iter().map(|&v| v as f64 * v as f64).sum();
    10.0 * (e / x.len() as f64).log10()
}

/// A stack's voices start at random phases, new ones on every note, so
/// it neither starts as one loud in-phase saw (+11 dB for 5 voices, as it
/// did) nor sweeps the same way each time; a fresh instance replays the
/// same draws.
#[test]
fn unison_voices_start_at_new_random_phases_on_every_note() {
    let patch = unison_patch(5.0, &[]);
    let synth = new_synth();
    let (first, _) = hold_c3(&synth, &patch, 20);
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::Off(0, 48)]),
    );
    for _ in 0..100 {
        synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
    }
    let (second, _) = hold_c3(&synth, &patch, 20);
    assert_ne!(first, second, "each note draws its own phases");
    assert_eq!(hold_c3(&new_synth(), &patch, 20).0, first, "deterministic");

    // No in-phase onset: the first 30 ms are no louder than the rest.
    let (l, r) = hold_c3(&new_synth(), &patch, 400);
    let mid: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) * 0.5).collect();
    let onset = power_db(&mid[480..1440]);
    let steady = power_db(&mid[24_000..]);
    assert!(
        onset - steady < 4.0,
        "onset {onset:.1} dB vs steady {steady:.1} dB"
    );
}

/// With random phases the voices add in power, so 1/sqrt(n) holds the
/// stereo power steady whatever the voice count.
#[test]
fn unison_power_is_steady_across_voice_counts() {
    let power = |voices: f64| {
        let (l, r) = hold_c3(&new_synth(), &unison_patch(voices, &[]), 400);
        let both: Vec<f32> = l[24_000..].iter().chain(&r[24_000..]).copied().collect();
        power_db(&both)
    };
    let one = power(1.0);
    for voices in [2.0, 3.0, 5.0, 7.0] {
        let p = power(voices);
        assert!(
            (p - one).abs() < 1.0,
            "{voices} voices: {p:.2} dB vs {one:.2} dB"
        );
    }
}

/// Every unison voice of a modulated stack carries its own modulator,
/// detuned with it, so FM leaves each voice harmonic: hardly any energy
/// lands between the harmonics (`diag_cross_mod_unison` measures more).
#[test]
fn a_modulated_stack_stays_harmonic() {
    let between_db = |amount: f64| {
        let extra = [
            param(PARAM_UNISON_DETUNE, 7.0),
            param(osc_wave(1), SINE_WAVE),
            param(mod_type(1), MOD_FM as f64),
            param(mod_amount(1), amount),
        ];
        let (l, r) = hold_c3(&new_synth(), &unison_patch(5.0, &extra), 450);
        let n = 1 << 16;
        let mid: Vec<f32> = l[24_000..24_000 + n]
            .iter()
            .zip(&r[24_000..])
            .map(|(a, b)| (a + b) * 0.5)
            .collect();
        let window = fft::hann_window(n);
        let p = fft::power_spectrum_with_twiddles(&mid, &window, &fft::precompute_twiddles(n));
        let bin_hz = 48_000.0 / n as f64;
        let fund = 440.0 * 2f64.powf((48.0 - 69.0) / 12.0);
        let band = |lo: f64, hi: f64| -> f64 {
            p[(lo / bin_hz) as usize..=(hi / bin_hz) as usize]
                .iter()
                .map(|&v| v as f64)
                .sum()
        };
        let between: f64 = (0..30)
            .map(|h| band(fund * (h as f64 + 0.3), fund * (h as f64 + 0.7)))
            .sum();
        10.0 * (between / band(20.0, 20_000.0)).log10()
    };
    // About -88 dB unmodulated and -82 dB modulated; the undetuned
    // modulator made it about -30 dB.
    let (plain, modulated) = (between_db(0.0), between_db(0.05));
    assert!(
        modulated < -70.0,
        "FM put {modulated:.1} dB between the harmonics (unmodulated {plain:.1} dB)"
    );
}

/// Noise's Freedom is its slope in the synth too: four octaves from 300
/// Hz to 4.8 kHz fall about 0, 12 and 24 dB at Freedom 0, 0.5 and 1
/// (white, pink, brown), and all three sound equally loud: their
/// K-weighted levels (ITU-R BS.1770, `chaos_osc::loudness`) within 1 dB.
/// (Freedom 0 being the old white noise bit for bit is `chaos_osc`'s test.)
#[test]
fn noise_freedom_slopes_the_noise_in_the_synth_at_one_loudness() {
    let play = |freedom: f64| {
        let patch = [
            param(osc_wave(0), NOISE_WAVE),
            param(osc_freedom(0), freedom),
            param(osc_env(0, ENV_SUSTAIN), 1.0),
        ];
        let (l, r) = hold_c3(&new_synth(), &patch, 200);
        assert_eq!(l, r, "Osc 1 at the centre is mono");
        l[9600..].to_vec()
    };
    const N: usize = 4096;
    let twiddles = fft::precompute_twiddles(N);
    let window = fft::hann_window(N);
    let band_density_db = |x: &[f32], lo: f64, hi: f64| {
        let bin_hz = 48_000.0 / N as f64;
        let (a, b) = (
            (lo / bin_hz).ceil() as usize,
            (hi / bin_hz).floor() as usize,
        );
        let mut sum = 0.0;
        for seg in x.windows(N).step_by(N / 2) {
            let p = fft::power_spectrum_with_twiddles(seg, &window, &twiddles);
            sum += p[a..=b].iter().map(|&v| v as f64).sum::<f64>();
        }
        10.0 * (sum / (b + 1 - a) as f64).log10()
    };
    let k = chaos_osc::loudness::KWeighting::new(48_000.0);
    let white = play(0.0);
    let mut report = String::new();
    let mut failed = false;
    for (freedom, want_drop) in [(0.0, 0.0), (0.5, -12.0), (1.0, -24.0)] {
        let x = play(freedom);
        let drop = band_density_db(&x, 4000.0, 5657.0) - band_density_db(&x, 250.0, 354.0);
        let loudness = k.level_db(&x) - k.level_db(&white);
        let rms = power_db(&x) - power_db(&white);
        report += &format!(
            "Freedom {freedom}: {drop:+.1} dB over 4 octaves, K-weighted {loudness:+.2} dB, \
             RMS {rms:+.2} dB\n"
        );
        failed |= (drop - want_drop).abs() > 1.5 || loudness.abs() > 1.0;
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// Osc 1 alone on chaos generator `kind` (its index in `Kind::ALL`), at
/// `freedom`.
fn chaos_patch(kind: usize, freedom: f64) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), chaos_wave(kind)),
        param(osc_freedom(0), freedom),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
    ]
}

/// The Waveform params index `chaos_osc::waveform::WAVEFORMS`: Osc 1 and
/// 2 the whole list (Bram's order: sine, triangle, block, saw, saw-block,
/// Rössler, Duffing, Hénon, noise), Osc 3 the basic five;
/// every value plays its entry, a value past the end the last one.
#[test]
fn the_waveforms_are_the_shared_list_and_osc_3_has_five() {
    for o in 0..NUM_OSC {
        let list = waveforms(o != UNISON_OSC);
        assert_eq!(PARAM_SPECS[osc_wave(o)].max, (list.len() - 1) as f64);
        assert_eq!(PARAM_SPECS[osc_wave(o)].default, SAW_WAVE);
        for (v, w) in list.iter().enumerate() {
            assert_eq!(osc_waveform(o, v as f64), w.wave);
        }
        let last = list[list.len() - 1].wave;
        assert_eq!(osc_waveform(o, list.len() as f64 + 3.0), last);
    }
    assert_eq!(waveforms(true).len(), 9);
    assert!(waveforms(true)
        .iter()
        .all(|w| w.name != "Lorenz" && w.name != "Logistic"));
    assert_eq!(osc_waveform(0, 6.0), OscWave::Chaos(Kind::Duffing));
    assert_eq!(osc_waveform(1, 8.0), OscWave::Basic(BasicWave::Noise));
    assert_eq!(osc_waveform(2, 8.0), OscWave::Basic(BasicWave::SawBlock));
    assert_eq!(SINE_WAVE, 0.0);
    assert_eq!(SAW_WAVE, 3.0);
    let names: Vec<&str> = PARAM_SPECS.iter().map(|s| s.name).collect();
    assert!(names
        .iter()
        .all(|n| !n.starts_with("Osc 1 Unison") && !n.starts_with("Osc 2 Unison")));
    assert!(names.contains(&"Osc 3 Unison Voices"));
}

/// Every chaos generator sounds, stays finite and bounded, is stereo (X
/// and Y differ) and follows the note: at Freedom 0 an A3 has its
/// fundamental at 220 Hz, an octave above the A2.
#[test]
fn every_chaos_generator_plays_tuned_and_stereo() {
    for kind in 0..Kind::ALL.len() {
        let (l, r) = hold_c3(&new_synth(), &chaos_patch(kind, 0.0), 80);
        assert!(l.iter().chain(&r).all(|s| s.is_finite() && s.abs() < 2.0));
        assert!(power_db(&l[4800..]) > -30.0, "{:?} sounds", Kind::ALL[kind]);
        assert!(l != r, "{:?} is stereo", Kind::ALL[kind]);
        let mid: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let (period, corr) =
            chaos_osc::analysis::measure_period(&mid[9600..], 48_000.0 / 130.81, 8);
        let cents = chaos_osc::analysis::cents(48_000.0 / period, 130.8128);
        assert!(
            cents.abs() < 5.0 && corr > 0.3,
            "{:?}: {cents:+.2} cents, r {corr:.2}",
            Kind::ALL[kind]
        );
    }
}

/// A chaos note at frame 100 is silent before it and sounds from there on.
#[test]
fn a_chaos_note_starts_on_its_own_frame() {
    for kind in 0..Kind::ALL.len() {
        let synth = new_synth();
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        synth.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&chaos_patch(kind, 0.4)),
        );
        synth.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::On(100, 60, 1.0)]),
        );
        assert!(l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0));
        assert!(
            l[100..].iter().chain(&r[100..]).any(|s| s.abs() > 0.0001),
            "{:?} sounds from frame 100",
            Kind::ALL[kind]
        );
    }
}

/// A chaos voice's release, a Freedom change and a waveform change
/// mid-block render exactly as if the block had been split at their frames.
#[test]
fn mid_block_chaos_events_match_a_block_split_at_their_frames() {
    let mut setup = chaos_patch(0, 0.0);
    setup.extend([
        param(osc_level(1), 0.7),
        param(osc_wave(1), chaos_wave(2)),
        param(mod_type(0), MOD_FM as f64),
        param(mod_amount(0), 0.3),
        TimedEvent::On(0, 57, 0.8),
    ]);
    let events = [
        param(osc_freedom(0), 0.7).at(40),
        param(osc_wave(1), chaos_wave(1)).at(110),
        TimedEvent::Off(170, 57),
    ];
    let (whole, split) = whole_and_split(new_synth, &setup, &events);
    assert_eq!(whole, split);
}

/// After a reset, a chaos patch sounds exactly as on a fresh instance: the
/// generators reseed from the start.
#[test]
fn reset_returns_chaos_to_the_start_up_state() {
    let play = |synth: &TestPlugin| {
        let mut events = chaos_patch(1, 0.5);
        events.extend([
            param(osc_level(1), 0.5),
            param(osc_wave(1), chaos_wave(2)),
            TimedEvent::On(0, 60, 0.9),
            TimedEvent::On(0, 64, 0.9),
        ]);
        let mut blocks = vec![EventList::new(&events)];
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut out = Vec::new();
        for events in &blocks {
            synth.process_events(None, &mut l, &mut r, events);
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        out
    };
    let fresh = play(&new_synth());
    let used = new_synth();
    play(&used);
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    used.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::Off(0, 60), TimedEvent::Off(0, 64)]),
    );
    used.reset();
    assert_eq!(play(&used), fresh);
}

/// Chaos into a stacked Osc 3, every cross-mod type: finite, and no
/// allocation in `process`.
#[test]
fn chaos_cross_mod_into_a_stack_is_finite_and_allocation_free() {
    for kind in [MOD_FM, MOD_AM, MOD_RM] {
        let mut patch = chaos_patch(2, 0.2);
        patch.extend([
            param(osc_level(0), 0.0),
            param(osc_level(2), 1.0),
            param(PARAM_UNISON_VOICES, 5.0),
            param(mod_type(0), MOD_FM as f64),
            param(mod_amount(0), 0.5),
            param(osc_wave(1), chaos_wave(2)),
            param(mod_type(1), kind as f64),
            param(mod_amount(1), 0.6),
        ]);
        let synth = new_synth();
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut first = patch.clone();
        first.push(TimedEvent::On(0, 48, 1.0));
        synth.process_events(None, &mut l, &mut r, &EventList::new(&first));
        let empty = EventList::new(&[]);
        let allocs = alloc_counter::thread_alloc_count();
        for _ in 0..40 {
            synth.process_events(None, &mut l, &mut r, &empty);
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs);
        assert!(power_db(&l) > -40.0);
    }
}

/// Every note of a chaos generator starts somewhere else on its attractor
/// (Bram: some randomization per note), the same key struck twice included,
/// while a fresh instance replays the same notes bit for bit.
#[test]
fn chaos_notes_start_somewhere_new_each_time() {
    let play = |kind: usize| {
        let synth = new_synth();
        let mut patch = chaos_patch(kind, 0.0);
        patch.extend(env_all(ENV_RELEASE, 1.0));
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        synth.process_events(None, &mut l, &mut r, &EventList::new(&patch));
        let mut openings = Vec::new();
        for _ in 0..3 {
            synth.process_events(
                None,
                &mut l,
                &mut r,
                &EventList::new(&[TimedEvent::On(0, 57, 1.0)]),
            );
            openings.push(l.clone());
            synth.process_events(
                None,
                &mut l,
                &mut r,
                &EventList::new(&[TimedEvent::Off(0, 57)]),
            );
            for _ in 0..8 {
                synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
            }
            assert!(l.iter().all(|&s| s == 0.0), "the note has ended");
        }
        openings
    };
    for kind in 0..Kind::ALL.len() {
        let openings = play(kind);
        assert!(
            openings[0] != openings[1] && openings[1] != openings[2] && openings[0] != openings[2],
            "{:?}: each note starts afresh",
            Kind::ALL[kind]
        );
        assert_eq!(openings, play(kind), "{:?} replays", Kind::ALL[kind]);
    }
}

/// A 16-note chord on Osc 1 and 2, for every chaos generator: the note-on
/// block, which starts 32 generators, costs what a later block does: each
/// start is a copy of a stored point on the attractor, about 0.1 µs
/// (measured 0.98x a later block; Duffing's per-note settle made it 1.5x).
/// Calibration is `activate`'s (before the first `process`), never the
/// note-on block's: the first Duffing chord used to take 15-22 ms there, ten
/// blocks' worth. Timing, so the best ratio of a few fresh instances, with a
/// margin.
#[test]
fn a_chaos_chord_note_on_block_costs_about_a_later_block() {
    use std::time::{Duration, Instant};
    let chord: Vec<TimedEvent> = (0..16)
        .map(|i| TimedEvent::On(0, 48 + 2 * i, 0.8))
        .collect();
    let chord = EventList::new(&chord);
    let empty = EventList::new(&[]);
    let mut report = String::new();
    let mut failed = false;
    for kind in 0..Kind::ALL.len() {
        let mut patch = chaos_patch(kind, 0.5);
        patch.extend([
            param(osc_wave(1), chaos_wave(kind)),
            param(osc_freedom(1), 0.5),
            param(osc_level(1), 0.7),
            // Every note its own voice, none stolen.
            param(PARAM_VOICES, MAX_VOICES as f64),
        ]);
        let setup = EventList::new(&patch);
        let (mut best, mut at_best) = (f64::MAX, (0.0, 0.0));
        for _ in 0..5 {
            let synth = new_synth();
            let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
            synth.process_events(None, &mut l, &mut r, &setup);
            let start = Instant::now();
            synth.process_events(None, &mut l, &mut r, &chord);
            let note_on = start.elapsed();
            let mut later: Vec<Duration> = (0..9)
                .map(|_| {
                    let start = Instant::now();
                    synth.process_events(None, &mut l, &mut r, &empty);
                    start.elapsed()
                })
                .collect();
            later.sort();
            let (on, typical) = (note_on.as_secs_f64(), later[4].as_secs_f64());
            if on / typical < best {
                (best, at_best) = (on / typical, (on * 1e6, typical * 1e6));
            }
        }
        report += &format!(
            "{:?}: note-on block {best:.2}x a later one ({:.0} against {:.0} µs)\n",
            Kind::ALL[kind],
            at_best.0,
            at_best.1
        );
        failed |= best > 1.25;
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// Osc 2 alone on chaos generator `kind` at Freedom 0, frequency-modulated
/// at `amount` by a silent Osc 1 playing `modulator` at `skew`.
pub(super) fn chaos_under_fm(
    kind: usize,
    amount: f64,
    modulator: BasicWave,
    skew: f64,
) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), wave_value(OscWave::Basic(modulator))),
        param(osc_freedom(0), skew),
        param(osc_level(0), 0.0),
        param(osc_wave(1), chaos_wave(kind)),
        param(osc_freedom(1), 0.0),
        param(osc_level(1), 1.0),
        param(osc_level(2), 0.0),
        param(mod_type(0), MOD_FM as f64),
        param(mod_amount(0), amount),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(osc_env(1, ENV_SUSTAIN), 1.0),
    ]
}

/// FM into a chaos target is pitch-neutral (Bram): the bend is divided by
/// its own mean, so the average pitch stays on the note at any Amount. An
/// uncorrected 2^(c·m) averaged sharp: for a sine at the note, I0(c·ln 2),
/// +8 cents at Amount 0.1, +33 at 0.2, +200 at 0.5. Every generator, a sine
/// modulator at 0.1, 0.2 and 0.5, and a saw and a skewed sine (whose
/// means a sine's correction doesn't fit, the skewed one with DC) at 0.5:
/// the mid's pitch within ±5 cents of the note.
#[test]
fn fm_into_a_chaos_target_keeps_the_note_s_pitch() {
    let c3 = 130.8128;
    let mut report = String::new();
    let mut failed = false;
    let cases = [
        (0.1, BasicWave::Sine, 0.0),
        (0.2, BasicWave::Sine, 0.0),
        (0.5, BasicWave::Sine, 0.0),
        (0.5, BasicWave::Saw, 0.0),
        (0.5, BasicWave::Sine, 0.6),
    ];
    for kind in 0..Kind::ALL.len() {
        for (amount, modulator, skew) in cases {
            let patch = chaos_under_fm(kind, amount, modulator, skew);
            let (l, r) = hold_c3(&new_synth(), &patch, 200);
            let mid: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
            let (period, corr) =
                chaos_osc::analysis::measure_period(&mid[9600..], 48_000.0 / c3, 8);
            let off = chaos_osc::analysis::cents(48_000.0 / period, c3);
            report += &format!(
                "{:?}, {modulator:?} skew {skew} at Amount {amount}: {off:+.2} cents, r {corr:.2}\n",
                Kind::ALL[kind],
            );
            failed |= off.abs() > 5.0 || corr < 0.3;
        }
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// The sine correction is exact: I0 is the cycle mean of e^(x·sin θ).
#[test]
fn the_sine_correction_is_the_cycle_mean_of_the_bend() {
    for x in [0.0, 0.1, 0.7, 1.4] {
        let n = 4096;
        let mean = (0..n)
            .map(|i| (x * (std::f64::consts::TAU * i as f64 / n as f64).sin()).exp())
            .sum::<f64>()
            / n as f64;
        assert!((render::bessel_i0(x) - mean).abs() < 1e-12, "x {x}");
    }
}

/// A non-finite parameter value (only host arithmetic can make one) is
/// dropped in `process` as in `flush`: a NaN Freedom sent to a sounding
/// chaos voice changes nothing, bit for bit, and never latches NaN.
#[test]
fn a_non_finite_param_value_is_dropped() {
    for bad in [f64::NAN, f64::INFINITY] {
        let clean = new_synth();
        let sent = new_synth();
        let mut patch = chaos_patch(2, 0.3); // Hénon
        patch.push(TimedEvent::On(0, 48, 1.0));
        let (mut a, mut b) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let (mut c, mut d) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        clean.process_events(None, &mut a, &mut b, &EventList::new(&patch));
        sent.process_events(None, &mut c, &mut d, &EventList::new(&patch));
        let poison = EventList::new(&[
            param(osc_freedom(0), bad).at(10),
            param(PARAM_FILTER_CUTOFF, bad).at(20),
        ]);
        let empty = EventList::new(&[]);
        for block in 0..20 {
            clean.process_events(None, &mut a, &mut b, &empty);
            let events = if block == 3 { &poison } else { &empty };
            sent.process_events(None, &mut c, &mut d, events);
            assert_eq!((&a, &b), (&c, &d), "{bad} in block {block}");
            assert!(c.iter().chain(&d).all(|s| s.is_finite()));
        }
    }
}

/// Idle, the synth tells the host it may sleep: `SLEEP` while no voice
/// sounds, `CONTINUE` from a note-on until its release has ended.
#[test]
fn it_sleeps_only_while_every_voice_is_idle() {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let none = EventList::new(&env_all(ENV_RELEASE, 200.0));
    assert_eq!(
        synth.process_events(None, &mut l, &mut r, &none),
        CLAP_PROCESS_SLEEP
    );
    let on = EventList::new(&[TimedEvent::On(0, 60, 1.0)]);
    assert_eq!(
        synth.process_events(None, &mut l, &mut r, &on),
        CLAP_PROCESS_CONTINUE
    );
    let off = EventList::new(&[TimedEvent::Off(0, 60)]);
    assert_eq!(
        synth.process_events(None, &mut l, &mut r, &off),
        CLAP_PROCESS_CONTINUE
    );
    let mut status = CLAP_PROCESS_CONTINUE;
    let mut blocks = 0;
    while status == CLAP_PROCESS_CONTINUE && blocks < 10_000 {
        status = synth.process_events(None, &mut l, &mut r, &none);
        blocks += 1;
    }
    assert_eq!(status, CLAP_PROCESS_SLEEP, "asleep once released");
    // What the host would render next, had it not slept: silence.
    assert_eq!(
        synth.process_events(None, &mut l, &mut r, &none),
        CLAP_PROCESS_SLEEP
    );
    assert!(l.iter().chain(&r).all(|&s| s == 0.0), "and silent");
}

/// Vibrato and the Filter LFO run on while the host lets the synth sleep:
/// a note after a gap in `steady_time` sounds as it does after the same
/// time processed.
#[test]
fn the_lfos_catch_up_on_the_time_they_slept() {
    let patch = EventList::new(&[
        param(PARAM_VIBRATO_RATE, 3.7),
        param(PARAM_VIBRATO_DEPTH, 40.0),
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_FILTER_CUTOFF, 900.0),
        param(PARAM_FILTER_LFO_RATE, 2.3),
        param(PARAM_FILTER_LFO_DEPTH, 60.0),
    ]);
    let none = EventList::new(&[]);
    let note = EventList::new(&[TimedEvent::On(0, 57, 0.8)]);
    let awake = new_synth();
    let sleeper = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    for synth in [&awake, &sleeper] {
        synth.set_steady_time(0);
        synth.process_events(None, &mut l, &mut r, &patch);
    }
    // 37 blocks the one renders and the other sleeps through.
    for block in 1..=37 {
        awake.set_steady_time((block * FRAMES) as i64);
        awake.process_events(None, &mut l, &mut r, &none);
    }
    let at = (38 * FRAMES) as i64;
    let (mut l2, mut r2) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    for block in 0..20 {
        let events = if block == 0 { &note } else { &none };
        let t = at + (block * FRAMES) as i64;
        awake.set_steady_time(t);
        sleeper.set_steady_time(t);
        awake.process_events(None, &mut l, &mut r, events);
        sleeper.process_events(None, &mut l2, &mut r2, events);
        for (a, b) in l.iter().chain(&r).zip(l2.iter().chain(&r2)) {
            assert!((a - b).abs() < 1e-4, "block {block}: {a} against {b}");
        }
    }
    assert!(l.iter().any(|s| s.abs() > 0.01), "the note sounds");
}

/// Voices still sounding (not idle) after the events of one block.
fn sounding_keys_after(synth: &TestPlugin, events: &[TimedEvent]) -> Vec<u8> {
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process_events(None, &mut l, &mut r, &EventList::new(events));
    let audio = unsafe { Plugin::audio_of(synth.ptr()) };
    let mut keys: Vec<u8> = audio
        .voices
        .iter()
        .filter(|v| v.alive)
        .map(|v| v.note)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn a_wildcard_note_off_releases_every_voice_of_that_key() {
    let synth = new_synth();
    sounding_keys_after(
        &synth,
        &[TimedEvent::On(0, 60, 1.0), TimedEvent::On(0, 64, 1.0)],
    );
    sounding_keys_after(&synth, &[TimedEvent::Off(0, -1)]);
    let audio = unsafe { Plugin::audio_of(synth.ptr()) };
    let released = audio.voices.iter().filter(|v| v.released).count();
    assert_eq!(released, 2, "a key of -1 addresses every key");
}

#[test]
fn a_choke_ends_its_voices() {
    let synth = new_synth();
    let on = [TimedEvent::On(0, 60, 1.0), TimedEvent::On(0, 64, 1.0)];
    assert_eq!(sounding_keys_after(&synth, &on), vec![60, 64]);
    // The steal fade is 3 ms: the voice is gone by the end of the block.
    assert_eq!(
        sounding_keys_after(&synth, &[TimedEvent::Choke(0, 60)]),
        vec![64]
    );
    assert!(sounding_keys_after(&synth, &[TimedEvent::Choke(0, -1)]).is_empty());
}

/// FNV-1a over the bits of every sample.
fn hash_bits(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, s| {
        (h ^ u64::from(s.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Notes and parameter changes at mixed frames, several on one frame, render to exactly these
/// bits: the event walk moved no event to another frame or order.
#[test]
fn a_dense_block_of_notes_and_parameter_changes_renders_as_pinned() {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let mut blocks = [
        vec![
            param(PARAM_VIBRATO_RATE, 2.0),
            param(PARAM_VIBRATO_DEPTH, 20.0),
            param(osc_level(0), 0.7),
            TimedEvent::On(0, 60, 0.9),
            TimedEvent::On(0, 64, 0.5),
            param(osc_wave(0), 2.0).at(17),
            TimedEvent::On(17, 67, 0.8),
            TimedEvent::Midi(40, 0xE0, 0, 100),
            param(PARAM_FILTER_CUTOFF, 900.0).at(40),
            param(PARAM_FILTER_RESONANCE, 50.0).at(40),
            TimedEvent::Off(90, 64),
            TimedEvent::On(90, 72, 0.6),
            param(PARAM_VOICES, 2.0).at(150),
            TimedEvent::Off(150, 60),
            TimedEvent::Expression(200, 67, 1, 0.3),
            TimedEvent::Off(255, 67),
        ],
        [TimedEvent::On(3, 48, 1.0)]
            .into_iter()
            .chain(env_all(ENV_RELEASE, 30.0).map(|e| e.at(3)))
            .chain([
                param(osc_level(0), 0.4).at(130),
                TimedEvent::Off(130, 72),
                TimedEvent::Off(131, 48),
            ])
            .collect(),
    ];
    let shape = [
        env_all(ENV_ATTACK, 5.0),
        env_all(ENV_DECAY, 150.0),
        env_all(ENV_SUSTAIN, 0.7),
        env_all(ENV_RELEASE, 200.0),
    ];
    blocks[0].splice(0..0, shape.concat());
    let mut out = Vec::new();
    for events in &blocks {
        synth.process_events(None, &mut l, &mut r, &EventList::new(events));
        out.extend_from_slice(&l);
        out.extend_from_slice(&r);
    }
    assert!(out.iter().any(|s| s.abs() > 0.001), "the block sounds");
    assert_eq!(hash_bits(&out), 0x1e1a_2f6c_2b0e_a733);
}

/// Every note-on of a dense block has its note-off in the same block: no event is dropped, so
/// once the release has run out nothing sounds.
#[test]
fn ten_thousand_events_in_one_block_leave_no_voice_sounding() {
    let synth = new_synth();
    let frames = 4096;
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let mut events = env_all(ENV_RELEASE, 5.0).to_vec();
    for i in 0..5_000u32 {
        let key = 36 + (i % 60) as i16;
        let frame = i * 3 / 10;
        events.push(TimedEvent::On(frame, key, 0.7));
        events.push(TimedEvent::Off(frame + 1, key));
    }
    events.sort_by_key(TimedEvent::frame);
    assert_ne!(
        synth.process_events(None, &mut l, &mut r, &EventList::new(&events)),
        CLAP_PROCESS_ERROR
    );
    let quiet = EventList::new(&[]);
    // 5 ms of release is 240 frames; a second is far past it.
    for _ in 0..12 {
        synth.process_events(None, &mut l, &mut r, &quiet);
    }
    assert!(
        l.iter().chain(&r).all(|&s| s == 0.0),
        "a note-off was lost: a voice still sounds"
    );
}
