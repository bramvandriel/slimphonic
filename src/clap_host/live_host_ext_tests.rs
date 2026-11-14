//! Live checks of the host's `clap.track-info`, `clap.voice-info` and
//! `clap.param-indication` support against installed third-party CLAP
//! plugins: Surge XT (`/usr/lib/clap/Surge XT.clap`, `Surge XT
//! Effects.clap`) and Vital (`~/.clap/Vital.clap`). `#[ignore]`d (heavy
//! loads); run with `cargo test live_host_ext -- --ignored --nocapture
//! --test-threads=1`. Each test skips itself if its plugin is missing.
//!
//! As of Surge XT 1.3 and Vital 1.5 (probed by `live_host_ext_probe`):
//! both query the host's `clap.log`, `clap.track-info/1` and
//! `clap.voice-info`; plugin-side, Vital answers `clap.track-info`,
//! Surge XT answers `clap.voice-info`, and neither answers
//! `clap.param-indication`.

use super::*;

fn installed_surge(file: &str) -> Option<ClapPluginInfo> {
    let path = PathBuf::from("/usr/lib/clap").join(file);
    if !path.exists() {
        eprintln!("skipping: {} not installed", path.display());
        return None;
    }
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
}

fn installed_user_clap(file: &str) -> Option<ClapPluginInfo> {
    let path = PathBuf::from(std::env::var_os("HOME")?)
        .join(".clap")
        .join(file);
    if !path.exists() {
        eprintln!("skipping: {} not installed", path.display());
        return None;
    }
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
}

fn installed_vital() -> Option<ClapPluginInfo> {
    let vital = super::contract_tests::installed_vital();
    if vital.is_none() {
        eprintln!("skipping: Vital not installed in ~/.clap");
    }
    vital
}

fn load(info: &ClapPluginInfo) -> Box<dyn crate::instrument::Instrument> {
    instantiate_instrument(info, 48_000, 512).expect("loads").0
}

fn main_half(instrument: &mut Box<dyn crate::instrument::Instrument>) -> &mut ClapMainThread {
    instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .expect("a CLAP instrument")
        .main_thread_mut()
        .expect("main-thread half")
}

/// Which plugin-side extensions each installed plugin answers, printed.
#[test]
#[ignore]
fn live_host_ext_probe() {
    let plugins = [
        installed_surge("Surge XT.clap"),
        installed_surge("Surge XT Effects.clap"),
        installed_vital(),
    ];
    for info in plugins.into_iter().flatten() {
        let mut instrument = load(&info);
        let main = main_half(&mut instrument);
        let plugin = unsafe { &*main.core.plugin_ptr };
        let answers: Vec<&str> = [
            CLAP_EXT_TRACK_INFO,
            CLAP_EXT_TRACK_INFO_COMPAT,
            CLAP_EXT_VOICE_INFO,
            CLAP_EXT_PARAM_INDICATION,
            CLAP_EXT_PARAM_INDICATION_COMPAT,
        ]
        .into_iter()
        .filter(|id| unsafe { query_ext::<c_void>(plugin, main.core.plugin_ptr, id) }.is_some())
        .map(|id| std::str::from_utf8(&id[..id.len() - 1]).unwrap())
        .collect();
        eprintln!("{} ({}): {answers:?}", info.name, info.plugin_id);
    }
}

/// Surge XT implements `clap.voice-info`: the readout the instrument
/// wrapper shows comes from a valid answer (`1 <= count <= capacity`).
#[test]
#[ignore]
fn live_host_ext_surge_xt_reports_its_voices() {
    let Some(info) = installed_surge("Surge XT.clap") else {
        return;
    };
    let mut instrument = load(&info);
    let voices = main_half(&mut instrument)
        .voice_info()
        .expect("Surge XT answers clap.voice-info");
    eprintln!(
        "Surge XT voice-info: count {}, capacity {}, flags {:#x}",
        voices.voice_count, voices.voice_capacity, voices.flags
    );
    assert!((1..=voices.voice_capacity).contains(&voices.voice_count));
}

/// Vital implements `clap.track-info`: it is told its track through
/// `changed` (and may ask `get` back) without trouble, repeatedly.
#[test]
#[ignore]
fn live_host_ext_vital_is_told_its_track() {
    use crate::plugin_gui::{NativeGui, PluginTrackInfo, TrackRole};
    let Some(info) = installed_vital() else {
        return;
    };
    let mut instrument = load(&info);
    let main = main_half(&mut instrument);
    assert!(
        main.core.track_info_ext.is_some(),
        "Vital answers clap.track-info"
    );
    for (name, color, role) in [
        (
            "Lead",
            Some(egui::Color32::from_rgb(200, 60, 40)),
            TrackRole::Track,
        ),
        ("Pad", None, TrackRole::Track),
        ("Bus 1", None, TrackRole::Bus),
    ] {
        main.set_track_info(&PluginTrackInfo { name, color, role });
        assert_eq!(main.track_info_for_test().unwrap().name, name);
    }
}

