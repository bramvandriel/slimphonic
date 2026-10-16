//! Hosts VST3 effects (`Vst3Effect`) and instruments (`Vst3Instrument`).
//! Separate from `clap_host.rs` below the `Effect`/`Instrument` trait
//! line: VST3's COM/vtable ABI (`crates/vst3_abi`) shares nothing with
//! CLAP's C structs. The shared pieces are the per-block param delivery
//! (`param_mirror::ParamMirror`), the adoption rule for a value the plugin
//! itself reports, and the dirty-param read (`plugin_readouts::
//! DirtyParamCursor`); the controller's own adoption rule is VST3's.
//!
//! Scope, as of `plans/20260920.Vst3Gui.md`:
//! - Same-or-split processor/controller classes in one process
//!   (`getControllerClassId` fallback, needed by Surge XT Effects); a
//!   split pair is connected through `IConnectionPoint`, and every
//!   `initialize()` gets a real `IHostApplication` context (no
//!   out-of-process controllers, though).
//! - 32-bit float only. Buses (`bus_layout.rs`): `setBusArrangements`
//!   asks for stereo in/out (mono in if declared mono; a mono output is
//!   accepted and duplicated), main in/out, an aux second input (the
//!   slot's sidechain) and event input 0 are activated, every other bus
//!   is switched off; `process` gets a real buffer for every declared bus.
//! - Notes via a host `IEventList` (channel, release velocity, `kIsLive`;
//!   `noteId` -1). CC and pitch bend via the `IMidiMapping` table
//!   (`midi_map.rs`: 16 channels x 130 controllers on event bus 0, re-read
//!   on `kMidiCCAssignmentChanged`), as parameter points at their frame
//!   offsets; channel pressure not yet (nothing in the app produces it).
//!   JUCE's "MIDI CC" proxy parameters, and any other table target that
//!   can't be automated, are hidden. A class is offered as an instrument
//!   when its sub-categories say "Instrument" (`scan::is_instrument_class`;
//!   an event input bus decides only for a class with none).
//! - Scan and module (`scan.rs`, `module.rs`, `module_info.rs`): a bundle's
//!   `moduleinfo.json` lists it without a load; `ModuleEntry` once per module,
//!   `IPluginFactory3::setHostContext`, never `ModuleExit`.
//! - GUI embedding (`IPlugView`, X11 XEmbed only) through `Vst3Gui` (see
//!   its own doc comment) — the controller, view and every GUI-hosting
//!   object live there, not on `Vst3Effect`/`Vst3Instrument` itself,
//!   reusing the same companion-window/wrapper machinery a CLAP plugin's
//!   `clap.gui` already goes through (`plugin_gui::NativeGui`). A
//!   plugin whose view doesn't support X11 XEmbed (or has none) falls
//!   back to the generic slider panel exactly as before. Parameters
//!   mirror both ways (`Vst3Gui::pump`); a manual edit inside the native
//!   editor is never echoed back at itself mid-drag. The editor (V9):
//!   the display scale through `setContentScaleFactor` before its size is
//!   read (sizes stay physical pixels, as CLAP's `set_scale`); `canResize`
//!   decides whether the wrapper resizes it (`checkSizeConstraint` first,
//!   `onSize` only for a changed size and never before `attached`); a
//!   `resizeView` is granted on the main thread with one `onSize`, a nested
//!   one refused (`ViewSizing`); `onFocus` follows the wrapper's focus. No
//!   keyboard forwarding into the view, no `IContextMenu`.
//! - `restartComponent`, every flag (`restart.rs`): latency, I/O,
//!   prefetch and reload changes cycle the plugin on the suspend handshake
//!   CLAP's restart uses (`plugin_restart`), a reload in place with a state
//!   round trip; the parameter, MIDI-mapping and title flags are handled on
//!   the main thread with no cycle.
//! - Project save/load persists component and controller state
//!   (`Vst3SavedState`), read on the main thread through `Vst3Gui`.
//! - The plugin instance itself is a `Vst3Core`, shared by the audio half
//!   (`Vst3Effect`/`Vst3Instrument`) and `Vst3Gui`; main-thread calls
//!   (`getState`, `getLatencySamples`, param adoption) never take an
//!   audio lock.
//! - Parameter changes reach the processor as one queue per changed
//!   parameter: a host value at offset 0, then any MIDI points at their
//!   own offsets (at most `MAX_POINTS_PER_QUEUE`, one shared preallocated
//!   pool); the GUI-thread mirror above is a separate path that never
//!   touches `process()`.
//! - Output parameter changes (`ParamChangesObj::for_output`, one queue
//!   and one point per parameter, preallocated; an unknown id or a
//!   non-finite value refused): the last value per parameter is kept for
//!   the main thread (`ProcessorOutput`) and its id queued ahead of the
//!   round-robin poll; `Vst3Gui` adopts it into the control and the
//!   controller and records it as delivered, so it is never sent back.
//!   The warm-up block's report is where the controls start. Event
//!   output buses stay off.
//! - Parameter presentation (`param_info.rs`): step counts, lists, program
//!   changes (hidden) and units (`IUnitInfo`, as module paths) from each
//!   `ParameterInfo`; value text both ways through the controller. A
//!   `kIsBypass` parameter is the effect slot's Bypass
//!   (`effects::EffectSlot::own_bypass`).

use crate::lock::LockIgnorePoison;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl};
use crate::instrument::{Instrument, TransportInfo};
use crate::param_mirror::{InFlight, ParamEvent, ParamMirror};
use crate::plugin_library::{open_library_eager, LeakedLibrary};
use vst3_abi::*;

