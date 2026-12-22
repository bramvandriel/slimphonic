//! An adversarial-review check (Bram asked for this ignored test by name, 2026-12-22, against
//! the lean-test rule): no bundled plugin may restart or change its latency while an
//! automated parameter moves. A restart is a click in the song; the Parametric EQ once
//! restarted when an automated Low-pass crossed 12 kHz. Every parameter of every bundled
//! plugin is swept min to max and back inside `process`, as sample-accurate events.
//!
//! `cargo test sweeping_ -- --ignored --nocapture` (`AdversarialReviewGuide.md`, chapter 3).

use super::concurrency_tests::with_entry;
use super::contract_tests::bundled_plugin_files;
use super::*;
use clap_test_host::{param_event, TestPlugin};

const BLOCK: usize = 256;
/// Blocks per direction of a sweep, and events per block.
const SWEEP_BLOCKS: usize = 8;
const EVENTS_PER_BLOCK: usize = 16;

/// `(plugin id, param name, why)`: parameters whose job is to change latency or voice layout.
const MAY_CHANGE_LATENCY: &[(&str, &str, &str)] = &[
    (
        "com.slimphonic.piano",
        "Polyphony",
        "the voice count is built at activate, so a change asks for one restart",
    ),
    (
        "com.slimphonic.zuiver",
        "Mode",
        "each Mode has its own latency and engine, a change asks for one restart",
    ),
    (
        "com.slimphonic.test-probe",
        "Restart Trigger",
        "its job is to call request_restart",
    ),
];

fn param_name(plugin: &TestPlugin, id: u32) -> String {
    unsafe {
        let ext = plugin
            .extension::<ClapPluginParams>(CLAP_EXT_PARAMS)
            .unwrap();
        let mut info: ClapParamInfo = std::mem::zeroed();
        let found = (ext.count)(plugin.ptr());
        (0..found)
            .find_map(|i| {
                ((ext.get_info)(plugin.ptr(), i, &mut info) && info.id == id).then(|| {
                    CStr::from_ptr(info.name.as_ptr())
                        .to_string_lossy()
                        .into_owned()
                })
            })
            .unwrap_or_default()
    }
}

/// Plays the blocks of `values` (one value per event) and returns the restarts they asked for
/// and whether the latency moved.
fn play(plugin: &TestPlugin, id: u32, values: &[f64], input: &[f32]) -> (usize, bool) {
    let (restarts, latency) = (plugin.restart_requests(), plugin.latency());
    let (mut left, mut right) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for block in values.chunks(EVENTS_PER_BLOCK) {
        let step = BLOCK / EVENTS_PER_BLOCK;
        let events: Vec<_> = block
            .iter()
            .enumerate()
            .map(|(i, &v)| param_event((i * step) as u32, id, v))
            .collect();
        plugin.process_params(Some((input, input)), &mut left, &mut right, &events);
    }
    (
        plugin.restart_requests() - restarts,
        plugin.latency() != latency,
    )
}

/// Every (parameter, what moved) the plugin showed while swept.
fn sweep(info: &ClapPluginInfo, entry: &ClapPluginEntry) -> Vec<String> {
    let id = CString::new(info.plugin_id.as_str()).unwrap();
    let plugin = TestPlugin::new(entry, &id);
    let input: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
    let (mut left, mut right) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let keys: &[i16] = if info.kind() == crate::HostedKind::Instrument {
        &[48, 60, 67]
    } else {
        &[]
    };
    let audio = (info.kind() != crate::HostedKind::Instrument).then_some((&input[..], &input[..]));
    plugin.process(audio, &mut left, &mut right, keys);
    for _ in 0..8 {
        plugin.process(audio, &mut left, &mut right, &[]);
    }
    let mut found = Vec::new();
    for (id, min, max) in plugin.params() {
        let name = param_name(&plugin, id);
        if MAY_CHANGE_LATENCY
            .iter()
            .any(|&(p, n, _)| p == info.plugin_id && n == name)
        {
            continue;
        }
        let start = plugin.get_value(id).unwrap_or(min);
        let steps = SWEEP_BLOCKS * EVENTS_PER_BLOCK;
        let at = |i: usize| min + (max - min) * i as f64 / (steps - 1) as f64;
        let values: Vec<f64> = (0..steps)
            .map(at)
            .chain((0..steps).rev().map(at))
            .chain([start])
            .collect();
        let (restarts, latency_moved) = play(&plugin, id, &values, &input);
        if restarts > 0 || latency_moved {
            found.push(format!(
                "{} / {name} (id {id}): {restarts} restart requests, latency moved: {latency_moved}",
                info.plugin_id
            ));
        }
    }
    found
}

#[test]
#[ignore = "adversarial review check: run with --ignored, see AdversarialReviewGuide.md chapter 3"]
fn sweeping_every_bundled_parameter_never_restarts_or_changes_latency() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for file in bundled_plugin_files() {
        for info in plugins_in_file(&file).unwrap_or_default() {
            failures.extend(with_entry(&info, |entry| sweep(&info, entry)));
            checked += 1;
        }
    }
    assert!(checked >= 13, "only {checked} plugins swept");
    assert!(
        failures.is_empty(),
        "restarts or latency changes:\n{}",
        failures.join("\n")
    );
}
