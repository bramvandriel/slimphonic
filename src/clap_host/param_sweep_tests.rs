//! An adversarial-review check (Bram asked for this ignored test by name, 2026-12-22, against
//! the lean-test rule): no bundled plugin may restart or change its latency while an
//! automated parameter moves. A restart is a click in the song; the Parametric EQ once
//! restarted when an automated Low-pass crossed 12 kHz. Every parameter of every bundled
//! plugin, automatable or not (a knob edit reaches `process` too), is swept min to max, held
//! at max for 60 blocks (a plugin may wait before asking, the Limiter 250 ms) and swept back,
//! as sample-accurate events. It moves one parameter at a time from the defaults, so a restart
//! that needs two settings (the Sampler's Keys Keep Tempo with Stretch on) is out of its reach.
//!
//! `cargo test sweeping_ -- --ignored --nocapture` (`AdversarialReviewGuide.md`, chapter 3).

use super::concurrency_tests::with_entry;
use super::contract_tests::bundled_plugin_files;
use super::*;
use clap_test_host::{param_event, TestPlugin};

const BLOCK: usize = 256;
/// Blocks per direction of a sweep, events per block, and blocks held at the maximum.
const SWEEP_BLOCKS: usize = 8;
const EVENTS_PER_BLOCK: usize = 16;
const HOLD_BLOCKS: usize = 60;

/// `(plugin id, parameter name or None for the whole plugin, most restarts in that scope or
/// None for any number, why)`: what may restart a plugin or move its latency.
const MAY_RESTART: &[(&str, Option<&str>, Option<usize>, &str)] = &[
    (
        "com.slimphonic.parametric-eq",
        None,
        Some(1),
        "latches 2x latency once per activation",
    ),
    (
        "com.slimphonic.piano",
        Some("Polyphony"),
        Some(1),
        "the voice count is built at activate; `restart_asked` latches one request",
    ),
    (
        "com.slimphonic.limiter",
        Some("Lookahead"),
        Some(1),
        "its latency is Lookahead; `asked` latches one request after 250 ms steady",
    ),
    (
        "com.slimphonic.zuiver",
        Some("Mode"),
        None,
        "each Mode has its own latency and engine, published on every mode step",
    ),
    (
        "com.slimphonic.test-probe",
        Some("Restart Trigger"),
        Some(1),
        "its job is to call request_restart",
    ),
];

struct Rig<'a> {
    plugin: TestPlugin,
    /// The input of an audio effect; the others get notes and no input.
    audio: Option<(&'a [f32], &'a [f32])>,
}

impl Rig<'_> {
    /// One block, carrying `values` as events spread over its frames.
    fn block(&self, id: u32, values: &[f64]) {
        let (mut left, mut right) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let events: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(i, &v)| param_event((i * BLOCK / EVENTS_PER_BLOCK) as u32, id, v))
            .collect();
        self.plugin
            .process_params(self.audio, &mut left, &mut right, &events);
    }
}

/// One parameter's sweep; the restarts it asked for and whether the latency moved.
fn sweep_param(rig: &Rig, id: u32, min: f64, max: f64) -> (usize, bool) {
    let plugin = &rig.plugin;
    let (restarts, latency) = (plugin.restart_requests(), plugin.latency());
    let start = plugin.get_value(id).unwrap_or(min);
    let steps = SWEEP_BLOCKS * EVENTS_PER_BLOCK;
    let at = |i: usize| min + (max - min) * i as f64 / (steps - 1) as f64;
    let up: Vec<f64> = (0..steps).map(at).collect();
    for block in up.chunks(EVENTS_PER_BLOCK) {
        rig.block(id, block);
    }
    for _ in 0..HOLD_BLOCKS {
        rig.block(id, &[max]);
    }
    let down: Vec<f64> = (0..steps).rev().map(at).chain([start]).collect();
    for block in down.chunks(EVENTS_PER_BLOCK) {
        rig.block(id, block);
    }
    (
        plugin.restart_requests() - restarts,
        plugin.latency() != latency,
    )
}

/// Every way the plugin broke the rule while swept.
fn sweep(info: &ClapPluginInfo, entry: &ClapPluginEntry) -> Vec<String> {
    let id = CString::new(info.plugin_id.as_str()).unwrap();
    let is_effect = info.kind() == crate::HostedKind::Effect;
    let input: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
    let rig = Rig {
        plugin: TestPlugin::new(entry, &id),
        audio: is_effect.then_some((&input[..], &input[..])),
    };
    let (mut left, mut right) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let keys: &[i16] = if is_effect { &[] } else { &[48, 60, 67] };
    rig.plugin.process(rig.audio, &mut left, &mut right, keys);
    for _ in 0..8 {
        rig.plugin.process(rig.audio, &mut left, &mut right, &[]);
    }
    let entries: Vec<_> = MAY_RESTART
        .iter()
        .filter(|e| e.0 == info.plugin_id)
        .collect();
    let mut found = Vec::new();
    // Restarts counted per allow entry (its index), against its cap.
    let mut counted = vec![0usize; entries.len()];
    for (param, min, max) in rig.plugin.params() {
        let name = rig.plugin.param_name(param).unwrap_or_default();
        let (restarts, latency_moved) = sweep_param(&rig, param, min, max);
        let covering = entries.iter().position(|e| e.1.is_none_or(|n| n == name));
        match covering {
            Some(i) => counted[i] += restarts,
            None if restarts > 0 || latency_moved => found.push(format!(
                "{} / {name} (id {param}): {restarts} restart requests, latency moved: {latency_moved}",
                info.plugin_id
            )),
            None => {}
        }
    }
    for (e, &n) in entries.iter().zip(&counted) {
        if e.2.is_some_and(|cap| n > cap) {
            found.push(format!(
                "{} / {}: {n} restart requests, more than {} ({})",
                e.0,
                e.1.unwrap_or("whole plugin"),
                e.2.unwrap(),
                e.3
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
        let plugins = plugins_in_file(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for info in plugins {
            failures.extend(with_entry(&info, |entry| sweep(&info, entry)));
            checked += 1;
        }
    }
    let on_disk = bundled_plugin_files().len();
    assert!(
        checked >= on_disk,
        "only {checked} plugins in {on_disk} files"
    );
    assert!(
        failures.is_empty(),
        "restarts or latency changes:\n{}",
        failures.join("\n")
    );
}
