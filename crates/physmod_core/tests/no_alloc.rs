//! Test 13: nothing on the per-block path allocates — note-on, note-off,
//! bow changes and `process`, for every exciter and both string models,
//! with a sympathetic string, through a network reset and a voice
//! retiring. Counted by `crates/alloc_counter`, frees included.

use physmod_core::bridge::Template;
use physmod_core::defaults;
use physmod_core::engine::{
    Engine, EngineConfig, ExciterSpec, NoteSpec, StringModel, SympatheticSpec,
};
use physmod_core::exciters::bow::FrictionParams;
use physmod_core::instrument::Instrument;
use physmod_core::params;

#[global_allocator]
static GLOBAL: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// This thread's (allocations, frees) so far.
fn counts() -> (usize, usize) {
    (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    )
}

fn note(model: StringModel, f0: f64, exciter: ExciterSpec) -> NoteSpec {
    let (detune_cents, strength) = defaults::unison(2);
    NoteSpec {
        model,
        string: defaults::init_string(f0),
        strings: 2,
        detune_cents,
        strength,
        overrides: [None; 3],
        exciter,
        position: 0.15,
        secondary_share: 0.1,
        secondary: true,
        damper: None,
        termination: None,
        buzz: None,
        secondary_stiffness: 1.0,
        heard: 1.0,
    }
}

#[test]
fn test_13_process_path_does_not_allocate() {
    let mut config = EngineConfig::new(48_000.0, Template::Rounded);
    config.sympathetic = Some(SympatheticSpec {
        string: defaults::init_string(330.0),
        distance_m: 0.3,
        coupling: 1.0,
    });
    let mut engine = Engine::new(config);
    let friction = FrictionParams {
        noise: 0.02,
        ..FrictionParams::default()
    };
    let notes = [
        note(
            StringModel::Fdtd,
            220.0,
            ExciterSpec::Bow {
                force: 8.0,
                speed: 0.12,
                friction,
                attack: physmod_core::exciters::bow::BOW_ATTACK_S,
            },
        ),
        note(
            StringModel::Fdtd,
            110.0,
            ExciterSpec::Hammer(defaults::hammer(110.0, 90)),
        ),
        note(
            StringModel::Fdtd,
            330.0,
            ExciterSpec::Plectrum(defaults::plectrum(330.0, 90)),
        ),
        note(
            StringModel::Waveguide,
            147.0,
            ExciterSpec::TableBow {
                force: 20.0,
                speed: 0.12,
                friction,
                attack: physmod_core::exciters::bow::BOW_ATTACK_S,
            },
        ),
        note(
            StringModel::Waveguide,
            196.0,
            ExciterSpec::CommutedHammer(defaults::hammer(196.0, 90)),
        ),
        note(
            StringModel::Waveguide,
            247.0,
            ExciterSpec::RaisedCosinePluck(defaults::plectrum(247.0, 90)),
        ),
    ];
    let mut out = vec![0.0f32; 256];
    let before = counts();
    let mut voices = [0usize; 6];
    for (i, n) in notes.iter().enumerate() {
        voices[i] = engine.note_on(n).expect("free voice");
        engine.process(&mut out);
    }
    for _ in 0..40 {
        engine.set_bow(voices[0], 9.0, 0.13);
        engine.set_bow(voices[3], 22.0, 0.11);
        engine.process(&mut out);
    }
    engine.note_off(voices[0]);
    engine.note_off(voices[3]);
    for _ in 0..40 {
        engine.process(&mut out);
    }
    // A steal fade, then a NaN reaching the bridge: the per-instance
    // guard resets the whole network, still without allocating.
    engine.fade_voice(voices[1]);
    for _ in 0..4 {
        engine.process(&mut out);
    }
    assert!(
        !engine.voice_active(voices[1]),
        "a faded voice frees its slot"
    );
    engine.corrupt_voice(voices[2]);
    engine.process(&mut out);
    assert_eq!(engine.stats().network_resets, 1);
    assert!(out.iter().all(|v| v.is_finite()));
    let _ = engine.stats();
    let _ = engine.total_energy();
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) on the per-block path"
    );
}