/// The generic panel's inputs for a real plugin: Surge XT declares
/// `module` paths (so its panel gets headers), and its stepped params
/// answer `value_to_text`. Hidden ones are counted; the panel skips them
/// (`generic_control_list_tests`).
#[test]
#[ignore]
fn live_host_ext_surge_xt_params_carry_modules_flags_and_text() {
    let Some(info) = installed_surge("Surge XT.clap") else {
        return;
    };
    let (mut instrument, controls) = instantiate_instrument(&info, 48_000, 512).expect("loads");
    let modules: std::collections::BTreeSet<std::sync::Arc<str>> =
        controls.iter().map(|c| c.meta().module).collect();

    let hidden = controls.iter().filter(|c| c.flags().hidden()).count();
    let stepped = controls.iter().position(|c| c.flags().stepped());
    eprintln!(
        "Surge XT: {} params, {} modules, {hidden} hidden, first stepped {stepped:?}",
        controls.len(),
        modules.len()
    );
    assert!(modules.len() > 1, "module headers are present");
    let main = main_half(&mut instrument);
    if let Some(i) = stepped {
        let text = main.param_text(i, controls[i].value.get());
        eprintln!("{}: {text:?}", controls[i].name());
        assert!(text.is_some(), "a stepped param answers value_to_text");
    }
}

/// Surge XT Effects renames its parameters per effect type and says so
/// through `clap_host_params.rescan(INFO)`: switching the type changes
/// the controls' names, in every clone.
#[test]
#[ignore]
fn live_host_ext_surge_xt_effects_rename_params_on_a_type_switch() {
    let Some(info) = installed_surge("Surge XT Effects.clap") else {
        return;
    };
    let (mut effect, controls) = instantiate(&info, 48_000, 512).expect("loads");
    let names = |controls: &[EffectControl]| -> Vec<String> {
        controls.iter().map(|c| c.name().to_string()).collect()
    };
    let before = names(&controls);
    let type_index = controls
        .iter()
        .position(|c| c.has_name("FX Type"))
        .expect("an effect-type parameter");
    eprintln!(
        "FX Type {}..{}",
        controls[type_index].min(),
        controls[type_index].max()
    );
    let clap = effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap();
    let mut changed = 0;
    for value in 1..6 {
        controls[type_index]
            .value
            .set(controls[type_index].min() + value as f32);
        let mut block = vec![0.0f32; 512 * 2];
        crate::effects::Effect::process(clap, &mut block, 2, 48_000);
        let main = clap.main_thread_mut().unwrap();
        main.run_requested_main_thread_callback();
        main.apply_param_rescan(&controls);
        changed = names(&controls)
            .iter()
            .zip(&before)
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("type {value}: {changed} names differ from type 0");
        if changed > 0 {
            break;
        }
    }
    assert!(changed > 0, "a type switch renames parameters");
}

/// Plugins built against an older CLAP SDK answer some extensions only
/// under their draft ids, which the host looks up too (`query_ext_any`).
/// As of 2026-10-12: CHOW Tape Model answers only
/// `clap.context-menu.draft/0`, BYOD only `clap.preset-load.draft/2`,
/// OctaSine only `clap.voice-info.draft/0`. (Surge XT 1.3 answers no
/// `clap.context-menu` at all: its JUCE wrapper only uses the host's.)
#[test]
#[ignore]
fn live_host_ext_draft_only_extensions_are_found() {
    if let Some(info) = installed_user_clap("CHOWTapeModel.clap") {
        let mut plugin = load(&info);
        let main = main_half(&mut plugin);
        assert!(
            main.context_menu_supported(),
            "CHOW Tape Model's context menu"
        );
        for (kind, id) in [
            (clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL, 0),
            (
                clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_PARAM,
                main.core.param_ids[0],
            ),
        ] {
            let items = main.context_menu_populate(kind, id);
            eprintln!("CHOW Tape Model menu (kind {kind}): {} items", items.len());
        }
    }
    if let Some(info) = installed_user_clap("BYOD.clap") {
        let mut plugin = load(&info);
        assert!(
            main_half(&mut plugin).core.preset_load_ext.is_some(),
            "BYOD's preset-load"
        );
    }
    if let Some(info) = installed_user_clap("OctaSine v0.9.clap") {
        let mut plugin = load(&info);
        let voices = main_half(&mut plugin)
            .voice_info()
            .expect("OctaSine's voice-info");
        assert!((1..=voices.voice_capacity).contains(&voices.voice_count));
    }
}

