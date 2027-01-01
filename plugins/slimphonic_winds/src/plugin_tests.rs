use super::*;
use crate::loader::{load_set_in, SET_DIRS};
use clap_test_host::{whole_and_split, EventList, TestPlugin, TimedEvent};
use test_tmp::TestDir;

type Audio = (Vec<f32>, Vec<f32>);

fn new_winds() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn param(frame: u32, id: usize, value: f64) -> TimedEvent {
    TimedEvent::Param(frame, id as u32, value)
}

fn cc(frame: u32, controller: u8, value: u8) -> TimedEvent {
    TimedEvent::Midi(frame, 0xB0, controller, value)
}

fn wheel(frame: u32, value: u8) -> TimedEvent {
    cc(frame, 1, value)
}

/// `events` (frames counted from the start) over `frames`, in blocks of `block`.
fn play_blocks(winds: &TestPlugin, events: &[TimedEvent], frames: usize, block: usize) -> Audio {
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    while out_l.len() < frames {
        let start = out_l.len();
        let n = block.min(frames - start);
        let local: Vec<_> = events
            .iter()
            .filter(|e| (start..start + n).contains(&(e.frame() as usize)))
            .map(|e| e.at(e.frame() - start as u32))
            .collect();
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        winds.process_events(None, &mut l, &mut r, &EventList::new(&local));
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

/// A fresh instance playing `events` for 0.2 s.
fn play(events: &[TimedEvent]) -> Audio {
    play_blocks(&new_winds(), events, 9600, 256)
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn db_between(a: &[f32], b: &[f32]) -> f64 {
    20.0 * (rms(a) / rms(b)).log10()
}

#[test]
fn a_note_starts_on_its_own_frame() {
    let (l, r) = play_blocks(&new_winds(), &[TimedEvent::On(100, 60, 1.0)], 256, 256);
    assert!(l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0));
    assert!(l[100..].iter().any(|s| s.abs() > 0.001));
}

/// Notes, the wheel, a bend, a pressure, parameter steps and a choke mid-block render exactly as
/// the block cut at their frames.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    // Keys between two roots: a section has players there.
    let setup = [param(0, PARAM_SECTION, 3.0), TimedEvent::On(0, 54, 0.8)];
    let events = [
        param(10, PARAM_SECTION, 1.0),
        TimedEvent::On(20, 72, 0.5),
        wheel(40, 127),
        TimedEvent::Midi(60, 0xE0, 0, 127),
        param(80, PARAM_INSTRUMENT, 1.0),
        param(90, PARAM_SECTION, 3.0),
        TimedEvent::On(100, 66, 0.9),
        TimedEvent::Expression(110, 66, clap_abi::CLAP_NOTE_EXPRESSION_PRESSURE, 0.7),
        param(120, PARAM_LEVEL, -12.0),
        param(140, PARAM_BREATH, 0.6),
        TimedEvent::Off(170, 72),
        TimedEvent::Choke(210, 66),
        cc(230, 123, 0),
    ];
    let (whole, split) = whole_and_split(new_winds, &setup, &events);
    assert!(whole.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(whole, split);
    assert_ne!(play(&setup), play(&setup[1..]), "Section is heard");
}

#[test]
fn the_highest_breath_source_counts_and_stop_puts_the_wheel_back_to_zero() {
    let note = [TimedEvent::On(0, 60, 0.2), param(0, PARAM_BREATH, 0.5)];
    let with = |extra: TimedEvent| play(&[&note[..], &[extra]].concat());
    let base = play(&note);
    let tail = 7200..;
    assert_eq!(with(wheel(0, 30)), base, "a lower wheel changes nothing");
    let pushed = with(wheel(0, 127));
    assert!(db_between(&pushed.0[tail.clone()], &base.0[tail.clone()]) > 1.0);
    let controller = with(cc(0, 2, 127));
    assert!(db_between(&controller.0[tail.clone()], &base.0[tail.clone()]) > 1.0);
    let pressed = with(TimedEvent::Expression(
        0,
        60,
        clap_abi::CLAP_NOTE_EXPRESSION_PRESSURE,
        1.0,
    ));
    assert!(db_between(&pressed.0[tail.clone()], &base.0[tail]) > 1.0);

    let winds = new_winds();
    play_blocks(
        &winds,
        &[TimedEvent::On(0, 40, 0.5), wheel(0, 127), cc(0, 2, 127)],
        2400,
        256,
    );
    winds.reset();
    assert_eq!(
        play_blocks(&winds, &[TimedEvent::On(0, 60, 0.2)], 9600, 256),
        play(&note[..1])
    );
}

/// A wheel value a lane sends at the start of a block and one played live inside it give the
/// same level once the block is over, at two block sizes.
#[test]
fn the_wheel_live_and_from_a_clip_lane_agree_within_one_block() {
    let level = |block: usize, at: u32| {
        let events = [TimedEvent::On(0, 60, 0.3), wheel(at, 127)];
        let out = play_blocks(&new_winds(), &events, 9600, block);
        (out.0.clone(), db_between(&out.0[7200..], &out.0[..2400]))
    };
    for block in [128usize, 512] {
        let lane = (3000 / block * block) as u32;
        let (before_lane, lane_gain) = level(block, lane);
        let (before_live, live_gain) = level(block, 3000);
        assert_eq!(before_lane[..lane as usize], before_live[..lane as usize]);
        assert!(lane_gain > 1.0 && (lane_gain - live_gain).abs() < 0.3);
    }
}

/// Rising zero crossings of `x`: its frequency, in cycles per window.
fn cycles(x: &[f32]) -> f64 {
    x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64
}

/// Every way a note can be ended from outside falls away in about 80 ms and leaves silence; the
/// sustain pedal is not one of them (the winds have none: the release ends it as with no pedal).
#[test]
fn panic_and_choke_end_a_note_with_the_fall_and_the_sustain_pedal_holds_nothing() {
    let note = TimedEvent::On(0, 60, 0.8);
    let sounding = play_blocks(&new_winds(), &[note], 12_000, 256);
    let ended_by = |event: TimedEvent| play_blocks(&new_winds(), &[note, event], 12_000, 256);
    assert!(rms(&sounding.0[11_000..]) > 0.01);
    for event in [
        cc(4800, 123, 0),
        cc(4800, 120, 0),
        TimedEvent::Choke(4800, 60),
    ] {
        let out = ended_by(event);
        assert_eq!(out.0[..4800], sounding.0[..4800]);
        assert!(
            rms(&out.0[4800..5000]) > 0.01,
            "the fall starts from the note"
        );
        assert!(
            out.0[9000..].iter().all(|&s| s.abs() < 1e-4),
            "silent after the fall"
        );
    }
    let released = ended_by(TimedEvent::Off(4800, 60));
    // A key let go rings on after a panic would be silent.
    assert!(rms(&released.0[9000..]) > 1e-4);
    let pedal = play_blocks(
        &new_winds(),
        &[cc(0, 64, 127), note, TimedEvent::Off(4800, 60)],
        12_000,
        256,
    );
    assert_eq!(pedal, released);
}

/// The bend of +-2 semitones moves the pitch by that much (a pure sine in the test set).
#[test]
fn pitch_bend_moves_the_pitch_by_two_semitones_at_its_ends() {
    let heard = |lsb: u8, msb: u8| {
        let events = [
            TimedEvent::On(0, 60, 0.8),
            TimedEvent::Midi(0, 0xE0, lsb, msb),
        ];
        cycles(&play_blocks(&new_winds(), &events, 24_000, 256).0[12_000..])
    };
    let centre = heard(0, 64);
    for (lsb, msb, semitones) in [(127, 127, 2.0f64), (0, 0, -2.0)] {
        let ratio = heard(lsb, msb) / centre;
        assert!(
            (ratio - 2f64.powf(semitones / 12.0)).abs() < 0.01,
            "{semitones}: {ratio}"
        );
    }
}

/// An export renders in other blocks than the song was played in: the same audio.
#[test]
fn an_export_equals_what_was_played() {
    let events = [
        TimedEvent::On(100, 60, 0.4),
        wheel(2000, 90),
        TimedEvent::On(3100, 72, 0.9),
        TimedEvent::Midi(4000, 0xE0, 0, 20),
        TimedEvent::Off(5000, 60),
        TimedEvent::Off(6500, 72),
    ];
    let played = play_blocks(&new_winds(), &events, 12_000, 256);
    assert!(played.0.iter().any(|s| s.abs() > 0.001));
    for block in [64, 480, 4096] {
        assert_eq!(play_blocks(&new_winds(), &events, 12_000, block), played);
    }
}

/// Chords (the default) play every key on its own; Mono and Mono glide make one line that
/// returns to the held key, each in its own way.
#[test]
fn play_picks_between_every_key_on_its_own_and_a_line_that_attacks_or_glides() {
    let notes = [
        TimedEvent::On(0, 60, 0.8),
        TimedEvent::On(4000, 72, 0.8),
        TimedEvent::Off(6000, 72),
    ];
    let with_play = |step: f64| {
        let events = [&[param(0, PARAM_PLAY, step)][..], &notes[..]].concat();
        play_blocks(&new_winds(), &events, 12_000, 256)
    };
    let [chords, mono, glide] = [0.0, 1.0, 2.0].map(with_play);
    assert_eq!(
        chords,
        play_blocks(&new_winds(), &notes, 12_000, 256),
        "the default"
    );
    for (name, line) in [("Mono", &mono), ("Mono glide", &glide)] {
        assert_eq!(line.0[..4000], chords.0[..4000], "{name}");
        assert_ne!(line.0[4500..], chords.0[4500..], "{name}");
        // The held key sounds again after the second one ends.
        assert!(rms(&line.0[10_000..]) > 0.01, "{name}");
    }
    assert_ne!(mono.0[4500..], glide.0[4500..]);
}

fn loader_of(winds: &TestPlugin) -> &Loader {
    unsafe { &Plugin::shared_of(winds.ptr()).loader }
}

/// Runs the main-thread callback (it starts the worker that loads a newly chosen instrument)
/// and waits until the worker has offered the result to the audio thread.
fn load_chosen(winds: &TestPlugin) {
    winds.on_main_thread();
    let loader = loader_of(winds);
    for _ in 0..10_000 {
        if loader.install.has_offer() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the worker never offered an engine");
}

#[test]
fn a_switch_loads_the_new_instrument_off_the_audio_thread_and_the_old_one_sounds_until_then() {
    let held = [TimedEvent::On(0, 60, 0.6)];
    let switch = [param(1000, PARAM_INSTRUMENT, 2.0)];
    let (switched, stayed) = (new_winds(), new_winds());
    // The load only starts in the main-thread callback: until then nothing differs.
    let first = play_blocks(&switched, &[&held[..], &switch[..]].concat(), 2048, 256);
    assert_eq!(first, play_blocks(&stayed, &held, 2048, 256));
    assert!(loader_of(&switched).pending());
    load_chosen(&switched);
    let strike = [TimedEvent::On(1000, 72, 0.6)];
    let on_new = play_blocks(&switched, &strike, 4096, 256);
    let on_old = play_blocks(&stayed, &strike, 4096, 256);
    assert_eq!(on_new.0[..1000], on_old.0[..1000], "the held note rings on");
    assert_ne!(
        on_new.0[1500..],
        on_old.0[1500..],
        "the new note plays the new instrument"
    );
    // Once silent the old engine goes back to the main thread to be freed.
    play_blocks(&switched, &[cc(0, 123, 0)], 48_000, 256);
    assert!(!loader_of(&switched).release.has_offer());
}

#[test]
fn a_held_pitch_bend_carries_over_to_the_instrument_switched_to() {
    let heard = |msb: u8| {
        let winds = new_winds();
        let events = [
            TimedEvent::Midi(0, 0xE0, 127, msb),
            param(0, PARAM_INSTRUMENT, 2.0),
        ];
        play_blocks(&winds, &events, 256, 256);
        load_chosen(&winds);
        cycles(&play_blocks(&winds, &[TimedEvent::On(0, 60, 0.8)], 24_000, 256).0[12_000..])
    };
    let ratio = heard(127) / heard(64);
    assert!((ratio - 2f64.powf(2.0 / 12.0)).abs() < 0.01, "{ratio}");
}

#[test]
fn a_new_activation_drops_the_engine_a_worker_built_for_the_old_rate() {
    for still_loading in [false, true] {
        let winds = new_winds();
        loader_of(&winds)
            .slow
            .store(still_loading, std::sync::atomic::Ordering::Relaxed);
        play_blocks(&winds, &[param(0, PARAM_INSTRUMENT, 2.0)], 256, 256);
        if still_loading {
            winds.on_main_thread(); // the worker starts, for 48 kHz
        } else {
            load_chosen(&winds); // built for 48 kHz
        }
        let plugin = winds.ptr();
        unsafe {
            ((*plugin).deactivate)(plugin);
            assert!(((*plugin).activate)(plugin, 96_000.0, 1, 8192));
        }
        loader_of(&winds).join_worker();
        let (l, _) = play_blocks(&winds, &[TimedEvent::On(0, 60, 0.8)], 9600, 256);
        // 600 Hz for 0.1 s at 96 kHz: an engine still built for 48 kHz would sound 120 cycles.
        assert!((cycles(&l) - 60.0).abs() <= 2.0, "{} cycles", cycles(&l));
    }
}

#[test]
fn installing_and_releasing_an_engine_allocates_and_frees_nothing_on_the_audio_thread() {
    let winds = new_winds();
    play_blocks(&winds, &[param(0, PARAM_INSTRUMENT, 2.0)], 256, 256);
    load_chosen(&winds);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let none = EventList::new(&[]);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    // The first block installs the engine and releases the silent one that was playing.
    for _ in 0..50 {
        winds.process_events(None, &mut l, &mut r, &none);
    }
    assert_eq!(counts(), before);
    assert!(
        !loader_of(&winds).release.has_offer(),
        "the carrier was used"
    );
}

#[test]
fn a_set_that_fails_to_load_silences_its_instrument_and_is_reported() {
    let winds = new_winds();
    let missing = [param(0, PARAM_INSTRUMENT, test_set::NO_SET as f64)];
    play_blocks(&winds, &missing, 512, 256);
    load_chosen(&winds);
    let (l, r) = play_blocks(&winds, &[TimedEvent::On(0, 60, 1.0)], 2400, 256);
    assert!(l.iter().chain(&r).all(|&s| s == 0.0));
    winds.on_main_thread();
    assert_eq!(
        playable(&winds),
        0,
        "a set that failed to load sounds no key"
    );
    // A good set chosen after it says so, which takes the error off the panel.
    play_blocks(&winds, &[param(0, PARAM_INSTRUMENT, 2.0)], 256, 256);
    load_chosen(&winds);
    assert!(matches!(loader_of(&winds).take_outcome(), Some(None)));

    let sounds = TestDir::new("winds-loader-one-gone");
    std::fs::create_dir(sounds.join(SET_DIRS[0])).expect("folder");
    test_set::write_set(&sounds.join(SET_DIRS[0]), 0);
    assert!(load_set_in(sounds.path(), 0).is_ok());
    let piano_only =
        piano_core::shared::load(&sounds.join(SET_DIRS[0]), &[piano_core::SetKind::Grand]);
    let failure = piano_only.expect_err("a wind set is no piano set");
    assert_eq!(
        failure.status(),
        format!(
            "A wind sound set, not a piano set: {}",
            failure.path.display()
        )
    );
    let failure = load_set_in(sounds.path(), 1).expect_err("the sax folder is missing");
    assert_eq!(failure.path, sounds.join(SET_DIRS[1]));
    assert_eq!(
        failure.status(),
        format!("Sound files missing: {}", failure.path.display())
    );
}

#[test]
fn every_parameter_has_its_range_default_and_name_and_round_trips_through_state() {
    let table: [(&str, f64, f64, f64); PARAM_COUNT] = [
        ("Instrument", 0.0, 10.0, 0.0),
        ("Breath", 0.0, 1.0, 0.0),
        ("Level", -24.0, 6.0, 0.0),
        ("Tune", -50.0, 50.0, 0.0),
        ("Play", 0.0, 2.0, 0.0),
        ("Glide", 0.0, 60.0, 15.0),
        ("Vibrato", 0.0, 1.0, 0.0),
        ("Vibrato rate", 3.0, 8.0, 5.5),
        ("Section", 1.0, 3.0, 1.0),
    ];
    assert_eq!(
        PARAM_SPECS[PARAM_INSTRUMENT].labels(),
        [
            "Trumpet",
            "Sax",
            "Clarinet",
            "Flute",
            "Bassoon",
            "Oboe",
            "Horn",
            "Tuba",
            "Trombone",
            "Trumpet straight",
            "Trumpet Harmon"
        ]
    );
    assert_eq!(
        PARAM_SPECS[PARAM_PLAY].labels(),
        ["Chords", "Mono", "Mono glide"]
    );
    let winds = new_winds();
    let params = winds.params();
    assert_eq!(params.len(), table.len());
    for (&(id, min, max), (name, tmin, tmax, default)) in params.iter().zip(table) {
        assert_eq!((min, max), (tmin, tmax), "{name}");
        assert_eq!(PARAM_SPECS[id as usize].name, name);
        assert_eq!(winds.get_value(id), Some(default), "{name}");
    }
    let values: Vec<(u32, f64)> = params
        .iter()
        .map(|&(id, min, max)| (id, (min + (max - min) * 0.7).round()))
        .collect();
    winds.flush_values(&values);
    let other = new_winds();
    assert!(other.load(&winds.save().expect("save")));
    for (id, value) in values {
        assert_eq!(other.get_value(id), Some(value), "param {id}");
    }
}

/// The keys the plugin reports for the chosen instrument, as a 128-bit mask.
fn playable(winds: &TestPlugin) -> u128 {
    let ext =
        unsafe { winds.extension::<ClapPluginKeyRange>(CLAP_EXT_KEY_RANGE) }.expect("offered");
    let mut words = [0u64; 2];
    unsafe { (ext.get)(winds.ptr(), &mut words) };
    u128::from(words[0]) | u128::from(words[1]) << 64
}

#[test]
fn the_playable_keys_are_the_chosen_instruments_lowest_to_highest_root() {
    let winds = new_winds();
    for (instrument, (lowest, highest)) in KEY_RANGES.into_iter().enumerate() {
        winds.flush_values(&[(PARAM_INSTRUMENT as u32, instrument as f64)]);
        let keys = (lowest..=highest).fold(0u128, |mask, key| mask | 1 << key);
        assert_eq!(playable(&winds), keys, "{}", INSTRUMENT_NAMES[instrument]);
    }
}

fn committed_set(instrument: usize) -> std::sync::Arc<piano_core::SoundSet> {
    let sounds = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("sounds");
    load_set_in(&sounds, instrument).expect("the committed set loads")
}

/// The integrated loudness (LUFS) of a 10 s phrase in the middle of `instrument`'s keys.
fn phrase_loudness(instrument: usize) -> f64 {
    const STEPS: [u8; 18] = [0, 2, 4, 7, 5, 4, 2, 0, 7, 9, 12, 11, 9, 7, 4, 5, 2, 0];
    const VELOCITIES: [u8; 18] = [7, 6, 8, 9, 5, 6, 7, 8, 5, 7, 9, 6, 5, 8, 6, 7, 5, 8];
    const TENTHS: [usize; 18] = [6, 3, 5, 10, 3, 3, 4, 8, 6, 5, 10, 3, 3, 7, 5, 4, 5, 10];
    let (lowest, highest) = KEY_RANGES[instrument];
    let octave = ((f64::from(lowest + highest) / 2.0 - 6.0) / 12.0).round() as u8;
    let mut engine = crate::loader::engine(committed_set(instrument), 48_000.0, instrument);
    let mut meter = loudness::LoudnessMeter::new(48_000, 2);
    for ((step, velocity), tenths) in STEPS.into_iter().zip(VELOCITIES).zip(TENTHS) {
        let (mut l, mut r) = (vec![0.0f32; tenths * 4800], vec![0.0f32; tenths * 4800]);
        engine.note_on(12 * octave + step, f64::from(velocity) * 12.7, 0);
        engine.render(&mut l, &mut r);
        engine.note_off(12 * octave + step, 0);
        let frames: Vec<f32> = l.iter().zip(&r).flat_map(|(&l, &r)| [l, r]).collect();
        meter.push_interleaved(&frames);
    }
    meter.integrated_lufs()
}

#[test]
fn the_instruments_are_equally_loud_and_the_muted_trumpets_a_step_under_the_open_one() {
    let loudness: [f64; INSTRUMENT_COUNT] = std::array::from_fn(phrase_loudness);
    let (open, mutes) = loudness.split_at(9);
    let loudest = open.iter().copied().fold(f64::MIN, f64::max);
    let quietest = open.iter().copied().fold(f64::MAX, f64::min);
    assert!(loudest - quietest <= 3.0, "{loudness:.1?}");
    for mute in mutes {
        assert!((3.0..=6.0).contains(&(open[0] - mute)), "{loudness:.1?}");
    }
}

#[test]
fn the_key_ranges_are_the_committed_sets_lowest_and_highest_root() {
    for (instrument, range) in KEY_RANGES.into_iter().enumerate() {
        let set = committed_set(instrument);
        let roots = set.roots.iter().map(|r| r.midi);
        let found = (roots.clone().min().unwrap_or(255), roots.max().unwrap_or(0));
        assert_eq!(found, range, "{}", SET_DIRS[instrument]);
    }
}
