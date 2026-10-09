use super::test_support::{Ev, EventList, TestSynth};
use super::*;

const FRAMES: usize = 256;

/// A patch using everything at once: three oscillators with unison, both
/// cross-mod slots, a resonant filter with keytracking and both fades,
/// and the LFO on pitch, filter and amp.
fn busy_patch() -> Vec<Ev> {
    vec![
        Ev::Param(osc_level(1), 0.8),
        Ev::Param(osc_level(2), 0.6),
        Ev::Param(osc_wave(1), 2.0),
        Ev::Param(osc_wave(2), 4.0),
        Ev::Param(unison_voices(0), 5.0),
        Ev::Param(unison_voices(1), 3.0),
        Ev::Param(osc_coarse(2), 7.0),
        Ev::Param(osc_fine(1), -12.0),
        Ev::Param(mod_type(0), MOD_FM as f64),
        Ev::Param(mod_amount(0), 0.4),
        Ev::Param(mod_type(1), MOD_RM as f64),
        Ev::Param(mod_amount(1), 0.7),
        Ev::Param(mod_wheel_enabled(1), 1.0),
        Ev::Param(PARAM_FILTER_TYPE, 1.0),
        Ev::Param(PARAM_FILTER_CUTOFF, 1200.0),
        Ev::Param(PARAM_FILTER_RESONANCE, 60.0),
        Ev::Param(PARAM_FILTER_KEYTRACK, 50.0),
        Ev::Param(PARAM_FILTER_FADE_IN_SEMITONES, 7.0),
        Ev::Param(PARAM_FILTER_FADE_OUT_SEMITONES, -12.0),
        Ev::Param(PARAM_LFO_PITCH_DEPTH, 40.0),
        Ev::Param(PARAM_LFO_FILTER_DEPTH, 30.0),
        Ev::Param(PARAM_LFO_AMP_DEPTH, 50.0),
        Ev::Param(PARAM_RELEASE, 20.0),
    ]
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
                    events.push(Ev::On(
                        40 + ((block + n * 5) % 40) as i16,
                        0.3 + 0.1 * n as f64,
                    ));
                }
            }
            if block % 5 == 0 {
                events.push(Ev::Off(40 + (block % 40) as i16));
            }
            if block % 10 == 0 {
                let wave = (block / 10 % 6) as f64;
                events.push(Ev::Param(osc_wave(0), wave));
                events.push(Ev::Param(PARAM_FILTER_TYPE, (block / 10 % 4) as f64));
            }
            let bend = 8192 + ((block as i32 * 331) % 8000) - 4000;
            events.push(Ev::Midi([0xE0, (bend & 0x7F) as u8, (bend >> 7) as u8]));
            events.push(Ev::Midi([0xB0, 1, (block % 128) as u8]));
            EventList::new(&events)
        })
        .collect()
}

fn render(blocks: &[EventList]) -> Vec<f32> {
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let mut out = Vec::new();
    for events in blocks {
        assert_eq!(synth.process(&mut l, &mut r, events), CLAP_PROCESS_CONTINUE);
        out.extend_from_slice(&l);
        out.extend_from_slice(&r);
    }
    out
}

#[test]
fn a_note_sounds_then_releases_to_silence() {
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process(&mut l, &mut r, &EventList::new(&[Ev::On(60, 1.0)]));
    assert!(l.iter().any(|s| s.abs() > 0.01), "the note sounds");
    synth.process(&mut l, &mut r, &EventList::new(&[Ev::Off(60)]));
    // Release is 200 ms by default: 40 blocks is over 200 ms.
    for _ in 0..40 {
        synth.process(&mut l, &mut r, &EventList::new(&[]));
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
fn voice_stealing_takes_voice_zero_once_all_sixteen_sound() {
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let chord: Vec<Ev> = (0..17).map(|n| Ev::On(40 + n, 1.0)).collect();
    synth.process(&mut l, &mut r, &EventList::new(&chord));
    // SAFETY: nothing else processes this instance while it's read here.
    let audio = unsafe { Plugin::audio_of(synth.plugin().ptr()) };
    assert_eq!(audio.voices[0].note, 56, "the 17th note took voice 0");
    assert_eq!(audio.voices[1].note, 41);
}

#[test]
fn param_defaults_come_from_the_table() {
    let synth = TestSynth::new();
    for (id, spec) in PARAM_SPECS.iter().enumerate() {
        assert_eq!(synth.plugin().get_value(id as u32), Some(spec.default));
    }
}

#[test]
fn output_trim_is_minus_six_db() {
    let db = 20.0 * (OUTPUT_TRIM as f64).log10();
    assert!((db + 6.0).abs() < 1e-6, "{db}");
    assert_eq!(OUTPUT_TRIM, 10f64.powf(-6.0 / 20.0) as f32);
}

mod alloc_tests {
    use super::*;

    /// Every feature at once, including voice stealing and every event
    /// kind: `process` neither allocates nor frees.
    #[test]
    fn the_busy_scenario_neither_allocates_nor_frees() {
        let blocks = busy_blocks();
        let synth = TestSynth::new();
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        synth.process(&mut l, &mut r, &blocks[0]);
        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        for events in &blocks[1..] {
            synth.process(&mut l, &mut r, events);
        }
        let allocs = alloc_counter::thread_alloc_count() - allocs;
        let frees = alloc_counter::thread_free_count() - frees;
        assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
    }
}

mod thread_safety_tests {
    #[test]
    fn process_runs_safely_while_params_are_flushed_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            true,
            std::time::Duration::from_secs(1),
        );
    }
}

