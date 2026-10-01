//! The automatic ducker (`dsp::Ducker`) end to end, plus the
//! sample-accurate param handling of `plugin_process`.

use super::*;
use std::ffi::c_void;

const SR: f64 = 48_000.0;
const BLOCK: usize = 512;

fn ms(ms: f64) -> usize {
    (ms * 0.001 * SR) as usize
}

/// Deterministic white noise at `amp` peak.
fn noise(len: usize, amp: f32, seed: u32) -> Vec<f32> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amp
        })
        .collect()
}

/// `input` (mono, on both channels) through a fresh instance with
/// `params`, in `BLOCK`-sized calls; returns the left output.
fn render(params: &[(u32, f64)], input: &[f32]) -> Vec<f32> {
    let mut inst = PluginInstance::new();
    for &(id, value) in params {
        inst.set_value(id, value);
    }
    inst.activate(SR);
    let mut out = vec![0.0f32; input.len()];
    let mut scratch = vec![0.0f32; BLOCK];
    for (chunk, out) in input.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
        let n = chunk.len();
        inst.process_block(chunk, chunk, out, &mut scratch[..n]);
    }
    out
}

fn rms_db(x: &[f32]) -> f32 {
    let mean = x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
    10.0 * mean.max(1e-30).log10()
}

const WET_ONLY: [(u32, f64); 3] = [
    (PARAM_MIX, 100.0),
    (PARAM_PREDELAY_MS, 0.0),
    (PARAM_DECAY_S, 2.0),
];

/// A half-second burst at -6 dBFS: with 24 dB of ducking the wet sits
/// about 24 dB under the unducked wet during it, and once the burst has
/// stopped for Release plus the detector's fall, the output is exactly
/// the unducked output again (the tank itself is never ducked).
#[test]
fn a_loud_burst_ducks_the_wet_and_release_brings_it_all_back() {
    let mut input = noise(ms(500.0), 0.5, 7);
    input.resize(ms(2000.0), 0.0);
    let off = render(&WET_ONLY, &input);
    let mut ducked_params = WET_ONLY.to_vec();
    ducked_params.push((PARAM_DUCK_AMOUNT_DB, 24.0));
    let ducked = render(&ducked_params, &input);

    let during = ms(250.0)..ms(500.0);
    let drop = rms_db(&off[during.clone()]) - rms_db(&ducked[during]);
    assert!(
        (drop - 24.0).abs() < 1.0,
        "ducked by {drop} dB during the burst"
    );

    // Default Release 300 ms; the detector falls below the floor ~70 ms
    // after the input stops.
    let back = ms(500.0 + 300.0 + 100.0);
    assert_eq!(
        off[back..],
        ducked[back..],
        "the wet is back at exactly 100 %"
    );
    // Shortly after the burst it is still well down.
    let soon = ms(520.0)..ms(560.0);
    assert!(rms_db(&off[soon.clone()]) - rms_db(&ducked[soon]) > 18.0);
}

/// Amount 0 never touches a sample: the output is bit-identical whatever
/// Attack and Release say, through a loud input.
#[test]
fn amount_zero_leaves_the_output_bit_identical() {
    let input = noise(ms(600.0), 0.9, 3);
    let plain = render(&WET_ONLY, &input);
    let mut tweaked = WET_ONLY.to_vec();
    tweaked.extend([
        (PARAM_DUCK_AMOUNT_DB, 0.0),
        (PARAM_DUCK_ATTACK_MS, 0.5),
        (PARAM_DUCK_RELEASE_MS, 20.0),
    ]);
    assert_eq!(plain, render(&tweaked, &input));

    let mut ducker = Ducker::new(SR as f32);
    let settings = DuckSettings {
        amount_db: 0.0,
        attack_ms: 1.0,
        release_ms: 50.0,
    };
    for s in &input {
        assert_eq!(
            ducker.next_gain(*s, -*s, settings, Ducker::ms_to_ticks(SR as f32)),
            1.0
        );
    }
}

fn gain_db_trace(ducker: &mut Ducker, input: f32, frames: usize, s: DuckSettings) -> Vec<f32> {
    let ticks = Ducker::ms_to_ticks(SR as f32);
    (0..frames)
        .map(|_| 20.0 * ducker.next_gain(input, input, s, ticks).log10())
        .collect()
}