/// Test 13 on the plugin's path: after `activate`, notes (past the
/// polyphony, so voices are stolen and spare slots cut short), parameter
/// changes at frame offsets, releases, a voice retiring and a network
/// reset — none of it allocates.
#[test]
fn test_13_instrument_path_does_not_allocate() {
    let mut inst = Instrument::new();
    inst.activate(48_000.0, 256);
    let mut l = vec![0.0f32; 256];
    let mut r = vec![0.0f32; 256];
    // Warm up: the first process after activate touches nothing new, but
    // keep the measurement to steady-state calls.
    inst.process(&mut l, &mut r);
    // Residual tables designed off the block path (the plugin's main
    // thread), installed under sound; the retired ones kept, not freed.
    let shape = physmod_core::body::Shape {
        size_m: 2.0,
        ..Default::default()
    };
    let mut tables: Vec<_> = [Template::Upright, Template::Violin]
        .map(|t| {
            let key = physmod_core::residual::ResidualKey::new(t, &shape);
            Some(Box::new(physmod_core::residual::design(key, 48_000.0)))
        })
        .into_iter()
        .collect();
    let mut retired = Vec::with_capacity(4);
    let mut note_ends = 0u32;
    let before = counts();
    for block in 0..200u32 {
        if block == 25 || block == 150 {
            assert!(inst.can_install_residual());
            let table = tables[usize::from(block == 150)].take().unwrap();
            retired.push(inst.install_residual(table));
        }
        // Strings and sympathetic strings come and go; Played glides.
        if block == 1 {
            inst.set_param_at(params::STRINGS, 2.0, 0);
            inst.set_param_at(params::SYMPATHETIC_COUNT, 4.0, 0);
            inst.set_param_at(params::TUNED_TO, 1.0, 0);
            inst.una_corda(true, 3);
            inst.set_param_at(params::BG_RANGE, 2.0, 5);
            inst.set_param_at(params::AUTO_STRETCH, 1.0, 6);
            inst.set_param_at(params::TERMINATION, 2.0, 8);
            inst.set_param_at(params::AGE, 0.8, 9);
            inst.set_param_at(params::VOICE_MODE, 1.0, 10);
            // The cabinet: every rattle, the creak, a Shape switch.
            for s in 0..params::MAX_RATTLES {
                inst.set_param_at(params::rattle_param(s, params::rattle::ON), 1.0, 11);
            }
            inst.set_param_at(params::STRAIN, 1.0, 12);
            inst.set_param_at(params::SHAPE, 0.0, 13);
        }
        if block == 20 {
            inst.set_param_at(params::SIZE, 2.0, 0);
            inst.set_param_at(params::SHAPE, 2.0, 1);
            inst.set_param_at(params::rattle_param(3, params::rattle::GAP), 0.0, 2);
            inst.set_param_at(params::rattle_param(3, params::rattle::X), 0.1, 3);
        }
        // The mics walked around and through the board, the second one
        // switched off and on, a pattern swapped.
        if (30..70).contains(&block) {
            use params::{mic, mic_param};
            let t = (block - 30) as f64 / 40.0;
            inst.set_param_at(mic_param(0, mic::ANGLE), -180.0 + 360.0 * t, 3);
            inst.set_param_at(mic_param(1, mic::DISTANCE), t, 4);
            inst.set_param_at(mic_param(0, mic::AIM), 90.0 * t, 5);
            inst.set_param_at(mic_param(0, mic::DISTANCE), 1.0 - t, 6);
        }
        if block == 45 {
            inst.set_param_at(params::MICS, 0.0, 9);
            inst.set_param_at(params::mic_param(0, params::mic::PATTERN), 0.0, 10);
        }
        if block == 55 {
            inst.set_param_at(params::MICS, 1.0, 9);
        }
        if block == 50 {
            inst.set_param_at(params::ROOT, 40.0, 0);
            inst.set_param_at(params::BG_RANGE, 1.0, 100);
        }
        if block == 100 {
            inst.set_param_at(params::SYMPATHETIC_COUNT, 2.0, 0);
            inst.set_param_at(params::ROOT, 60.0, 0);
            inst.set_param_at(params::sym_param(0, params::sym::PLACE), 1.0, 0);
            inst.set_param_at(params::sym_param(0, params::sym::COUPLING), 2.0, 0);
        }
        if block < 30 {
            inst.note_on(30 + block as u8, 0.4 + 0.02 * block as f64, block * 7 % 256);
            inst.set_param_at(params::DAMPING, 1.0 + block as f64 * 0.1, 64);
            inst.set_param_at(params::OUTPUT, -3.0, 128);
        }
        if block == 40 {
            inst.all_notes_off(0);
        }
        if block == 60 {
            inst.note_on(60, 0.9, 0);
        }
        if block == 70 {
            inst.corrupt_a_voice();
        }
        if block == 80 {
            inst.note_on(62, 0.9, 10);
            inst.note_off(62, 200);
        }
        // Every exciter on both tiers, a held bow following its knobs.
        if block == 90 {
            inst.set_param_at(params::EXCITER, 3.0, 0);
            inst.note_on(55, 0.7, 5);
        }
        if (91..120).contains(&block) {
            inst.set_param_at(params::BOW_FORCE, (block - 90) as f64 / 30.0, 7);
            inst.set_param_at(params::VIB_DEPTH, 40.0, 0);
            inst.set_param_at(params::STEP, ((block - 90) / 10) as f64, 30);
            inst.set_param_at(params::FINE, (block - 90) as f64 * 3.0, 31);
            inst.pitch_bend((block as f64 - 105.0) / 15.0, 11);
            inst.mod_wheel(0.5, 12);
        }
        if block == 120 {
            inst.set_param_at(params::EXCITER, 2.0, 0);
            inst.set_param_at(params::REST, 1.0, 0);
            inst.note_on(48, 0.9, 0);
        }
        // The Grand, its lid closing and opening under the sound.
        if block == 100 {
            inst.set_param_at(params::SHAPE, 3.0, 0);
        }
        if (105..125).contains(&block) {
            inst.set_param_at(params::LID, (block - 105) as f64 / 19.0, 7);
        }
        // Dampers: sustained releases, the pedal lifting.
        if block == 130 {
            inst.sustain_pedal(true, 0);
            inst.note_off(48, 3);
            inst.note_off(55, 4);
        }
        if block == 135 {
            inst.sustain_pedal(false, 9);
            inst.note_on(66, 0.6, 21);
        }
        if block == 140 {
            inst.set_param_at(params::QUALITY, 0.0, 0);
            for exciter in 0..4 {
                inst.set_param_at(params::EXCITER, exciter as f64, 10 * exciter);
                inst.note_on(70 + exciter as u8, 0.8, 10 * exciter + 1);
            }
        }
        inst.process(&mut l, &mut r);
        // The wrapper hands the ended notes to the host after each block.
        while inst.take_note_end().is_some() {
            note_ends += 1;
        }
    }
    let _ = inst.readouts();
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) on the instrument's block path"
    );
    assert!(note_ends > 0, "notes ended and were taken");
    assert_eq!(retired.len(), 2);
    assert_eq!(inst.readouts().engine.network_resets, 1);
    assert!(l.iter().all(|v| v.is_finite()));
}

/// The power saver's ladder (a polarisation dropped, a unison collapsed,
/// then a steal) and the governor's shedding on the block path: a slow
/// clock (load 3) under a pedalled three-string hammered chord on High.
#[test]
fn the_power_saver_ladder_does_not_allocate() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, 1.0);
    inst.set_param_now(params::EXCITER, 2.0);
    inst.set_param_now(params::STRINGS, 2.0);
    inst.set_param_now(params::DAMPING, 30.0);
    inst.activate(48_000.0, 256);
    inst.set_governor_manual();
    inst.set_load_factor(3.0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    inst.process(&mut l, &mut r);
    let before = counts();
    inst.sustain_pedal(true, 0);
    for block in 0..120u32 {
        if block < 14 {
            inst.note_on(36 + 3 * block as u8, 0.7, 7 * block);
        }
        inst.process(&mut l, &mut r);
        let priced = inst.readouts().budget_used_ns / inst.load_factor();
        inst.govern(3.0 * priced.max(1.0), 256);
    }
    let degrades = inst.readouts().degrades;
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) on the ladder's path"
    );
    assert!(degrades > 0);
}
