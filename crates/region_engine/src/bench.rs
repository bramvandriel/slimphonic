//! The engine's render cost per block of 256 frames at 48 kHz:
//! `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`.

use std::time::Instant;

use crate::{
    Bank, Eg, Engine, Event, Filter, FilterKind, Frames, Lfo, LoopMode, Part, Region, Route, Sound,
    SoundData, Source, Stages, Target,
};

const BLOCK: usize = 256;
const BLOCKS: usize = 2_000;
const FRAMES: u64 = 48_000;

fn sound() -> SoundData {
    noise_of(FRAMES)
}

/// `frames` of stereo 16-bit noise.
fn noise_of(frames: u64) -> SoundData {
    let mut seed = 3u32;
    let samples: Vec<i16> = (0..2 * frames)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 16) as i16
        })
        .collect();
    SoundData::new(Frames::Int(samples.into()), 2, 48_000).unwrap()
}

/// `layers` regions per key, looped; `fade` crossfades a loop of 1024 frames,
/// half of it, so that about half the voices are inside one at any time.
fn engine(layers: usize, fade: bool) -> Engine {
    let region = Region {
        sound: Sound {
            frames: 0..FRAMES,
            loop_mode: LoopMode::Continuous,
            loop_frames: if fade { 1024..2048 } else { 0..FRAMES },
            loop_crossfade: if fade { 512.0 / 48_000.0 } else { 0.0 },
            ..Sound::default()
        },
        ..Region::default()
    };
    let bank = Bank::new(vec![region; layers], &[]).unwrap();
    Engine::new(bank, vec![sound()], 48_000.0, 1)
}

/// One looped region with a low pass; `moving` puts controller 1 on its cutoff,
/// `lfo` a filter LFO.
fn filtered(moving: bool, lfo: bool) -> Engine {
    let mut region = Region {
        sound: Sound {
            frames: 0..FRAMES,
            loop_mode: LoopMode::Continuous,
            loop_frames: 0..FRAMES,
            ..Sound::default()
        },
        ..Region::default()
    };
    region.filters[0] = Some(Filter {
        cutoff: 2_000.0,
        resonance: 6.0,
        ..Filter::default()
    });
    if moving {
        let route = Route::new(1, Target::Cutoff(0), 2_400.0);
        region.routes.push(route);
    }
    if lfo {
        region.lfos.push(Lfo {
            freq: 5.0,
            ..Lfo::default()
        });
        region.routes.push(Route {
            source: Source::Lfo(0),
            ..Route::new(0, Target::Cutoff(0), 600.0)
        });
    }
    let bank = Bank::new(vec![region], &[]).unwrap();
    Engine::new(bank, vec![sound()], 48_000.0, 1)
}

/// One looped region with a moving filter, two envelopes, four LFOs and three
/// EQ bands.
fn everything() -> Engine {
    let mut region = Region {
        sound: Sound {
            frames: 0..FRAMES,
            loop_mode: LoopMode::Continuous,
            loop_frames: 0..FRAMES,
            ..Sound::default()
        },
        ..Region::default()
    };
    region.filters[0] = Some(Filter {
        cutoff: 2_000.0,
        ..Filter::default()
    });
    region
        .routes
        .push(Route::new(1, Target::Cutoff(0), 2_400.0));
    let eg = Eg {
        stages: Stages {
            attack: 1.0,
            decay: 1.0,
            sustain: 0.5,
            ..Stages::default()
        },
        ..Eg::default()
    };
    region.mod_egs = [Some(eg); 2];
    region.eq = [200.0, 1_000.0, 5_000.0].map(|freq| {
        Some(Filter {
            kind: FilterKind::Peaking,
            cutoff: freq,
            resonance: 1.0,
            gain: 3.0,
            ..Filter::default()
        })
    });
    let lfo = Lfo {
        freq: 5.0,
        ..Lfo::default()
    };
    region.lfos = vec![lfo; 4];
    let moving = [
        (Source::Eg(0), Target::Pitch, 100.0),
        (Source::Eg(1), Target::Cutoff(0), 1_200.0),
        (Source::Lfo(0), Target::Pitch, 10.0),
        (Source::Lfo(1), Target::Gain, 1.0),
        (Source::Lfo(2), Target::EqGain(1), 3.0),
        (Source::Lfo(3), Target::LfoRate(0), 2.0),
    ];
    for (source, to, amount) in moving {
        region.routes.push(Route {
            source,
            ..Route::new(0, to, amount)
        });
    }
    let bank = Bank::new(vec![region], &[]).unwrap();
    Engine::new(bank, vec![sound()], 48_000.0, 1)
}