/// Attack takes the wet down by Amount in Attack, linearly in dB; after
/// the input stops, Release brings it back up by Amount in Release
/// (after the detector's own hold and fall, ~30 ms to the full-duck
/// level here), then exactly to 0 dB.
#[test]
fn attack_and_release_times_hold() {
    let s = DuckSettings {
        amount_db: 24.0,
        attack_ms: 10.0,
        release_ms: 200.0,
    };
    let mut ducker = Ducker::new(SR as f32);
    let down = gain_db_trace(&mut ducker, 0.5, ms(50.0), s);
    // Halfway through Attack, about half the Amount.
    assert!((down[ms(5.0)] + 12.0).abs() < 1.0, "{}", down[ms(5.0)]);
    assert!(
        down[ms(9.0)] > -23.0,
        "not down before Attack: {}",
        down[ms(9.0)]
    );
    assert!(
        down[ms(11.0)] < -23.9,
        "down after Attack: {}",
        down[ms(11.0)]
    );

    let up = gain_db_trace(&mut ducker, 0.0, ms(400.0), s);
    // The detector holds and then falls past the full-duck level first.
    assert!(up[ms(25.0)] < -23.9, "{}", up[ms(25.0)]);
    let back = up.iter().position(|&g| g == 0.0).expect("never came back");
    let back_ms = back as f64 * 1000.0 / SR;
    assert!(
        (200.0..260.0).contains(&back_ms),
        "back to 100 % after {back_ms} ms"
    );
    // Linear in dB on the way up: about half way 100 ms before the end.
    let mid = up[back - ms(100.0)];
    assert!((mid + 12.0).abs() < 1.5, "{mid}");
}

/// A quiet input (near silence) barely ducks; the depth grows with the
/// input level up to the full Amount.
#[test]
fn the_duck_deepens_with_the_input_level() {
    assert_eq!(dsp::duck_depth_fraction(-70.0), 0.0);
    assert_eq!(dsp::duck_depth_fraction(-50.0), 0.0);
    assert_eq!(dsp::duck_depth_fraction(-20.0), 1.0);
    assert_eq!(dsp::duck_depth_fraction(0.0), 1.0);
    let mut last = 0.0;
    for db in -50..=-20 {
        let f = dsp::duck_depth_fraction(db as f32);
        assert!(f >= last);
        last = f;
    }
    let s = DuckSettings {
        amount_db: 24.0,
        attack_ms: 1.0,
        release_ms: 100.0,
    };
    let settled = |amp: f32| {
        *gain_db_trace(&mut Ducker::new(SR as f32), amp, ms(50.0), s)
            .last()
            .unwrap()
    };
    let quiet = settled(10f32.powf(-45.0 / 20.0));
    let mid = settled(10f32.powf(-35.0 / 20.0));
    let loud = settled(0.5);
    assert!(
        quiet > -2.0 && mid < -8.0 && mid > -16.0 && loud < -23.9,
        "{quiet} {mid} {loud}"
    );
}

/// Lowering Amount to 0 while ducked brings the wet back smoothly over
/// Release, never in a jump.
#[test]
fn turning_amount_off_while_ducked_releases_smoothly() {
    let mut ducker = Ducker::new(SR as f32);
    let on = DuckSettings {
        amount_db: 30.0,
        attack_ms: 5.0,
        release_ms: 100.0,
    };
    gain_db_trace(&mut ducker, 0.5, ms(50.0), on);
    let off = DuckSettings {
        amount_db: 0.0,
        ..on
    };
    let ticks = Ducker::ms_to_ticks(SR as f32);
    let mut last = ducker.next_gain(0.5, 0.5, off, ticks);
    let mut steps = 0;
    while last < 1.0 {
        let g = ducker.next_gain(0.5, 0.5, off, ticks);
        assert!(g >= last && g - last < 0.01, "jumped {last} -> {g}");
        last = g;
        steps += 1;
        assert!(steps < ms(200.0), "never came back");
    }
    assert!(steps > ms(80.0), "came back in {steps} frames");
}

// The real C ABI, with param events at frame offsets.

struct Events(Vec<ClapEventParamValue>);

unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    (*((*list).ctx as *const Events)).0.len() as u32
}