/// `clap_host_state.mark_dirty` against real plugins: reloading a plugin's
/// own saved state (what a project open and an undo restore do) leaves its
/// dirty epoch alone, and a few hundred ms of main-thread service after it
/// (`on_main_thread`, fds, timers) count no change either, so an opened
/// project reads as saved. Prints each plugin's epoch after `init`.
#[test]
#[ignore]
fn live_host_ext_state_reload_is_not_unsaved_work() {
    use crate::plugin_gui::NativeGui;
    let plugins = [
        installed_vital(),
        installed_surge("Surge XT.clap"),
        installed_surge("Surge XT Effects.clap"),
        installed_user_clap("Odin2.clap"),
        installed_user_clap("OB-Xf.clap"),
    ];
    for info in plugins.into_iter().flatten() {
        let mut instrument = load(&info);
        let readouts = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("a CLAP instrument")
            .readouts();
        let main = main_half(&mut instrument);
        let after_init = readouts.state_dirty_epoch();
        let saved = main.save_state().expect("saves");
        assert!(main.load_state(&saved), "{}: reloads", info.name);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            main.service_attention(readouts.take_attention());
            main.pump();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("{}: dirty epoch {after_init} after init", info.name);
        assert_eq!(
            readouts.state_dirty_epoch(),
            after_init,
            "{}: a host reload is not a change",
            info.name
        );
    }
}

/// A requested restart while the instrument renders on another thread, the
/// way the clap-validator's lifecycle test cycles a plugin: the render
/// thread stops processing at its next block, the main thread deactivates,
/// activates (same rate and block size), starts and warms it up, and the
/// render thread processes again. Vital, Surge XT and Odin 2; the output
/// stays finite throughout and sounds again after the cycle.
#[test]
#[ignore]
fn live_host_ext_restart_while_rendering() {
    use crate::plugin_gui::RestartReport;
    use std::sync::atomic::AtomicU64;
    let plugins = [
        installed_vital(),
        installed_surge("Surge XT.clap"),
        installed_user_clap("Odin2.clap"),
    ];
    for info in plugins.into_iter().flatten() {
        let mut instrument = load(&info);
        let readouts = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("a CLAP instrument")
            .readouts();
        let track = crate::audio::TrackHandle::new(1);
        track.set_instrument(Some(instrument));
        let heartbeat = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        // (block, peak) for every block, and whether any sample wasn't finite.
        let peaks = Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
        let not_finite = Arc::new(AtomicBool::new(false));
        let render = {
            let (track, heartbeat, stop, peaks, not_finite) = (
                track.clone(),
                heartbeat.clone(),
                stop.clone(),
                peaks.clone(),
                not_finite.clone(),
            );
            std::thread::spawn(move || {
                let mut out = vec![0.0f32; 2 * 512];
                while !stop.load(Ordering::Relaxed) {
                    out.fill(0.0);
                    crate::lock::as_audio_thread(|| {
                        track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0)
                    });
                    if out.iter().any(|s| !s.is_finite()) {
                        not_finite.store(true, Ordering::Relaxed);
                    }
                    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    peaks.lock_ignore_poison().push(peak);
                    heartbeat.fetch_add(1, Ordering::Relaxed);
                    // About real time for 512 frames at 48 kHz.
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            })
        };
        let wait_blocks = |n: usize| {
            let target = peaks.lock_ignore_poison().len() + n;
            while peaks.lock_ignore_poison().len() < target {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        track.note_on(60, 100);
        wait_blocks(30);
        let before = peaks.lock_ignore_poison().len();

        // What the plugin's `request_restart` does: flags it.
        readouts.request_attention(crate::plugin_readouts::ATTENTION_RESTART);
        assert!(readouts.take_attention() & crate::plugin_readouts::ATTENTION_RESTART != 0);
        let started = std::time::Instant::now();
        let report = track.service_instrument_restart(Some(&heartbeat));
        let took = started.elapsed();
        assert!(
            matches!(report, Some(RestartReport::Restarted { .. })),
            "{}: {report:?}",
            info.name
        );
        let during = peaks.lock_ignore_poison().len() - before;

        track.note_off(60);
        track.note_on(64, 100);
        wait_blocks(60);
        stop.store(true, Ordering::Relaxed);
        render.join().expect("the render thread ran clean");
        let peaks = peaks.lock_ignore_poison().clone();
        let after = &peaks[before + during + 5..];
        let after_peak = after.iter().fold(0.0f32, |m, p| m.max(*p));
        println!(
            "{}: restart took {took:?} ({during} blocks rendered meanwhile), {report:?}, \
             peak before {:.3}, after {after_peak:.3}",
            info.name,
            peaks[..before].iter().fold(0.0f32, |m, p| m.max(*p)),
        );
        assert!(!not_finite.load(Ordering::Relaxed), "{}: finite", info.name);
        assert!(
            after_peak > 1e-4,
            "{}: sounds again after the cycle",
            info.name
        );
        drop(track);
    }
}

/// A thread that loads `info`, reports it loaded, and drops it (on the same
/// thread, as CLAP requires) once told to.
fn holder(
    info: &ClapPluginInfo,
) -> (
    std::thread::JoinHandle<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let info = info.clone();
    let (loaded_tx, loaded_rx) = std::sync::mpsc::channel();
    let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let instrument = load(&info);
        loaded_tx.send(()).unwrap();
        drop_rx.recv().unwrap();
        drop(instrument);
    });
    (thread, loaded_rx, drop_tx)
}

