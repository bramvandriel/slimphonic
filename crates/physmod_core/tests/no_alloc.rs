//! Test 13: nothing on the per-block path allocates — note-on, note-off,
//! bow changes and `process`, for every exciter and both string models,
//! with a sympathetic string, through a network reset and a voice
//! retiring. A counting global
//! allocator local to this test binary (the app's `alloc_tracking.rs`
//! is `pub(crate)`; its pattern is copied here).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use physmod_core::bridge::Template;
use physmod_core::defaults;
use physmod_core::engine::{
    Engine, EngineConfig, ExciterSpec, NoteSpec, StringModel, SympatheticSpec,
};
use physmod_core::exciters::bow::FrictionParams;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.with(|c| c.set(c.get() + 1));
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn allocations() -> usize {
    ALLOCATIONS.with(|c| c.get())
}

fn note(model: StringModel, f0: f64, exciter: ExciterSpec) -> NoteSpec {
    let (detune_cents, strength) = defaults::unison(2);
    NoteSpec {
        model,
        string: defaults::init_string(f0),
        strings: 2,
        detune_cents,
        strength,
        exciter,
        position: 0.15,
        secondary_share: 0.1,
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
    let before = allocations();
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
    assert_eq!(allocations() - before, 0, "the per-block path allocated");
}