mod bus_layout;
mod effect;
mod gui;
mod host_objects;
mod instrument;
mod load;
mod midi_map;
mod module;
mod module_info;
mod param_info;
mod plugin_core;
mod process_objects;
mod restart;
mod scan;

use bus_layout::*;
pub use effect::*;
pub(crate) use gui::*;
use host_objects::*;
pub use instrument::*;
use load::*;
use midi_map::*;
use param_info::*;
pub(crate) use plugin_core::*;
use process_objects::*;
use restart::*;
pub use scan::*;

// Library loading is Linux-only (`libloading::os::unix`): `ModuleEntry`
// needs the raw `dlopen` handle. Opened through `plugin_library`, never
// closed once a plugin is instantiated (`ModuleExit` is never called
// either).

/// Serializes, across the process, the calls that create a plugin's
/// component and controller (`ModuleEntry`/`GetPluginFactory`/
/// `createInstance`, in a load or a scan) and those that tear them down
/// (`Vst3Core`'s and `Vst3Gui`'s `Drop`). The counterpart of
/// `clap_host::CLAP_ENTRY_LOCK`: this host opens the same `.so` per call,
/// and a module's init builds process-wide static state. The VST3 spec
/// puts all of these on the one UI thread, and JUCE plugins depend on it:
/// when a module's last instance goes, its shared message thread sets
/// `quitMessagePosted` while it stops, and a `createInstance` on another
/// thread in that window starts a new message thread under the same,
/// never re-created `MessageManager`, whose posts are then all refused,
/// so every later `MessageManagerLock` spins forever (Surge XT,
/// `live_surge_xt_vst3_load_racing_the_last_drop_never_hangs`). The app
/// does all of this on its GUI thread, where it is uncontended; the
/// parallel test threads are what it orders. Not taken around an editor
/// view (see `Vst3Gui`'s `NativeGui::destroy`), nor on the audio thread,
/// which never creates or drops a plugin.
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
mod bus_tests;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod fake_plugin;
#[cfg(test)]
mod host_object_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod midi_tests;
#[cfg(test)]
mod output_param_tests;
#[cfg(test)]
mod param_presentation_tests;
#[cfg(test)]
mod transport_tests;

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
    /// `/usr/lib/vst3`); skips if absent. By its exact name: "Surge XT", the
    /// instrument, also contains "surge" and scans first.
    fn find_surge_effects() -> Option<Vst3PluginInfo> {
        let info = scan_plugins()
            .into_iter()
            .find(|p| p.name == "Surge XT Effects")?;
        assert!(!info.is_instrument, "Surge XT Effects is an effect");
        Some(info)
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
            ..Default::default()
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
    /// same real Surge XT Effects class, on one instance:
    /// - view create/destroy twice in a row (the plan's own testing note,
    ///   since a fast recreate is exactly the class of bug `clap_host.rs`'s
    ///   own GUI once had with Vital's EGL surface setup) must not crash
    ///   or leave the second `create` unable to recover;
    /// - then `attached()` (real X11 window reparenting) and `pump()`'s
    ///   own run-loop servicing. Safe to run unattended because
    ///   `EmbeddedPluginGui::new()`'s companion window stays unmapped
    ///   until the first `sync_rect` call, which this test never makes:
    ///   an unmapped X11 window, and everything the plugin reparents
    ///   beneath it, is invisible by the X11 protocol itself. Skipped
    ///   without a real `DISPLAY` (a headless CI runner).
    #[test]
    fn surge_xt_effect_gui_recreates_then_attaches_and_pumps_without_mapping_a_window() {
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

        let size = gui.create(1.0);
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
        let size2 = gui.create(1.0);
        assert!(
            size2.is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );

        let win = if std::env::var_os("DISPLAY").is_none() {
            eprintln!("note: no DISPLAY (headless CI runner) -- not attaching");
            None
        } else {
            crate::embedded_gui::EmbeddedPluginGui::new()
                .map_err(|e| {
                    eprintln!(
                        "note: couldn't open an X11 connection to create a companion window ({e})"
                    )
                })
                .ok()
        };
        if let Some(win) = &win {
            // Deliberately never `sync_rect`: see the doc comment on why
            // that keeps it unmapped (invisible) throughout.
            assert!(
                gui.embed(win.window_id()),
                "attached() should succeed against a real (if unmapped) X11 window"
            );
            // Repeated pumping (servicing the plugin's own run-loop
            // fds/timers) must not panic or hang, which needs no real
            // elapsed time to prove.
            for _ in 0..10 {
                gui.pump();
            }
        }
        gui.destroy();
        drop(win);

        // Drops here while `effect` (component/processor) is still
        // alive, the same ordering `TrackHandle::set_instrument` uses --
        // exercises `Vst3Gui::drop`'s own teardown (disconnect,
        // `setComponentHandler(null)`, controller terminate/release)
        // without the component having already gone.
        drop(gui);
        drop(effect);
    }

    /// Same discipline as `surge_xt_effect_gui_recreates_then_attaches_
    /// and_pumps_without_mapping_a_window`, for the instrument side's own `Vst3Instrument::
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
        let size = gui.create(1.0);
        assert!(size.is_some(), "a supported view should report a real size");
        gui.destroy();
        assert!(
            gui.create(1.0).is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );
        gui.destroy();
        drop(gui);
        drop(instrument);
    }

    /// V9 live: Surge XT's editor (JUCE) at display scale 1.5 opens about
    /// 1.5 times its 1.0 size, not that squared (the host applies the
    /// scale once), then attaches, answers a host resize within the
    /// request, and takes focus changes. Measured 2026-10-16 on a 144-dpi
    /// X11 display: 1597x995 at 1.0, 2396x1493 at 1.5, the same as Surge
    /// XT's CLAP through `set_scale`; JUCE multiplies the host's factor
    /// with the desktop scale it reads itself (`Xft.dpi`), so at 1.0 it is
    /// already 1.5 times its logical size. Needs a display; the companion
    /// window stays unmapped.
    #[test]
    #[ignore = "needs Surge XT's VST3 and an X11 display"]
    fn live_surge_xt_vst3_editor_scales_once_resizes_and_takes_focus() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT VST3");
            return;
        };
        let Some(win) = std::env::var_os("DISPLAY")
            .and_then(|_| crate::embedded_gui::EmbeddedPluginGui::new().ok())
        else {
            eprintln!("skipping: no X11 display");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("Surge XT loads");
        let mut gui = instrument
            .as_any_mut()
            .downcast_mut::<Vst3Instrument>()
            .and_then(Vst3Instrument::take_gui_state)
            .expect("a Vst3Gui");
        assert!(gui.supported());
        let at_one = gui.create(1.0).expect("a size at 1.0");
        gui.destroy();
        let at_one_and_a_half = gui.create(1.5).expect("a size at 1.5");
        let ratio = at_one_and_a_half.0 as f64 / at_one.0 as f64;
        eprintln!(
            "Surge XT: {at_one:?} at scale 1.0, {at_one_and_a_half:?} at 1.5 (x{ratio:.2}), \
             resizable: {}",
            gui.can_resize()
        );
        assert!(
            (1.3..=1.7).contains(&ratio),
            "the scale is applied once: x{ratio:.2}"
        );
        assert!(gui.embed(win.window_id()));
        for _ in 0..10 {
            gui.pump();
        }
        if gui.can_resize() {
            let request = (at_one_and_a_half.0 * 4 / 5, at_one_and_a_half.1 * 4 / 5);
            let answer = gui.set_size(request.0, request.1);
            eprintln!("Surge XT: asked {request:?}, answered {answer:?}");
            if let Some(answer) = answer {
                assert!(answer.0 <= request.0 && answer.1 <= request.1);
                assert_eq!(gui.set_size(request.0, request.1), Some(answer));
            }
        }
        gui.set_focus(true);
        gui.pump();
        gui.hide();
        gui.pump();
        eprintln!("Surge XT: pending resize {:?}", gui.take_pending_resize());
        gui.destroy();
        drop(win);
        drop(gui);
        drop(instrument);
    }

    fn open_fd_count() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .expect("/proc/self/fd")
            .count()
    }

    /// Surge XT's effect and instrument, each created, its editor opened
    /// (attached to an unmapped companion window when there is a display),
    /// pumped, closed, and both halves dropped, five times over: from the
    /// second round on, no fds are left behind (the host frame, its run
    /// loop's fd watches and handlers all go with the `Vst3Gui`). The first
    /// round is the baseline, since a module's first load opens what it
    /// keeps for the process. Run alone (`--test-threads=1`): it counts
    /// every fd in the process. Surge (JUCE) unregisters its handlers in
    /// `removed()`, so this guards the real teardown path; a plugin that
    /// never unregisters is `dropping_a_vst3_gui_releases_its_frame_
    /// handlers_and_fd_watches`.
    #[test]
    #[ignore = "needs Surge XT's VST3 and a quiet process; run with --ignored --test-threads=1"]
    fn live_surge_xt_vst3_create_edit_drop_cycles_leave_no_fds() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();
        let (Some(effect_info), Some(instrument_info)) =
            (find_surge_effects(), find_surge_instrument())
        else {
            eprintln!("skipping: no Surge XT VST3");
            return;
        };
        let cycle = || {
            let win = std::env::var_os("DISPLAY")
                .and_then(|_| crate::embedded_gui::EmbeddedPluginGui::new().ok());
            let edit = |gui: &mut Vst3Gui| {
                if gui.supported() && gui.create(1.0).is_some() {
                    if let Some(win) = &win {
                        assert!(gui.embed(win.window_id()));
                    }
                    for _ in 0..10 {
                        gui.pump();
                    }
                    gui.destroy();
                }
            };
            let (mut effect, _) = instantiate(&effect_info, 48_000, 512, None).unwrap();
            let mut gui = effect
                .as_any_mut()
                .downcast_mut::<Vst3Effect>()
                .unwrap()
                .take_gui_state()
                .unwrap();
            edit(&mut gui);
            drop(gui);
            drop(effect);
            let (mut instrument, _) =
                instantiate_instrument(&instrument_info, 48_000, 512, None).unwrap();
            let mut gui = instrument
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .unwrap()
                .take_gui_state()
                .unwrap();
            edit(&mut gui);
            drop(gui);
            drop(instrument);
            drop(win);
        };
        cycle();
        let baseline = open_fd_count();
        let mut counts = Vec::new();
        for _ in 0..4 {
            cycle();
            counts.push(open_fd_count());
        }
        eprintln!("open fds: baseline {baseline}, then {counts:?}");
        assert!(
            counts.iter().all(|&n| n <= baseline),
            "fds grew: baseline {baseline}, then {counts:?}"
        );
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
            ..Default::default()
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

    /// JUCE runs `prepareToPlay` inside `setActive(true)`, so the host must
    /// call `setupProcessing` first or the plugin is prepared for its
    /// 44.1 kHz default: a held A4 at 48 kHz would read about 479 Hz.
    #[test]
    #[ignore = "needs Surge XT VST3 installed"]
    fn surge_xt_instrument_plays_in_tune_at_48k() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            ..Default::default()
        };
        instrument.note_on(69, 100);
        let hz = held_note_hz(instrument.as_mut(), &transport);
        eprintln!("measured fundamental: {hz:.2} Hz");
        assert!(
            (hz - 440.0).abs() < 4.4,
            "A4 should read 440 Hz, read {hz:.2} Hz"
        );
    }

    /// The fundamental of what `instrument` plays over about a second at
    /// 48 kHz (a note already started): past the attack, the
    /// autocorrelation peak between 200 and 1000 Hz, refined by parabolic
    /// interpolation.
    fn held_note_hz(instrument: &mut dyn Instrument, transport: &TransportInfo) -> f64 {
        let mut mono = Vec::new();
        for _ in 0..94 {
            let mut buffer = vec![0.0f32; 512 * 2];
            instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, transport);
            mono.extend(buffer.chunks(2).map(|f| f[0]));
        }
        let x = &mono[12_000..];
        let n = x.len() - 1_000;
        let corr = |lag: usize| -> f64 { (0..n).map(|i| x[i] as f64 * x[i + lag] as f64).sum() };
        let (lo, hi) = (48, 240);
        let values: Vec<f64> = (lo - 1..=hi + 1).map(corr).collect();
        let best = (1..values.len() - 1)
            .filter(|&i| values[i] >= values[i - 1] && values[i] >= values[i + 1])
            .max_by(|&a, &b| values[a].total_cmp(&values[b]))
            .expect("a correlation peak");
        let (a, b, c) = (values[best - 1], values[best], values[best + 1]);
        let lag = (lo - 1 + best) as f64 + 0.5 * (a - c) / (a - 2.0 * b + c);
        48_000.0 / lag
    }

    /// V6 live: Surge XT's VST3 (JUCE) maps the mod wheel and pitch bend to
    /// its "MIDI CC c|n" proxy parameters through `IMidiMapping`; the
    /// proxies (about 2000) are hidden, and a full pitch bend, sent as
    /// points on its proxy, raises a held A4 by Surge's default range of
    /// two semitones.
    #[test]
    #[ignore = "needs Surge XT VST3 installed"]
    fn surge_xt_vst3_maps_mod_wheel_and_pitch_bend_and_hides_its_proxies() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        let (mut instrument, controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        let hidden = controls.iter().filter(|c| c.flags().hidden()).count();
        eprintln!(
            "Surge XT VST3: {} parameters, {hidden} hidden",
            controls.len()
        );
        assert!(hidden >= 2000, "the MIDI proxies are hidden: {hidden}");
        assert!(controls.len() - hidden > 500, "Surge's own stay visible");
        let vst3 = instrument
            .as_any_mut()
            .downcast_mut::<Vst3Instrument>()
            .unwrap();
        for (controller, name) in [(1, "MIDI CC 0|1"), (129, "MIDI CC 0|129")] {
            let index = vst3.midi_target(0, controller).expect("mapped");
            assert_eq!(&*controls[index].name(), name);
            assert!(controls[index].flags().hidden());
        }
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            ..Default::default()
        };
        // The mod wheel, as points through its proxy: rendered, not refused.
        instrument.control_change_at(1, 127, 0, 100, true);
        instrument.pitch_bend_at(0x3FFF, 0, 0, true);
        instrument.note_on(69, 100);
        let hz = held_note_hz(instrument.as_mut(), &transport);
        let expected = 440.0 * 2f64.powf(2.0 / 12.0);
        eprintln!("bent A4: {hz:.2} Hz (expected {expected:.2})");
        assert!(
            (hz - expected).abs() < 5.0,
            "a full bend should read {expected:.2} Hz, read {hz:.2} Hz"
        );
    }

    /// Runs `work` on its own thread and fails if it takes longer than
    /// `secs`: a JUCE `MessageManagerLock` that can never be taken spins
    /// forever rather than failing, so a hang has to be caught from outside.
    fn within(secs: u64, what: &str, work: impl FnOnce() + Send + 'static) {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            work();
            let _ = done_tx.send(());
        });
        match done_rx.recv_timeout(std::time::Duration::from_secs(secs)) {
            Ok(()) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("{what} hung for {secs} s")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("{what} panicked"),
        }
    }

    /// Drives `instrument` with one held note and reports whether it sounded.
    fn sounds(instrument: &mut dyn Instrument) -> bool {
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        instrument.note_on(60, 100);
        let mut heard = false;
        for _ in 0..20 {
            let mut buffer = vec![0.0f32; 512 * 2];
            instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            heard |= buffer.iter().any(|s| s.abs() > 1e-6);
        }
        heard
    }

    /// The app's own lifecycle patterns, all on one thread as the app runs
    /// them: the last instance of a JUCE module dropped (its message thread
    /// and `ScopedJuceInitialiser_GUI` go with it), then a new one created
    /// (a swapped instrument, a track removed and added again), a fresh scan
    /// (which creates and drops a component per class) in between, either
    /// half dropped last, and an editor view created and destroyed before the
    /// drop. Every new instance must still load and sound.
    #[test]
    #[ignore = "needs Surge XT's VST3; run with --ignored"]
    fn live_surge_xt_vst3_reloads_after_its_last_instance_drops_on_one_thread() {
        within(180, "the single-threaded reload sequence", || {
            use crate::plugin_gui::NativeGui;
            for round in 0..3 {
                invalidate_scan_cache();
                let Some(info) = find_surge_instrument() else {
                    eprintln!("skipping: no Surge XT VST3 instrument");
                    return;
                };
                let effect_info = find_surge_effects();

                // A swap: the old one goes, the new one loads.
                let (mut first, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
                assert!(sounds(first.as_mut()), "round {round}: first instance");
                let gui = first
                    .as_any_mut()
                    .downcast_mut::<Vst3Instrument>()
                    .unwrap()
                    .take_gui_state()
                    .unwrap();
                // The GUI half last, as a hidden editor can outlive its track.
                drop(first);
                drop(gui);

                let (mut second, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
                assert!(
                    sounds(second.as_mut()),
                    "round {round}: after the last drop"
                );
                if let Some(mut gui) = second
                    .as_any_mut()
                    .downcast_mut::<Vst3Instrument>()
                    .unwrap()
                    .take_gui_state()
                {
                    if gui.supported() && gui.create(1.0).is_some() {
                        gui.destroy();
                    }
                    drop(gui);
                }
                drop(second);

                // Another module (Surge XT Effects) loaded and dropped between.
                if let Some(effect_info) = &effect_info {
                    let (effect, _) = instantiate(effect_info, 48_000, 512, None).unwrap();
                    drop(effect);
                }

                // A rescan with no instance alive, then two at once.
                invalidate_scan_cache();
                let info = find_surge_instrument().expect("still scanned");
                let (mut a, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
                let (mut b, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
                assert!(
                    sounds(a.as_mut()) && sounds(b.as_mut()),
                    "round {round}: a pair"
                );
                drop(a);
                drop(b);
            }
        });
    }

    /// The race the parallel test suite used to hit about once in 20 runs,
    /// aimed at: one thread drops the module's last instance while another
    /// thread's load, held back behind `VST3_ENTRY_LOCK` (by a scan or
    /// another plugin's load in the suite, by this test here), is let in at
    /// a swept offset into that drop. JUCE 7's message thread is a
    /// `SharedResourcePointer`: its last release starts `~MessageThread`,
    /// which calls `stopDispatchLoop` (`quitMessagePosted = true`); a
    /// `createInstance` arriving before the dropping component's own
    /// `ScopedJuceInitialiser_GUI` is gone keeps the `MessageManager` alive
    /// but starts a new message thread, and every later `MessageManagerLock`
    /// spins forever because each post is refused. Passes only while a VST3
    /// teardown is serialized with loads (`VST3_ENTRY_LOCK`).
    #[test]
    #[ignore = "needs Surge XT's VST3; run with --ignored"]
    fn live_surge_xt_vst3_load_racing_the_last_drop_never_hangs() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT VST3 instrument");
            return;
        };
        within(600, "a load racing the last instance's drop", move || {
            // How long a drop takes, to sweep the release across it.
            let (probe, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
            let started = std::time::Instant::now();
            drop(probe);
            let drop_us = started.elapsed().as_micros().max(1) as u64;
            let mut rng = xorshift::XorShift64Star::new(7);
            let (mut last, _) = instantiate_instrument(&info, 48_000, 512, None).unwrap();
            for _ in 0..60 {
                let entry = VST3_ENTRY_LOCK.lock_ignore_poison();
                let info = info.clone();
                let loader =
                    std::thread::spawn(move || instantiate_instrument(&info, 48_000, 512, None));
                std::thread::sleep(std::time::Duration::from_millis(5));
                let dropper = std::thread::spawn(move || drop(last));
                let offset_us = rng.next_u64() % (drop_us + drop_us / 4);
                std::thread::sleep(std::time::Duration::from_micros(offset_us));
                drop(entry);
                dropper.join().unwrap();
                last = loader.join().unwrap().unwrap().0;
            }
            drop(last);
        });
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
                ..Default::default()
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

    /// Params whose value the plugin itself owns in a way a round trip
    /// can't reproduce from what the host set, by plugin name; left out of
    /// both the edit and the comparison in
    /// `live_vst3_state_round_trip_reproduces_the_parameters`.
    ///
    /// Surge XT: an FX slot's "FX Type" resets that slot's "Param N" to the
    /// type's defaults, and an empty slot's params are not saved at all, so
    /// "FX ..." reads back whatever the type made of it. "Active Scene",
    /// "Scene Mode" and "Polyphony Limit" are discrete but declare no
    /// `stepCount`: the processor snaps them (0.81 -> 0.995 for scene B)
    /// and saves the snapped value, while the controller keeps the host's.
    /// Surge reports none of these back through output parameter changes.
    fn plugin_owned_param(plugin: &str, param: &str) -> bool {
        plugin.to_lowercase().contains("surge")
            && (param.starts_with("FX ")
                || matches!(param, "Active Scene" | "Scene Mode" | "Polyphony Limit"))
    }

    /// V2b live: a plugin's saved state, loaded into a fresh instance,
    /// reproduces its parameters, and the controls start at those values
    /// with no override latched (the spec's lifecycle order: handler and
    /// connection before the state, parameters read after it). The first
    /// instance is synced the way the app's poll syncs it (host writes
    /// pushed to the controller, processor reports adopted) before its
    /// values are read: its controller never sees what the processor is
    /// sent otherwise. Every param then round-trips exactly, apart from
    /// `plugin_owned_param`'s.
    #[test]
    #[ignore = "needs RipplerX and/or Surge XT as VST3 instruments; run with --ignored"]
    fn live_vst3_state_round_trip_reproduces_the_parameters() {
        let candidates: Vec<Vst3PluginInfo> = scan_plugins()
            .into_iter()
            .filter(|p| {
                let name = p.name.to_lowercase();
                p.is_instrument && (name.contains("rippler") || name.contains("surge"))
            })
            .collect();
        if candidates.is_empty() {
            eprintln!("skipping: neither RipplerX nor Surge XT found");
            return;
        }
        for info in candidates {
            let owned = |control: &EffectControl| plugin_owned_param(&info.name, &control.name());
            let (mut first, controls) =
                instantiate_instrument(&info, 48_000, 512, None).expect("the first instance loads");
            // Move parameters to distinct values and let a rendered block
            // deliver them to the processor, so its state holds them.
            for (i, control) in controls.iter().enumerate().take(64) {
                if !owned(control) {
                    control.value.set(((i * 37) % 100) as f32 / 100.0);
                }
            }
            let transport = TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                ..Default::default()
            };
            let mut buffer = vec![0.0f32; 512 * 2];
            for _ in 0..4 {
                first.note_on(60, 100);
                first.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            }
            let mut gui = first
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .expect("a VST3 instrument")
                .take_gui_state()
                .expect("a GUI half");
            for _ in 0..2 {
                for i in 0..controls.len() {
                    gui.adopt_plugin_param_value(i, 1e-6);
                }
                first.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            }
            let saved = Vst3SavedState {
                component: gui.get_component_state().expect("component state"),
                controller: gui.get_controller_state(),
            };
            let expected: Vec<f64> = (0..controls.len())
                .map(|i| gui.live_param_value(i).unwrap_or(f64::NAN))
                .collect();

            let (mut second, restored) = instantiate_instrument(&info, 48_000, 512, Some(&saved))
                .expect("the restored instance loads");
            let second_gui = second
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .expect("a VST3 instrument")
                .take_gui_state()
                .expect("a GUI half");
            let (mut moved, mut differ) = (0usize, Vec::new());
            for i in 0..restored.len() {
                let live = second_gui
                    .live_param_value(i)
                    .expect("a controller")
                    .clamp(0.0, 1.0);
                assert!(
                    (restored[i].value.get() as f64 - live).abs() < 1e-6,
                    "{}: control {i} starts at the plugin value: {} vs {live}",
                    info.name,
                    restored[i].value.get()
                );
                assert!(
                    !restored[i].is_automation_overridden(),
                    "{}: control {i} latched",
                    info.name
                );
                if !owned(&restored[i])
                    && expected[i].is_finite()
                    && (expected[i] - 0.5).abs() > 0.01
                {
                    moved += 1;
                    if (expected[i] - live).abs() >= 1e-3 {
                        differ.push(format!(
                            "{i} {:?}: {} -> {live}",
                            restored[i].name(),
                            expected[i]
                        ));
                    }
                }
            }
            eprintln!(
                "{}: {} of {moved} moved params differ",
                info.name,
                differ.len()
            );
            assert!(moved > 0, "{}: nothing moved to check", info.name);
            assert!(
                differ.is_empty(),
                "{}: params not reproduced (if the plugin owns them, list them in \
                 plugin_owned_param): {differ:#?}",
                info.name
            );
            drop(gui);
            drop(first);
            drop(second_gui);
            drop(second);
        }
    }

    /// V8 live: RipplerX's and Surge XT's controllers give a text for their
    /// parameters' values (what the generic panel shows instead of a bare
    /// 0..1), read back through `getParamValueByString`; their step counts,
    /// lists and units reach the controls.
    #[test]
    #[ignore = "needs RipplerX and/or Surge XT as VST3 instruments; run with --ignored"]
    fn live_surge_xt_and_ripplerx_vst3_params_show_their_text() {
        use crate::plugin_gui::NativeGui;
        let candidates: Vec<Vst3PluginInfo> = scan_plugins()
            .into_iter()
            .filter(|p| {
                let name = p.name.to_lowercase();
                p.is_instrument && (name.contains("rippler") || name.contains("surge"))
            })
            .collect();
        if candidates.is_empty() {
            eprintln!("skipping: neither RipplerX nor Surge XT found");
            return;
        }
        for info in candidates {
            let (mut instrument, controls) =
                instantiate_instrument(&info, 48_000, 512, None).expect("loads");
            let mut gui = instrument
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .expect("a VST3 instrument")
                .take_gui_state()
                .expect("a GUI half");
            let visible: Vec<usize> = (0..controls.len())
                .filter(|&i| !controls[i].flags().hidden())
                .collect();
            let texts: Vec<(usize, String)> = visible
                .iter()
                .filter_map(|&i| gui.param_text(i, controls[i].value.get()).map(|t| (i, t)))
                .collect();
            let count = |f: &dyn Fn(&crate::effects::ControlMeta) -> bool| {
                visible.iter().filter(|&&i| f(&controls[i].meta())).count()
            };
            eprintln!(
                "{}: {} of {} visible params have text ({:?}); {} stepped, {} lists, {} in a \
                 module, {} bypass",
                info.name,
                texts.len(),
                visible.len(),
                texts.iter().take(3).collect::<Vec<_>>(),
                count(&|m| m.flags.stepped()),
                count(&|m| m.flags.is_enum()),
                count(&|m| !m.module.is_empty()),
                count(&|m| m.flags.bypass()),
            );
            assert!(
                texts.len() * 2 >= visible.len(),
                "{}: most params have a text",
                info.name
            );
            // A text reads back as (about) the value it was made from.
            let read_back = texts
                .iter()
                .filter(|(i, text)| {
                    gui.param_value_from_text(*i, text)
                        .is_some_and(|v| (v - controls[*i].value.get()).abs() < 0.02)
                })
                .count();
            eprintln!("{}: {read_back} texts read back", info.name);
            assert!(read_back > 0, "{}: no text reads back", info.name);
            drop(gui);
            drop(instrument);
        }
    }

    /// V8 live: Surge XT Effects (JUCE) declares a `kIsBypass` param, so the
    /// slot's Bypass drives it: the plugin keeps being processed with its
    /// latency counted, and its controller learns the value.
    #[test]
    #[ignore = "needs Surge XT VST3 installed"]
    fn live_surge_xt_effects_vst3_bypass_is_its_own_param() {
        use crate::plugin_gui::NativeGui;
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 found");
            return;
        };
        let (effect, controls) = instantiate(&info, 48_000, 512, None).expect("loads");
        let slot = crate::effects::EffectSlot::new(
            info.name.clone(),
            crate::plugin_source::PluginSource::Vst3 {
                so_path: info.so_path.clone(),
                class_id: info.class_id,
            },
            controls,
            effect,
            None,
        );
        let bypass = slot.own_bypass().expect("JUCE declares a bypass param");
        let index = slot
            .controls
            .iter()
            .position(|c| std::ptr::eq(c, bypass))
            .unwrap();
        eprintln!("{}: bypass param {index} {:?}", info.name, bypass.name());
        assert!(!slot.is_bypassed());
        let chain = crate::effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let block = || {
            let mut buffer = vec![0.25f32; 512 * 2];
            let mut scratch = Vec::new();
            crate::lock::as_audio_thread(|| {
                chain.process(
                    &mut buffer,
                    2,
                    48_000,
                    &TransportInfo::default(),
                    0,
                    &mut scratch,
                    &mut |_, _| false,
                )
            });
            buffer
        };
        block();
        slot.toggle_bypass_by_user();
        assert!(slot.is_bypassed() && !slot.passes_dry());
        for _ in 0..4 {
            assert!(block().iter().all(|s| s.is_finite()));
        }
        // The poll's reconcile hands the controller the host's value.
        slot.with_native_gui_mut(|gui| {
            let gui = gui.as_vst3_gui_mut().unwrap();
            gui.adopt_plugin_param_value(index, 1e-4);
            assert!(
                gui.live_param_value(index).unwrap() > 0.5,
                "the controller follows"
            );
            assert!(gui.param_text(index, 1.0).is_some());
        });
    }

    /// V7 live: Surge XT Effects' processor (JUCE) reports its parameters
    /// through the output parameter changes. Its first block's report (the
    /// warm-up) becomes where the controls start, the controller included,
    /// which never got the processor's state. A new FX Type makes the
    /// processor set the effect's own parameters: each is read ahead of the
    /// round robin, adopted into its control and the controller, and not
    /// sent back, so the next blocks report nothing more.
    #[test]
    #[ignore = "needs Surge XT VST3 installed"]
    fn surge_xt_effects_vst3_reports_its_own_param_changes() {
        use crate::plugin_gui::NativeGui;
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 found");
            return;
        };
        let (mut effect, controls) = instantiate(&info, 48_000, 512, None).expect("loads");
        let mut gui = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .and_then(|e| e.take_gui_state())
            .expect("a VST3 GUI half");
        let in_step = |gui: &Vst3Gui| {
            (0..controls.len()).all(|i| {
                let controller = gui.live_param_value(i).unwrap() as f32;
                (controls[i].value.get() - controller).abs() < 1e-4
            })
        };
        let render = |effect: &mut Box<dyn Effect>, blocks: usize| {
            for _ in 0..blocks {
                let mut buffer = vec![0.25f32; 512 * 2];
                effect.process(&mut buffer, 2, 48_000);
            }
        };
        let poll = |gui: &mut Vst3Gui| {
            let mut read = Vec::new();
            while let Some(index) = gui.next_dirty_param() {
                read.push((index, gui.adopt_plugin_param_value(index, 1e-4)));
            }
            read
        };
        assert!(
            controls[0].value.get() > 0.0,
            "FX Parameter 0 starts at the processor's value"
        );
        assert!(in_step(&gui), "the controller starts at it too");
        render(&mut effect, 4);
        assert_eq!(poll(&mut gui), [], "the start-up report is not news");

        let fx_type = controls
            .iter()
            .position(|c| &*c.name() == "FX Type")
            .expect("an FX Type parameter");
        controls[fx_type].value.set(0.3);
        render(&mut effect, 10);
        let read = poll(&mut gui);
        eprintln!("after a new FX Type: {read:?}");
        let adopted = read.iter().filter(|(_, v)| v.is_some()).count();
        assert!(adopted >= 3, "the effect's own parameters follow: {read:?}");
        assert!(read.iter().all(|&(i, _)| i != fx_type), "no echo of ours");
        // The round robin hands the controller our own FX Type write.
        assert_eq!(gui.adopt_plugin_param_value(fx_type, 1e-4), None);
        assert!(in_step(&gui), "the controller follows");
        assert!(!gui.params.any_pending(), "nothing to send back");
        render(&mut effect, 10);
        assert_eq!(poll(&mut gui), [], "and no echo loop");
        drop(gui);
    }

    /// Surge XT Effects' state with its Delay's two times tempo-synced: the
    /// `fxp_param_features_<n>` bit 0 in its XML (SurgeFXProcessor's
    /// `kTempoSync`), which no parameter exposes. Same length, so the
    /// blob's own size fields hold.
    fn surge_delay_synced(state: &[u8]) -> Vec<u8> {
        let mut out = state.to_vec();
        for param in [1, 2] {
            let from = format!("fxp_param_features_{param}=\"0\"");
            let to = format!("fxp_param_features_{param}=\"1\"");
            let at = out
                .windows(from.len())
                .position(|w| w == from.as_bytes())
                .unwrap_or_else(|| panic!("{from} in Surge XT Effects' state"));
            out[at..at + from.len()].copy_from_slice(to.as_bytes());
        }
        out
    }

    /// An impulse through `effect` at `tempo` (playing, from bar 1), after a
    /// second of silence (Surge glides a delay time to a new value, and
    /// starts from its own default tempo), then two seconds, in 512-frame
    /// blocks: the first echo's time after the impulse and the spacing to
    /// the second, in seconds, read off the left channel's peaks (the
    /// strongest after 5 ms, then the strongest between 1.5 and 2.5 times
    /// that).
    fn echo_times(effect: &mut dyn crate::effects::Effect, tempo: f32) -> (f64, f64) {
        const RATE: u32 = 48_000;
        const BLOCK: usize = 512;
        const IMPULSE_BLOCK: usize = RATE as usize / BLOCK;
        let mut left = Vec::new();
        for block in 0..IMPULSE_BLOCK + (2 * RATE as usize).div_ceil(BLOCK) {
            let at = (block * BLOCK) as u64;
            let transport = TransportInfo {
                tempo_bpm: tempo,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                song_pos_beats: at as f64 / RATE as f64 * tempo as f64 / 60.0,
                playhead_samples: at,
                frame_clock: at,
                ..Default::default()
            };
            effect.set_transport(&transport, at);
            let mut buffer = vec![0.0f32; BLOCK * 2];
            if block == IMPULSE_BLOCK {
                buffer[0] = 1.0;
                buffer[1] = 1.0;
            }
            crate::lock::as_audio_thread(|| effect.process(&mut buffer, 2, RATE));
            assert!(buffer.iter().all(|s| s.is_finite()));
            if block >= IMPULSE_BLOCK {
                left.extend(buffer.chunks(2).map(|frame| frame[0].abs()));
            }
        }
        let peak_in = |from: usize, to: usize| {
            (from..to.min(left.len()))
                .max_by(|&a, &b| left[a].total_cmp(&left[b]))
                .unwrap()
        };
        let first = peak_in(RATE as usize / 200, left.len());
        let second = peak_in(first * 3 / 2, first * 5 / 2);
        (
            first as f64 / RATE as f64,
            (second - first) as f64 / RATE as f64,
        )
    }

    /// A tempo-synced delay in a real plugin follows the tempo this host
    /// sends, CLAP (the transport event) and VST3 (the `ProcessContext`)
    /// alike: Surge XT Effects' Delay (250 ms by default, an eighth at
    /// 120 BPM) with both times synced through its state echoes an impulse
    /// every eighth note, 333 ms at 90 BPM and 200 ms at 150. Unsynced, it
    /// stays at 250 ms whatever the tempo (the control).
    #[test]
    #[ignore = "needs Surge XT Effects (CLAP and VST3) installed"]
    fn live_tempo_synced_delay_follows_the_transport_tempo() {
        const TOLERANCE_SECS: f64 = 0.002;
        let check = |format: &str, tempo: f32, synced: bool, (first, spacing): (f64, f64)| {
            let expected = if synced { 30.0 / tempo as f64 } else { 0.25 };
            eprintln!(
                "{format} at {tempo} BPM, synced {synced}: first echo {:.2} ms, spacing \
                 {:.2} ms, expected {:.2} ms",
                first * 1e3,
                spacing * 1e3,
                expected * 1e3
            );
            for measured in [first, spacing] {
                assert!(
                    (measured - expected).abs() < TOLERANCE_SECS,
                    "{format} at {tempo} BPM (synced {synced}): {measured} s, not {expected} s"
                );
            }
        };

        let clap_path = std::path::Path::new("/usr/lib/clap/Surge XT Effects.clap");
        match crate::clap_host::plugins_in_file(clap_path)
            .ok()
            .and_then(|p| p.into_iter().next())
        {
            None => eprintln!("skipping CLAP: {} not installed", clap_path.display()),
            Some(info) => {
                let (mut first, _) = crate::clap_host::instantiate(&info, 48_000, 512).unwrap();
                let state = first
                    .as_any_mut()
                    .downcast_mut::<crate::clap_host::ClapEffect>()
                    .unwrap()
                    .main_thread_mut()
                    .unwrap()
                    .save_state()
                    .expect("Surge XT Effects saves its state");
                drop(first);
                for (tempo, synced) in [(90.0, false), (90.0, true), (150.0, true)] {
                    let (mut effect, controls) =
                        crate::clap_host::instantiate(&info, 48_000, 512).unwrap();
                    if synced {
                        let main = effect
                            .as_any_mut()
                            .downcast_mut::<crate::clap_host::ClapEffect>()
                            .unwrap()
                            .main_thread_mut()
                            .unwrap();
                        assert!(main.load_state(&surge_delay_synced(&state)));
                        eprintln!(
                            "CLAP Delay Time Left reads {:?}",
                            main.param_text(1, controls[1].value.get())
                        );
                    }
                    check("CLAP", tempo, synced, echo_times(&mut *effect, tempo));
                }
            }
        }

        let Some(info) = find_surge_effects() else {
            eprintln!("skipping VST3: no Surge XT Effects VST3 found");
            return;
        };
        let (mut first, _) = instantiate(&info, 48_000, 512, None).unwrap();
        let gui = first
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .unwrap()
            .take_gui_state()
            .expect("a GUI half");
        let component = gui.get_component_state().expect("component state");
        let controller = gui.get_controller_state();
        drop(first);
        drop(gui);
        let saved = Vst3SavedState {
            component: surge_delay_synced(&component),
            controller,
        };
        for (tempo, synced) in [(90.0, false), (90.0, true), (150.0, true)] {
            let (mut effect, _) =
                instantiate(&info, 48_000, 512, synced.then_some(&saved)).unwrap();
            check("VST3", tempo, synced, echo_times(&mut *effect, tempo));
        }
    }
}