/// One looped region with a gain, pan, pitch and amplitude route.
fn routed() -> Engine {
    let mut region = Region {
        sound: Sound {
            frames: 0..FRAMES,
            loop_mode: LoopMode::Continuous,
            loop_frames: 0..FRAMES,
            ..Sound::default()
        },
        routes: vec![
            Route::new(1, Target::Gain, -12.0),
            Route::new(1, Target::Pan, 0.5),
            Route::new(11, Target::Pitch, 100.0),
            Route::new(11, Target::Amplitude, 1.0),
        ],
        ..Region::default()
    };
    (region.pitch.bend_up, region.pitch.bend_down) = (0.0, 0.0);
    let bank = Bank::new(vec![region], &[]).unwrap();
    Engine::new(bank, vec![sound()], 48_000.0, 1)
}

fn notes(engine: &mut Engine, count: usize) {
    for i in 0..count {
        // Ratios from half to double.
        let key = 48 + (i * 7 % 25) as u8;
        let (velocity, id) = (0.8, i as i64);
        engine.event(Event::NoteOn { key, velocity, id });
    }
}

/// Times `BLOCKS` blocks, `each` run first and timed with them.
fn time(name: &str, engine: &mut Engine, mut each: impl FnMut(&mut Engine, usize)) {
    let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
    let mut times = Vec::with_capacity(BLOCKS);
    for block in 0..BLOCKS {
        let started = Instant::now();
        each(engine, block);
        engine.render(&mut left, &mut right);
        times.push(started.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(&left);
    }
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    times.sort_by(f64::total_cmp);
    let (median, worst) = (times[times.len() / 2], times[times.len() - 1]);
    println!(
        "[bench] {name}: mean {mean:.0} us, median {median:.0} us, worst {worst:.0} us, \
         {} voices at the end",
        engine.voices.len()
    );
}

/// A Drum Kit's work: 16 pads of one long stereo sound each, run once, `voices` of them
/// sounding, and every eighth block all 16 pads hit on one frame.
fn kit(voices: u32) {
    const PADS: u8 = 16;
    let regions = (0..PADS).map(|part| Region {
        sound: Sound {
            frames: 0..12 * FRAMES,
            ..Sound::default()
        },
        part,
        keys: 36 + part..=36 + part,
        ..Region::default()
    });
    let bank = Bank::new(regions.collect(), &[]).unwrap();
    let mut engine = Engine::new(bank, vec![noise_of(12 * FRAMES)], 48_000.0, 1);
    for part in 0..PADS {
        let values = Part {
            run: true,
            hit_limit: voices / u32::from(PADS),
            ..Part::default()
        };
        engine.set_part(part, values);
    }
    let chord = |e: &mut Engine| {
        for key in 36..36 + PADS {
            let (velocity, id) = (0.8, -1);
            e.event(Event::NoteOn { key, velocity, id });
        }
    };
    (0..voices / u32::from(PADS)).for_each(|_| chord(&mut engine));
    time(
        &format!("kit, {voices} voices, 16-pad chords"),
        &mut engine,
        |e, block| {
            if block % 8 == 0 {
                chord(e);
            }
        },
    );
}

#[test]
#[ignore = "benchmark: run in release"]
fn bench_region_engine() {
    [16, 32, 64].into_iter().for_each(kit);
    for (count, fade) in [(64, false), (256, false), (64, true), (256, true)] {
        let mut e = engine(1, fade);
        notes(&mut e, count);
        let name = format!(
            "{count} voices{}",
            if fade { ", crossfaded loop" } else { "" }
        );
        time(&name, &mut e, |_, _| {});
    }
    // Four routes a voice, two controllers moving in every block.
    let mut e = routed();
    notes(&mut e, 256);
    time("256 voices, 4 routes moving", &mut e, |e, block| {
        let value = (block % 100) as f32 / 100.0;
        for number in [1, 11] {
            e.event(Event::Controller { number, value });
        }
    });
    for (name, moving, lfo) in [
        ("still filter", false, false),
        ("moving filter", true, false),
        ("filter and LFO", false, true),
    ] {
        let mut e = filtered(moving, lfo);
        notes(&mut e, 256);
        time(&format!("256 voices, {name}"), &mut e, |e, block| {
            let value = (block % 100) as f32 / 100.0;
            e.event(Event::Controller { number: 1, value });
        });
    }
    let mut e = everything();
    notes(&mut e, 256);
    time("256 voices, everything on", &mut e, |e, block| {
        let value = (block % 100) as f32 / 100.0;
        e.event(Event::Controller { number: 1, value });
    });
    // All stolen every block: 256 sounding, the last 256 fading, and 256
    // starts to make.
    let mut e = engine(1, false);
    notes(&mut e, 256);
    time("256 sounding, 256 fading, 256 starts", &mut e, |e, _| {
        notes(e, 256)
    });
    let mut e = engine(8, false);
    time("ten notes of 8 regions on one frame", &mut e, |e, block| {
        if block % 8 == 0 {
            notes(e, 10);
        }
    });
}
