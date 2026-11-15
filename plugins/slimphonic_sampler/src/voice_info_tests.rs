//! Tests: `clap.voice-info`, state refusals and flush.
//! `clap.voice-info` through the real C ABI, against `clap_test_host`'s
//! host, which offers `clap.voice-info` and logs its `changed` calls.

use super::*;
use clap_test_host::TestPlugin;

fn sampler() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// Sets Polyphony as a param event in `process` would: an atomic store.
fn set_polyphony(plugin: &TestPlugin, value: f64) {
    unsafe { super::Plugin::shared_of(plugin.ptr()) }
        .params
        .set_value(PARAM_POLYPHONY, value);
}

fn process_block(plugin: &TestPlugin, keys: &[i16]) {
    let mut l = [0.0f32; 64];
    let mut r = [0.0f32; 64];
    plugin.process(None, &mut l, &mut r, keys);
}

#[test]
fn get_reports_polyphony_out_of_the_allocated_capacity() {
    let plugin = sampler();
    assert_eq!(
        plugin.voice_info(),
        Some(ClapVoiceInfo {
            voice_count: DEFAULT_POLYPHONY as u32,
            voice_capacity: MAX_POLYPHONY as u32,
            flags: 0,
        })
    );
    set_polyphony(&plugin, 1.0);
    let mono = plugin.voice_info().unwrap();
    assert_eq!((mono.voice_count, mono.voice_capacity), (1, 128));
    // Not a count of sounding voices: playing notes doesn't move it.
    set_polyphony(&plugin, 8.0);
    process_block(&plugin, &[60, 64, 67]);
    assert_eq!(plugin.voice_info().unwrap().voice_count, 8);
}

/// A Polyphony change on the audio thread asks for `on_main_thread`,
/// which calls the host's `changed`, once, on the main thread.
#[test]
fn a_polyphony_change_in_process_reaches_changed_on_the_main_thread() {
    let plugin = sampler();
    process_block(&plugin, &[]);
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (0, 0), "nothing changed yet");

    set_polyphony(&plugin, 8.0);
    let requests = plugin.callback_requests();
    std::thread::scope(|s| {
        s.spawn(|| {
            process_block(&plugin, &[]);
            process_block(&plugin, &[]);
        });
    });
    assert_eq!(plugin.callback_requests(), requests + 1, "one request");
    assert_eq!(plugin.voice_info_changed(), (0, 0), "not from process");

    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (1, 0));
    assert_eq!(plugin.voice_info().unwrap().voice_count, 8);
    plugin.on_main_thread();
    process_block(&plugin, &[]);
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (1, 0), "reported once");
}

/// A corrupt sample-path length can't ask for gigabytes (an abort,
/// with overcommit off) before the short read: over 1 MiB is refused,
/// even when the stream really holds that many bytes.
#[test]
fn an_oversized_sample_path_is_refused() {
    let plugin = sampler();
    let mut bytes = plugin.save().expect("state saves");
    let len_at = 8 + 8 * PARAM_COUNT as usize; // the path's length follows the params
    let mut with_path = |len: usize| {
        bytes.truncate(len_at);
        bytes.extend_from_slice(&(len as u32).to_le_bytes());
        bytes.resize(len_at + 4 + len, b'a');
        plugin.load(&bytes)
    };
    assert!(with_path(5), "a short (missing) path still loads");
    assert!(!with_path((1 << 20) + 1));
}

/// A NaN from another host's flush, or a corrupt saved state, never
/// reaches a param.
#[test]
fn a_corrupt_state_or_flush_never_stores_a_non_finite_param() {
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_ATTACK, 0.5), (PARAM_ATTACK, f64::NAN)]);
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
    let mut bytes = plugin.save().expect("state saves");
    let at = 8 + 8 * PARAM_ATTACK as usize;
    bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    assert!(plugin.load(&bytes));
    let default = PARAM_SPECS[PARAM_ATTACK as usize].default as f32 as f64;
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(default));
}

/// `params.flush` may run on the audio thread, so it defers too;
/// `state_load` is main-thread only and reports at once.
#[test]
fn flush_defers_and_state_load_reports_directly() {
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_POLYPHONY, 4.0)]);
    assert_eq!(plugin.voice_info_changed(), (0, 0));
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (1, 0));

    let four = plugin.save().expect("state saves");
    plugin.flush_values(&[(PARAM_POLYPHONY, 16.0)]);
    plugin.on_main_thread();
    assert_eq!(plugin.voice_info_changed(), (2, 0));
    assert!(plugin.load(&four));
    assert_eq!(plugin.voice_info_changed(), (3, 0));
    assert_eq!(plugin.voice_info().unwrap().voice_count, 4);
    // Loading the same Polyphony again is no change.
    assert!(plugin.load(&four));
    assert_eq!(plugin.voice_info_changed(), (3, 0));
}
