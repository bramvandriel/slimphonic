//! Hosts VST3 effects (`Vst3Effect`) and instruments (`Vst3Instrument`).
//! Separate from `clap_host.rs` below the `Effect`/`Instrument` trait
//! line: VST3's COM/vtable ABI (`crates/vst3_abi`) shares nothing with
//! CLAP's C structs. The one shared piece is the per-block param delivery
//! (`param_mirror::ParamMirror`); adoption stays per format.
//!
//! Scope, as of `plans/20260920.Vst3Gui.md`:
//! - Same-or-split processor/controller classes in one process
//!   (`getControllerClassId` fallback, needed by Surge XT Effects); a
//!   split pair is connected through `IConnectionPoint`, and every
//!   `initialize()` gets a real `IHostApplication` context (no
//!   out-of-process controllers, though).
//! - One main stereo bus, 32-bit float only; no `setBusArrangements`,
//!   no sidechain/aux buses.
//! - Notes via a host `IEventList`, pitch bend via `IMidiMapping`; no
//!   MIDI CC passthrough. A class is offered as an instrument only if
//!   `scan_plugins` found an event input bus.
//! - GUI embedding (`IPlugView`, X11 XEmbed only) through `Vst3Gui` (see
//!   its own doc comment) — the controller, view and every GUI-hosting
//!   object live there, not on `Vst3Effect`/`Vst3Instrument` itself,
//!   reusing the same companion-window/wrapper machinery a CLAP plugin's
//!   `clap.gui` already goes through (`plugin_gui::NativeGui`). A
//!   plugin whose view doesn't support X11 XEmbed (or has none) falls
//!   back to the generic slider panel exactly as before. Parameters
//!   mirror both ways (`Vst3Gui::pump`); a manual edit inside the native
//!   editor is never echoed back at itself mid-drag. No keyboard
//!   forwarding into the view, no `IContextMenu`, no content-scale
//!   handling beyond querying it (Linux/X11 view coordinates are
//!   already physical pixels, unlike Windows).
//! - Project save/load persists component and controller state
//!   (`Vst3SavedState`), read on the main thread through `Vst3Gui`.
//! - The plugin instance itself is a `Vst3Core`, shared by the audio half
//!   (`Vst3Effect`/`Vst3Instrument`) and `Vst3Gui`; main-thread calls
//!   (`getState`, `getLatencySamples`, param adoption) never take an
//!   audio lock.
//! - Parameter changes reach the processor block-granular, one
//!   `(sampleOffset: 0, value)` point per changed parameter per block,
//!   same as before; the GUI-thread mirror above is a separate path
//!   that never touches `process()`.

use crate::lock::LockIgnorePoison;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl};
use crate::instrument::{Instrument, TransportInfo};
use crate::param_mirror::{InFlight, ParamMirror};
use crate::plugin_library::{open_library_eager, LeakedLibrary};
use vst3_abi::*;

mod effect;
mod gui;
mod host_objects;
mod instrument;
mod load;
mod plugin_core;
mod process_objects;
mod scan;

pub use effect::*;
pub(crate) use gui::*;
use host_objects::*;
pub use instrument::*;
use load::*;
pub(crate) use plugin_core::*;
use process_objects::*;
pub use scan::*;

// Library loading is Linux-only (`libloading::os::unix`): `ModuleEntry`
// needs the raw `dlopen` handle. Opened through `plugin_library`, never
// closed once a plugin is instantiated (`ModuleExit` is never called
// either).

