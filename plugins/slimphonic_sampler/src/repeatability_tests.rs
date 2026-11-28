//! Tests: two instances of one Sampler given the same sample, params and notes render the same
//! bits, whatever the timing of the derive worker (`derive_link.rs`).

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use clap_test_host::{EventList, TestPlugin, TimedEvent};

const BLOCK: usize = 256;

/// Two seconds of white-ish noise, the same for every call.
fn noise() -> Vec<u8> {
    shaped_pcm(96_000, |i| {
        let h = i
            .wrapping_mul(2_654_435_761)
            .rotate_left(13)
            .wrapping_mul(0x9e37_79b1);
        (h >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    })
}

/// A Sampler on cubic interpolation with `voices` polyphony and the Envelope off.
fn sampler(voices: u32) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&noise()));
    plugin.flush_values(&[
        (PARAM_INTERP_QUALITY, 1.0),
        (PARAM_POLYPHONY, f64::from(voices)),
        (PARAM_ENVELOPE_ACTIVE, 0.0),
    ]);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin
}

/// `blocks` blocks of `keys` struck at frame 0 of the first, sleeping `pause_ms` between
/// blocks; the interleaved output.
fn render(plugin: &TestPlugin, keys: &[i16], blocks: usize, pause_ms: u64) -> Vec<f32> {
    let on: Vec<TimedEvent> = keys.iter().map(|&k| TimedEvent::On(0, k, 1.0)).collect();
    let first = EventList::new(&on);
    let none = EventList::new(&[]);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut out = Vec::with_capacity(blocks * BLOCK * 2);
    for block in 0..blocks {
        plugin.process_events(
            None,
            &mut l,
            &mut r,
            if block == 0 { &first } else { &none },
        );
        out.extend(l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]));
        if pause_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause_ms));
        }
    }
    out
}

fn differing_blocks(a: &[f32], b: &[f32]) -> Vec<usize> {
    a.chunks(BLOCK * 2)
        .zip(b.chunks(BLOCK * 2))
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .map(|(i, _)| i)
        .collect()
}

/// The host's Export switch: `clap.render` set to offline.
fn go_offline(plugin: &TestPlugin) {
    let ptr = plugin.ptr();
    unsafe {
        let ext = ((*ptr).get_extension)(ptr, CLAP_EXT_RENDER.as_ptr().cast());
        assert!(!ext.is_null(), "the Sampler answers clap.render");
        assert!(((*(ext as *const ClapPluginRender)).set)(
            ptr,
            CLAP_RENDER_OFFLINE
        ));
    }
}

/// An offline render (Export) waits for the build it asked for, so two runs of one chord on
/// cubic interpolation are the same bits however fast each goes: pace is the only difference
/// here (the pre-fix cubic path switched to the band-limited copy at whatever block the worker
/// finished, 7 000 samples apart over a second of a 64-note chord).
#[test]
fn an_offline_render_is_the_same_bits_at_any_pace() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (voices, keys) in [(2u32, 2usize), (16, 16), (64, 64), (16, 64)] {
        let keys: Vec<i16> = (0..keys as i16)
            .map(|k| 36 + k * 64 / keys as i16)
            .collect();
        let (fast, slow) = (sampler(voices), sampler(voices));
        go_offline(&fast);
        go_offline(&slow);
        let (a, b) = (render(&fast, &keys, 100, 0), render(&slow, &keys, 100, 2));
        assert_eq!(
            differing_blocks(&a, &b),
            Vec::<usize>::new(),
            "{voices} voices, {} keys",
            keys.len()
        );
    }
}
