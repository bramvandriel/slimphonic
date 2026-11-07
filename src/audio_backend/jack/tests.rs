use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use super::api::{
    library_candidates, resolve, JACK_FAILURE, JACK_NAME_NOT_UNIQUE, JACK_NO_START_SERVER,
    JACK_USE_EXACT_NAME,
};
use super::client::{client_name, open_with, Client, ClientKind};
use super::JackBackend;
use crate::audio_backend::AudioBackend;

extern "C" fn dummy() {}

const REQUIRED: &[&str] = &[
    "jack_client_open",
    "jack_client_close",
    "jack_activate",
    "jack_deactivate",
    "jack_get_sample_rate",
    "jack_get_buffer_size",
    "jack_set_buffer_size",
    "jack_port_register",
    "jack_port_unregister",
    "jack_port_get_buffer",
    "jack_port_name",
    "jack_port_by_name",
    "jack_get_ports",
    "jack_free",
    "jack_connect",
    "jack_disconnect",
    "jack_port_get_all_connections",
    "jack_port_get_latency_range",
    "jack_set_process_callback",
    "jack_set_buffer_size_callback",
    "jack_set_sample_rate_callback",
    "jack_set_xrun_callback",
    "jack_on_shutdown",
    "jack_set_latency_callback",
    "jack_set_port_registration_callback",
    "jack_set_freewheel_callback",
    "jack_set_error_function",
    "jack_get_client_name",
];
const OPTIONAL: &[&str] = &["jack_get_cycle_times", "jack_get_version_string"];

fn table(names: &[&'static str]) -> HashMap<&'static str, *const c_void> {
    names
        .iter()
        .map(|n| (*n, dummy as extern "C" fn() as *const c_void))
        .collect()
}

#[test]
fn every_required_symbol_present_resolves() {
    let t = table(REQUIRED);
    let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
    assert!(fns.get_cycle_times.is_none() && fns.get_version_string.is_none());
}

#[test]
fn a_missing_required_symbol_names_it() {
    let mut t = table(REQUIRED);
    t.remove("jack_set_xrun_callback");
    let err = resolve(&|n| t.get(n).copied()).err().expect("fails");
    assert!(err.contains("jack_set_xrun_callback"), "{err}");
}

#[test]
fn a_missing_optional_symbol_is_none() {
    let mut names = REQUIRED.to_vec();
    names.push(OPTIONAL[0]);
    let t = table(&names);
    let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
    assert!(fns.get_cycle_times.is_some());
    assert!(fns.get_version_string.is_none());
}

#[test]
fn library_candidates_prefer_the_pipewire_path() {
    let c = library_candidates();
    assert!(c[0]
        .to_string_lossy()
        .contains("/pipewire-0.3/jack/libjack.so.0"));
    assert_eq!(c.last().unwrap().to_string_lossy(), "libjack.so.0");
}

#[test]
fn the_client_name_rule() {
    assert_eq!(client_name(ClientKind::App), ("Slimphonic", true));
    assert_eq!(client_name(ClientKind::Smoke), ("Slimphonic Smoke", false));
    assert_eq!(client_name(ClientKind::Probe), ("Slimphonic Probe", false));
}

#[test]
fn an_app_name_collision_retries_without_exact_naming() {
    let mut calls: Vec<c_int> = Vec::new();
    let result = open_with(ClientKind::App, &mut |_, options| {
        calls.push(options);
        if options & JACK_USE_EXACT_NAME != 0 {
            (None, JACK_FAILURE | JACK_NAME_NOT_UNIQUE)
        } else {
            (Some(7), 0)
        }
    });
    assert_eq!(result, Ok((7, true)));
    assert_eq!(
        calls,
        vec![
            JACK_NO_START_SERVER | JACK_USE_EXACT_NAME,
            JACK_NO_START_SERVER
        ]
    );
}

#[test]
fn a_probe_collision_is_not_retried_and_other_failures_err() {
    let mut n = 0;
    let r = open_with::<u8>(ClientKind::Probe, &mut |_, _| {
        n += 1;
        (None, JACK_FAILURE | JACK_NAME_NOT_UNIQUE)
    });
    assert!(r.is_err() && n == 1);
    let r = open_with::<u8>(ClientKind::App, &mut |_, _| (None, JACK_FAILURE));
    assert!(r.unwrap_err().contains("Slimphonic"));
}

fn live_enabled() -> bool {
    std::env::var("SLIMPHONIC_JACK_LIVE").is_ok_and(|v| v == "1")
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_open_read_rate_and_quantum_close() {
    if !live_enabled() {
        return;
    }
    let client = Client::open(ClientKind::Probe).expect("opens");
    let (rate, quantum) = (client.sample_rate(), client.buffer_size());
    println!(
        "[jack live] name {:?} rate {rate} quantum {quantum} version {:?} lib {}",
        client.name(),
        client.server_version(),
        client.api().library_path
    );
    assert_eq!(rate, 48000);
    assert_ne!(quantum, 0);
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_devices_lists_the_server() {
    if !live_enabled() {
        return;
    }
    let backend = JackBackend::new().expect("starts");
    let devices = backend.devices().expect("lists");
    println!(
        "[jack live] devices {devices:?} report {:?}",
        backend.report()
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].rates, vec![devices[0].preferred_rate]);
    let report = backend.report();
    assert!(report.library_path.is_some() && report.server.is_some());
}