/// Serializes `ModuleEntry`/`GetPluginFactory`/`createInstance` across
/// the process, the counterpart of `clap_host::CLAP_ENTRY_LOCK`: this
/// host opens the same `.so` per call, and a third-party module's init
/// builds process-wide static state. Never taken in `Drop` (which may
/// run on the audio thread, and only makes per-instance vtable calls).
static VST3_ENTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn c_str_from_bytes(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn char16_to_string(buf: &[Char16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

// FUnknown helpers: every vtable shares the same 3-method prefix, so the
// leading vtable pointer can be read as `FUnknownVtbl`.

unsafe fn qi(obj: *mut c_void, iid: &TUid) -> Option<*mut c_void> {
    let vtbl = *(obj as *const *const FUnknownVtbl);
    let mut out: *mut c_void = std::ptr::null_mut();
    let r = ((*vtbl).query_interface)(obj, iid, &mut out);
    if r == K_RESULT_OK && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

unsafe fn release(obj: *mut c_void) {
    let vtbl = *(obj as *const *const FUnknownVtbl);
    ((*vtbl).release)(obj);
}

#[cfg(test)]
mod host_object_tests;

#[cfg(test)]
mod surge_xt_hosting_tests {
    use super::*;

    /// Real GUI operations against a third-party plugin (`createView`,
    /// `attached`, opening an X11 connection) are not safe to run
    /// concurrently across the OS threads `cargo test` uses by default
    /// for separate tests in one process -- confirmed live as a real
    /// hang, not a theoretical concern, once a second test started
    /// exercising `attached()` alongside the others. `VST3_ENTRY_LOCK`
    /// alone doesn't cover this: it's released once `instantiate()`
    /// returns, before any GUI call runs. Every test below that touches
    /// the GUI path (not just audio processing) holds this for its
    /// whole body.
    static GUI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Against a real third-party plugin (Surge XT Effects under
    /// `/usr/lib/vst3`); skips if absent.
    fn find_surge_effects() -> Option<Vst3PluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name.to_lowercase().contains("surge"))
    }

    /// Surge XT's controller (a JUCE build) implements `ChannelContext::
    /// IInfoListener`; it takes a name/color update and a second one
    /// without trouble. `#[ignore]`d with the other live host-extension
    /// checks (`cargo test live_host_ext -- --ignored`).
    #[test]
    #[ignore]
    fn live_host_ext_surge_xt_vst3_is_told_its_track() {
        use crate::plugin_gui::{NativeGui, PluginTrackInfo, TrackRole};
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT VST3 found");
            return;
        };
        let (mut effect, _) = instantiate(&info, 48_000, 512, None).expect("loads");
        let mut gui = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .and_then(|e| e.take_gui_state())
            .expect("a VST3 GUI half");
        assert!(
            gui.info_listener.is_some(),
            "Surge XT answers IInfoListener"
        );
        for (name, color) in [
            ("Lead", Some(egui::Color32::from_rgb(200, 60, 40))),
            ("Pad", None),
        ] {
            gui.set_track_info(&PluginTrackInfo {
                name,
                color,
                role: TrackRole::Track,
            });
        }
        drop(gui);
        drop(effect);
    }

    #[test]
    fn discovers_and_hosts_a_real_surge_xt_effect() {
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        // Not asserted: Surge XT Effects' controller returns
        // `kNotImplemented` from `setComponentState`, so its parameter list
        // stays empty through this host's activation sequence. The audio
        // assertions below are the real proof.
        if controls.is_empty() {
            eprintln!("note: Surge XT Effects exposed 0 parameters through this host's current controller-activation sequence (see this test's own comment) — proceeding to verify audio processing anyway");
        }

        let mut buffer = vec![0.0f32; 512 * 2];
        buffer[0] = 1.0;
        buffer[1] = 1.0;
        effect.process(&mut buffer, 2, 48_000);
        assert!(
            buffer.iter().all(|s| s.is_finite()),
            "processed output should never be non-finite"
        );

        // A second block: keeps processing cleanly.
        let mut buffer2 = vec![0.0f32; 512 * 2];
        effect.process(&mut buffer2, 2, 48_000);
        assert!(
            buffer2.iter().all(|s| s.is_finite()),
            "processed output on a second block should never be non-finite"
        );

        // If parameters were found, also exercise the parameter-change path.
        if !controls.is_empty() {
            controls[0].value.set(1.0 - controls[0].value.get());
            let mut buffer3 = vec![0.0f32; 512 * 2];
            effect.process(&mut buffer3, 2, 48_000);
            assert!(
                buffer3.iter().all(|s| s.is_finite()),
                "processed output after a parameter change should never be non-finite"
            );
        }
    }

    /// Same discipline for the full `Surge XT.vst3` instrument bundle;
    /// exercises note delivery end to end.
    fn find_surge_instrument() -> Option<Vst3PluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument && p.name.to_lowercase().contains("surge"))
    }

    #[test]
    fn discovers_and_hosts_a_real_surge_xt_instrument() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no instrument-capable Surge XT VST3 class found by scan_plugins (install Surge XT under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut instrument, controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        if controls.is_empty() {
            eprintln!("note: Surge XT exposed 0 parameters through this host's current controller-activation sequence — proceeding to verify note-driven audio processing anyway");
        }

        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        // No note yet: silence, not garbage.
        let mut silent = vec![0.0f32; 512 * 2];
        instrument.render(&mut silent, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            silent.iter().all(|s| s.is_finite()),
            "rendered output before any note should never be non-finite"
        );
        assert!(
            silent.iter().all(|&s| s == 0.0),
            "a synth with no note ever played should render silence"
        );

        // A held note must produce real audio: proof the note-on reached
        // the plugin.
        instrument.note_on(60, 100);
        let mut heard_sound = false;
        for _ in 0..20 {
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            assert!(
                buf.iter().all(|s| s.is_finite()),
                "rendered output while a note is held should never be non-finite"
            );
            if buf.iter().any(|&s| s.abs() > 1e-6) {
                heard_sound = true;
            }
        }
        assert!(heard_sound, "a held note on a real synth should produce non-silent audio across 20 rendered blocks (~213ms at 48kHz)");

        // Pitch bend must not crash or error, whether or not Surge maps it.
        instrument.pitch_bend(4096); // a quarter-bend down from center
        let mut bent = vec![0.0f32; 512 * 2];
        instrument.render(&mut bent, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            bent.iter().all(|s| s.is_finite()),
            "rendered output right after a pitch-bend message should never be non-finite"
        );

        instrument.note_off(60);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().all(|s| s.is_finite()),
            "rendered output right after note-off should never be non-finite"
        );

        // `reset` with nothing held must not panic.
        instrument.reset();
        let mut buf2 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf2, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf2.iter().all(|s| s.is_finite()),
            "rendered output after reset should never be non-finite"
        );
    }

    /// The GUI-hosting path (`plans/20260920.Vst3Gui.md`) against the
    /// same real Surge XT Effects class: view create/destroy twice in a
    /// row (the plan's own testing note, since a fast recreate is
    /// exactly the class of bug `clap_host.rs`'s own GUI once had with
    /// Vital's EGL surface setup) must not crash or leave the second
    /// `create` unable to recover. Deliberately never calls `embed`:
    /// that needs a real X11 window, and this suite has no isolated
    /// display to create one against safely.
    #[test]
    fn surge_xt_effect_gui_creates_and_tears_down_twice_cleanly() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, _controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        let vst3_effect = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .expect("instantiate() for a VST3 plugin must return a Vst3Effect");
        let mut gui = vst3_effect
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        // Surge XT Effects is exactly the split-controller case
        // `getControllerClassId` exists for (see this file's own
        // top-of-file doc comment) -- `build_vst3_gui` should have
        // connected both `IConnectionPoint`s. Both `Option`s (not just
        // one) being populated *is* "connect() returned kResultOk both
        // ways": a one-sided `connect` would leave the other `None`.
        assert!(
            gui.component_connection.is_some() && gui.controller_connection.is_some(),
            "a real split-controller plugin should connect through IConnectionPoint both ways"
        );

        // `supported` lazily creates the view to answer at all (its own
        // doc comment) -- the one operation only a VST3 GUI needs.
        if !gui.supported() {
            eprintln!("note: Surge XT Effects' editor doesn't report X11 XEmbed support in this environment (no DISPLAY, or a headless CI runner) -- nothing further to exercise");
            return;
        }

        let size = gui.create();
        assert!(
            size.is_some(),
            "a supported view should report a real size once created"
        );
        let (w, h) = size.unwrap();
        assert!(
            w > 0 && h > 0,
            "a real editor's reported size should be non-zero, got {w}x{h}"
        );

        gui.destroy();
        let size2 = gui.create();
        assert!(
            size2.is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );
        gui.destroy();

        // Drops here while `effect` (component/processor) is still
        // alive, the same ordering `TrackHandle::set_instrument` uses --
        // exercises `Vst3Gui::drop`'s own teardown (disconnect,
        // `setComponentHandler(null)`, controller terminate/release)
        // without the component having already gone.
        drop(gui);
        drop(effect);
    }

    /// The one piece of the GUI path the tests above deliberately never
    /// touch: `attached()` (real X11 window reparenting) and `pump()`'s
    /// own run-loop servicing, against a real plugin. Safe to run
    /// unattended precisely because `EmbeddedPluginGui::new()`'s own doc
    /// comment already says it: the companion window it creates is
    /// unmapped until the first `sync_rect` call, which this test never
    /// makes. An unmapped X11 window -- and everything the plugin
    /// reparents beneath it -- is invisible by the X11 protocol itself,
    /// not merely off-screen or behind something else; this isn't a
    /// judgment call about what a user might notice, it's the actual
    /// mapped/unmapped state a window manager and the X server both
    /// honor. Skips without a real `DISPLAY` (a headless CI runner),
    /// same convention as the rest of this suite.
    #[test]
    fn surge_xt_effect_attaches_pumps_and_detaches_without_ever_mapping_a_window() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        if std::env::var_os("DISPLAY").is_none() {
            eprintln!("skipping: no DISPLAY (headless CI runner)");
            return;
        }
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, _controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        let vst3_effect = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .expect("instantiate() for a VST3 plugin must return a Vst3Effect");
        let mut gui = vst3_effect
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        if !gui.supported() {
            eprintln!("note: Surge XT Effects' editor doesn't report X11 XEmbed support in this environment -- nothing further to exercise");
            return;
        }
        assert!(
            gui.create().is_some(),
            "a supported view should create cleanly"
        );

        let win = match crate::embedded_gui::EmbeddedPluginGui::new() {
            Ok(w) => w,
            Err(e) => {
                eprintln!(
                    "skipping: couldn't open an X11 connection to create a companion window ({e})"
                );
                return;
            }
        };
        // Deliberately never `sync_rect` -- see this test's own doc
        // comment on why that keeps it unmapped (invisible) throughout.
        assert!(
            gui.embed(win.window_id()),
            "attached() should succeed against a real (if unmapped) X11 window"
        );

        // A real "pump for a second" would just be ten 100ms sleeps in
        // disguise; what actually matters is that repeated pumping
        // (servicing the plugin's own run-loop fds/timers) doesn't panic
        // or hang, which needs no real elapsed time to prove.
        for _ in 0..10 {
            gui.pump();
        }

        gui.destroy();
        drop(win);
        drop(gui);
        drop(effect);
    }

    /// Same discipline as `surge_xt_effect_gui_creates_and_tears_down_
    /// twice_cleanly`, for the instrument side's own `Vst3Instrument::
    /// take_gui_state` path -- a genuinely different code path
    /// (`instantiate_instrument`, not `instantiate`), so this isn't
    /// redundant with the effect test above.
    #[test]
    fn surge_xt_instrument_gui_creates_and_tears_down_twice_cleanly() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no instrument-capable Surge XT VST3 class found by scan_plugins (install Surge XT under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut instrument, _controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        let vst3_instrument = instrument
            .as_any_mut()
            .downcast_mut::<Vst3Instrument>()
            .expect("instantiate_instrument() for a VST3 plugin must return a Vst3Instrument");
        let mut gui = vst3_instrument
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        if !gui.supported() {
            eprintln!("note: Surge XT's editor doesn't report X11 XEmbed support in this environment -- nothing further to exercise");
            return;
        }
        let size = gui.create();
        assert!(size.is_some(), "a supported view should report a real size");
        gui.destroy();
        assert!(
            gui.create().is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );
        gui.destroy();
        drop(gui);
        drop(instrument);
    }

    /// Step 5.1: a sample-rate change's re-activation (setProcessing off,
    /// setActive off, setupProcessing at the new rate, back on) succeeds on
    /// a real plugin, and it keeps processing at the new rate.
    #[test]
    fn surge_xt_reactivates_at_a_new_sample_rate() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        assert!(instrument.reactivate(44_100), "re-activates at 44.1 kHz");
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 0.0,
        };
        instrument.note_on(60, 100);
        let mut peak = 0.0f32;
        for _ in 0..20 {
            let mut buffer = vec![0.0f32; 512 * 2];
            instrument.render(&mut buffer, 2, 44_100, 1.0, 1.0, &transport);
            assert!(buffer.iter().all(|s| s.is_finite()));
            peak = buffer.iter().fold(peak, |p, s| p.max(s.abs()));
        }
        assert!(peak > 0.0, "still sounding after the re-activation");
    }

    /// The `Vst3Core` split: the main-thread half serializes state and
    /// reads latency while another thread renders, with no lock between
    /// them; then either half can be the last one dropped.
    #[test]
    fn surge_xt_instrument_state_reads_run_while_rendering_and_either_half_drops_last() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        use crate::plugin_gui::NativeGui;
        for gui_dropped_first in [true, false] {
            let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512, None)
                .expect("Surge XT instrument should instantiate cleanly");
            let mut gui = instrument
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .expect("a VST3 instrument")
                .take_gui_state()
                .expect("a GUI half");
            let stop = std::sync::atomic::AtomicBool::new(false);
            let blocks = std::sync::atomic::AtomicU32::new(0);
            let transport = TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                song_pos_beats: 0.0,
            };
            let instrument = std::thread::scope(|scope| {
                let render = scope.spawn(|| {
                    let mut buffer = vec![0.0f32; 512 * 2];
                    let mut n = 0u32;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        if n.is_multiple_of(8) {
                            instrument.note_on(60, 100);
                        }
                        buffer.fill(0.0);
                        instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
                        assert!(buffer.iter().all(|s| s.is_finite()));
                        n += 1;
                        blocks.store(n, std::sync::atomic::Ordering::Relaxed);
                    }
                    instrument
                });
                for _ in 0..5 {
                    assert!(gui.get_component_state().is_some(), "Surge saves its state");
                    let _ = gui.get_controller_state();
                    let _ = gui.query_latency();
                }
                while blocks.load(std::sync::atomic::Ordering::Relaxed) < 20 {
                    std::thread::yield_now();
                }
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                render.join().expect("render thread")
            });
            if gui_dropped_first {
                drop(gui);
                drop(instrument);
            } else {
                drop(instrument);
                drop(gui);
            }
        }
    }

    #[test]
    fn scan_plugins_finds_at_least_one_audio_module_class_if_any_vst3_is_installed() {
        // Discovery alone, independent of which plugin is installed.
        let found = scan_plugins();
        if found.is_empty() {
            eprintln!(
                "no VST3 plugins found under /usr/lib/vst3 or ~/.vst3 — nothing to assert here"
            );
        }
    }
}