#[test]
fn a_panic_in_process_returns_error_silences_and_poisons_the_instance() {
    use super::panic_tests::PANIC_IN_PROCESS;
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let note = EventList::new(&[Ev::On(60, 1.0)]);
    assert_eq!(synth.process(&mut l, &mut r, &note), CLAP_PROCESS_CONTINUE);

    PANIC_IN_PROCESS.with(|p| p.set(true));
    l.fill(1.0);
    r.fill(1.0);
    let status = synth.process(&mut l, &mut r, &EventList::new(&[]));
    PANIC_IN_PROCESS.with(|p| p.set(false));
    assert_eq!(status, CLAP_PROCESS_ERROR);
    assert!(l.iter().chain(&r).all(|&s| s == 0.0), "outputs silenced");

    l.fill(1.0);
    let status = synth.process(&mut l, &mut r, &note);
    assert_eq!(status, CLAP_PROCESS_ERROR, "poisoned from now on");
    assert!(l.iter().all(|&s| s == 0.0));
}

/// A note at frame 100 is silent before it and sounds from there on.
#[test]
fn a_note_starts_on_its_own_frame() {
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    synth.process(&mut l, &mut r, &EventList::timed(&[(100, Ev::On(60, 1.0))]));
    assert!(
        l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
        "silent before frame 100"
    );
    assert!(
        l[100..].iter().any(|s| s.abs() > 0.001),
        "sounds from frame 100"
    );
}

/// A release and a param change mid-block render exactly as if the block
/// had been split at their frames: the same audio, bit for bit.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    let setup = EventList::new(&[Ev::Param(PARAM_LFO_PITCH_DEPTH, 40.0), Ev::On(57, 0.8)]);
    let (off, level) = (Ev::Off(57), Ev::Param(osc_level(0), 0.3));
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);

    let whole = TestSynth::new();
    whole.process(&mut l, &mut r, &setup);
    whole.process(
        &mut l,
        &mut r,
        &EventList::timed(&[(70, off), (190, level)]),
    );
    let whole_out = (l.clone(), r.clone());

    let split = TestSynth::new();
    split.process(&mut l, &mut r, &setup);
    let pieces = [
        (0, 70, None),
        (70, 190, Some(off)),
        (190, FRAMES, Some(level)),
    ];
    for (from, to, event) in pieces {
        let events: Vec<Ev> = event.into_iter().collect();
        split.process(&mut l[from..to], &mut r[from..to], &EventList::new(&events));
    }
    assert_eq!(whole_out, (l, r));
}

/// After a reset (the host's Stop), a note sounds exactly as on a fresh
/// instance: no leftover pitch bend, mod wheel, LFO position or voices.
#[test]
fn reset_returns_to_the_start_up_state() {
    let play = |synth: &TestSynth| {
        // Params are settings a reset keeps: set every one `busy_blocks`
        // moves, so both instances start from the same patch.
        let mut events = busy_patch();
        events.push(Ev::Param(osc_wave(0), PARAM_SPECS[osc_wave(0)].default));
        events.push(Ev::On(60, 0.9));
        let mut blocks = vec![EventList::new(&events)];
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut out = Vec::new();
        for events in &blocks {
            synth.process(&mut l, &mut r, events);
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        out
    };
    let fresh = play(&TestSynth::new());

    let used = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    for events in busy_blocks().iter().take(37) {
        used.process(&mut l, &mut r, events);
    }
    used.plugin().reset();
    assert_eq!(play(&used), fresh);
}

/// With the fades at 0 semitones a note renders exactly as with fade
/// times of 0 (no sweep either way).
#[test]
fn zero_fade_semitones_render_like_no_fade_at_all() {
    let run = |fade_ms: f64| {
        let mut blocks: Vec<EventList> = Vec::new();
        blocks.push(EventList::new(&[
            Ev::Param(PARAM_FILTER_TYPE, 1.0),
            Ev::Param(PARAM_FILTER_CUTOFF, 1500.0),
            Ev::Param(PARAM_FILTER_FADE_IN_TIME, fade_ms),
            Ev::Param(PARAM_FILTER_FADE_OUT_TIME, fade_ms),
            Ev::On(60, 0.8),
        ]));
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        blocks.push(EventList::new(&[Ev::Off(60)]));
        blocks.extend((0..20).map(|_| EventList::new(&[])));
        render(&blocks)
    };
    let (a, b) = (run(0.0), run(700.0));
    assert!(a.iter().any(|v| v.abs() > 0.01));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}