unsafe extern "C" fn events_get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
    let events = &*((*list).ctx as *const Events);
    &events.0[i as usize].header
}

unsafe extern "C" fn discard(_: *const ClapOutputEvents, _: *const ClapEventHeader) -> bool {
    true
}

fn param(time: u32, param_id: u32, value: f64) -> ClapEventParamValue {
    ClapEventParamValue {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventParamValue>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

/// One `process` call over `in_l`/`in_r` with `events`.
fn process(
    plugin: &clap_test_host::TestPlugin,
    input: &[f32],
    out_l: &mut [f32],
    out_r: &mut [f32],
    events: &Events,
) {
    let in_events = ClapInputEvents {
        ctx: events as *const Events as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_events = ClapOutputEvents {
        ctx: std::ptr::null_mut(),
        try_push: discard,
    };
    let mut in_channels = [input.as_ptr() as *mut f32, input.as_ptr() as *mut f32];
    let inputs = ClapAudioBuffer {
        data32: in_channels.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let mut out_channels = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    let mut outputs = ClapAudioBuffer {
        data32: out_channels.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let proc = ClapProcess {
        steady_time: -1,
        frames_count: input.len() as u32,
        transport: std::ptr::null(),
        audio_inputs: &inputs,
        audio_outputs: &mut outputs,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: &in_events,
        out_events: &out_events,
    };
    unsafe { ((*plugin.ptr()).process)(plugin.ptr(), &proc) };
}

fn new_plugin_instance() -> clap_test_host::TestPlugin {
    clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// Param changes mid-block render exactly as if the block had been split
/// at their frames: the same audio, bit for bit.
#[test]
fn mid_block_param_events_match_a_block_split_at_their_frames() {
    let input = noise(BLOCK, 0.5, 11);
    let warm = noise(BLOCK, 0.5, 5);
    let setup = Events(vec![
        param(0, PARAM_DUCK_AMOUNT_DB, 18.0),
        param(0, PARAM_PREDELAY_MS, 0.0),
    ]);
    let (a, b) = (
        param(100, PARAM_MIX, 80.0),
        param(300, PARAM_DUCK_AMOUNT_DB, 6.0),
    );
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);

    let whole = new_plugin_instance();
    process(&whole, &warm, &mut l, &mut r, &setup);
    let copy = |e: &ClapEventParamValue| param(e.header.time, e.param_id, e.value);
    process(
        &whole,
        &input,
        &mut l,
        &mut r,
        &Events(vec![copy(&a), copy(&b)]),
    );
    let whole_out = (l.clone(), r.clone());

    let split = new_plugin_instance();
    process(&split, &warm, &mut l, &mut r, &setup);
    let pieces = [(0, 100, None), (100, 300, Some(&a)), (300, BLOCK, Some(&b))];
    for (from, to, event) in pieces {
        let events = Events(
            event
                .map(|e| param(0, e.param_id, e.value))
                .into_iter()
                .collect(),
        );
        process(
            &split,
            &input[from..to],
            &mut l[from..to],
            &mut r[from..to],
            &events,
        );
    }
    assert_eq!(whole_out, (l, r));
}

/// Once warmed up, processing with ducking on and mid-block param events
/// neither allocates nor frees.
#[test]
fn process_with_ducking_does_not_allocate() {
    let plugin = new_plugin_instance();
    let input = noise(BLOCK, 0.5, 2);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let events = Events(vec![
        param(0, PARAM_DUCK_AMOUNT_DB, 24.0),
        param(200, PARAM_DUCK_RELEASE_MS, 100.0),
        param(400, PARAM_SHIMMER, 50.0),
    ]);
    process(&plugin, &input, &mut l, &mut r, &events);
    let silence = vec![0.0f32; BLOCK];
    let (allocs, frees) = (
        crate::alloc_tracking::thread_alloc_count(),
        crate::alloc_tracking::thread_free_count(),
    );
    for i in 0..40 {
        let block = if i % 2 == 0 { &input } else { &silence };
        process(&plugin, block, &mut l, &mut r, &events);
    }
    assert_eq!(crate::alloc_tracking::thread_alloc_count(), allocs);
    assert_eq!(crate::alloc_tracking::thread_free_count(), frees);
}