/// CLAP's half of `vst3_host::live_surge_xt_vst3_load_racing_the_last_drop_
/// never_hangs`: Surge XT's CLAP is JUCE too (clap-juce-extensions), with
/// the same shared message thread. One thread drops the last instance
/// while another's load, held back behind `plugin_library::
/// lock_module_entry`, is let in at a swept offset into that drop. Unlike
/// the VST3 race, this one did not hang with `destroy` outside the lock
/// either (four runs, 2026-10-16, Surge XT 1.3): a guard for the rule, not
/// a reproduced bug.
#[test]
#[ignore = "needs Surge XT's CLAP; run with --ignored"]
fn live_surge_xt_clap_load_racing_the_last_drop_never_hangs() {
    let Some(info) = installed_surge("Surge XT.clap") else {
        return;
    };
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // How long a drop takes, to sweep the release across it.
        let (probe, loaded, drop_it) = holder(&info);
        loaded.recv().unwrap();
        let started = std::time::Instant::now();
        drop_it.send(()).unwrap();
        probe.join().unwrap();
        let drop_us = started.elapsed().as_micros().max(1) as u64;
        let mut rng = xorshift::XorShift64Star::new(7);
        let (mut last, loaded, mut drop_last) = holder(&info);
        loaded.recv().unwrap();
        for _ in 0..60 {
            let entry = crate::plugin_library::lock_module_entry();
            let (next, next_loaded, drop_next) = holder(&info);
            std::thread::sleep(std::time::Duration::from_millis(5));
            drop_last.send(()).unwrap();
            let offset_us = rng.next_u64() % (drop_us + drop_us / 4);
            std::thread::sleep(std::time::Duration::from_micros(offset_us));
            drop(entry);
            last.join().unwrap();
            next_loaded.recv().unwrap();
            (last, drop_last) = (next, drop_next);
        }
        drop_last.send(()).unwrap();
        last.join().unwrap();
        let _ = done_tx.send(());
    });
    match done_rx.recv_timeout(std::time::Duration::from_secs(600)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("a CLAP load racing the last instance's drop hung for 600 s")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("the race panicked"),
    }
}

/// Which installed CLAP plugins embed on X11 and which only float (their
/// own window, `NativeGui::external_window`), printed: the survey behind
/// the wrapper's window button.
#[test]
#[ignore = "loads every installed CLAP plugin; run with --ignored --nocapture"]
fn live_gui_apis_of_installed_plugins() {
    for info in scan_plugins() {
        let answer =
            |main: &mut ClapMainThread| (main.gui_supported(), main.gui_is_external_window());
        let apis = if info.kind() == crate::HostedKind::Instrument {
            instantiate_instrument(&info, 48_000, 512)
                .ok()
                .map(|(mut instrument, _)| answer(main_half(&mut instrument)))
        } else {
            instantiate(&info, 48_000, 512).ok().map(|(mut effect, _)| {
                let effect = effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap();
                answer(effect.main_thread_mut().expect("main half"))
            })
        };
        match apis {
            Some((embeds, floats_only)) => eprintln!(
                "{} ({}): embeds {embeds}, floating only {floats_only}",
                info.name, info.plugin_id
            ),
            None => eprintln!("{}: does not load", info.name),
        }
    }
}

/// Export: Surge XT (CLAP) plays a note through an offline render with
/// `clap.render` set to OFFLINE, and comes back to REALTIME.
#[test]
#[ignore]
fn live_host_ext_surge_xt_renders_offline() {
    let Some(info) = installed_surge("Surge XT.clap") else {
        return;
    };
    let mut instrument = load(&info);
    let main = main_half(&mut instrument);
    eprintln!(
        "Surge XT clap.render hard real-time: {}",
        main.core.has_hard_realtime_requirement()
    );
    let samples = crate::app_export::live_support::render_note_offline(instrument);
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    eprintln!(
        "Surge XT offline render: {} samples, peak {peak}",
        samples.len()
    );
    assert!(samples.iter().all(|s| s.is_finite()));
    assert!(peak > 0.001, "the note is heard");
}
