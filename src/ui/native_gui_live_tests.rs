//! Live check of a native plugin GUI docked in its wrapper window, on the
//! real X server with the real Vital (`~/.clap/Vital.clap`), through
//! `draw_native_gui_or_fallback` exactly as the instrument editor calls
//! it: a fresh instance docks and maps within a few frames and then is
//! never unmapped while another window of this app, or another
//! application, is activated, or while the wrapper moves; hiding the
//! wrapper hides it and showing the wrapper again brings it back docked.
//! `#[ignore]`d: it opens real windows for a few seconds. Run with
//! `cargo test native_gui_live_docks -- --ignored --nocapture`; it skips
//! itself without `DISPLAY` or Vital. `SLIMPHONIC_LIVE_CLAP=<path>` runs
//! `native_gui_live_docks` on another CLAP instead (Odin 2: a JUCE GUI that
//! answers `show` with false and terminates on a `set_size` it can't take). One test per run (each test here
//! names its own filter): winit allows one event loop per process, and
//! this module's name matches every test in it.

use super::*;
use crate::clap_host::{instantiate_instrument, plugins_in_file, ClapInstrument};
use crate::instrument::Instrument;
use std::sync::Mutex;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask, MapState};
use x11rb::protocol::Event;

struct TestOwner {
    instrument: Mutex<Box<dyn Instrument>>,
    supported: crate::plugin_gui::GuiSupportedCache,
}

impl NativeGuiOwner for TestOwner {
    fn with_native_gui<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        let mut instrument = self.instrument.lock_ignore_poison();
        let main = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()?
            .main_thread_mut()?;
        Some(f(main))
    }
    fn gui_supported_cache(&self) -> &crate::plugin_gui::GuiSupportedCache {
        &self.supported
    }
}

/// What a second X connection sees of the companion window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    docked: bool,
    viewable: bool,
}

const DOCKED_AND_VIEWABLE: Seen = Seen {
    docked: true,
    viewable: true,
};

/// Watches the companion from outside: parent, map state, and every
/// map/unmap the server reports for it.
struct Probe {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    watched: Option<u32>,
    unmaps: u32,
    maps: u32,
}

impl Probe {
    /// Puts X input focus on the managed window whose WM_CLASS contains
    /// `class` (the window manager then makes it the active window).
    /// Whether one was found.
    fn focus_client_of_class(&self, class: &str) -> bool {
        use x11rb::protocol::xproto::{AtomEnum, InputFocus};
        let Some(list) = self
            .conn
            .intern_atom(false, b"_NET_CLIENT_LIST")
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
        else {
            return false;
        };
        let clients: Vec<u32> = self
            .conn
            .get_property(false, self.root, list, AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default();
        for window in clients {
            let wm_class = self
                .conn
                .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.value).to_lowercase())
                .unwrap_or_default();
            if wm_class.contains(class) {
                let _ = self
                    .conn
                    .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME);
                let _ = self.conn.flush();
                return true;
            }
        }
        false
    }

    /// WM_CLASS of the window manager's active window, as evidence of
    /// which application a phase really put in front.
    fn active_window_class(&self) -> Option<String> {
        use x11rb::protocol::xproto::AtomEnum;
        let atom = self
            .conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let active = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()?;
        let class = self
            .conn
            .get_property(false, active, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        Some(format!(
            "{active:#x} {}",
            String::from_utf8_lossy(&class).replace('\0', " ")
        ))
    }

    fn seen(&mut self, window: u32) -> Seen {
        if self.watched != Some(window) {
            let _ = self.conn.change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
            );
            self.watched = Some(window);
        }
        let _ = self.conn.flush();
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::UnmapNotify(e) if e.window == window => self.unmaps += 1,
                Event::MapNotify(e) if e.window == window => self.maps += 1,
                _ => {}
            }
        }
        let parent = self
            .conn
            .query_tree(window)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|t| t.parent);
        let map_state = self
            .conn
            .get_window_attributes(window)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|a| a.map_state);
        Seen {
            docked: parent.is_some_and(|p| p != self.root && p != 0),
            viewable: map_state == Some(MapState::VIEWABLE),
        }
    }
}

/// Every thread of this process: its id, name and CPU time in clock
/// ticks (`/proc/self/task/*/stat`, utime + stime).
fn thread_ticks() -> std::collections::HashMap<u32, (String, u64)> {
    let mut out = std::collections::HashMap::new();
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for task in tasks.flatten() {
        let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
            continue;
        };
        // "tid (comm) state ...": the name may hold spaces, so split at
        // its closing parenthesis; utime and stime are fields 14 and 15.
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let fields: Vec<&str> = stat[close + 2..].split(' ').collect();
        let ticks = |i: usize| fields.get(i).and_then(|f| f.parse::<u64>().ok());
        if let (Ok(tid), Some(utime), Some(stime)) =
            (stat[..open].trim().parse::<u32>(), ticks(11), ticks(12))
        {
            out.insert(tid, (stat[open + 1..close].to_string(), utime + stime));
        }
    }
    out
}

/// The calling thread's own CPU time.
fn thread_cpu_seconds() -> f64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    WaitDock,
    FocusMain,
    FocusOtherApp,
    Move,
    Hidden,
    Reshown,
    Done,
}

/// Frames each steady phase runs for.
const PHASE_FRAMES: u32 = 45;
/// Frames a fresh instance, or a re-shown wrapper, gets to dock and map.
const DOCK_FRAMES: u32 = 10;

struct LiveApp {
    owner: TestOwner,
    embedded: Option<crate::embedded_gui::EmbeddedPluginGui>,
    probe: Probe,
    frame: u32,
    phase: Phase,
    phase_start: u32,
    /// The companion was seen docked and viewable in this phase.
    docked_this_phase: bool,
    other_app: Option<std::process::Child>,
    failures: std::sync::Arc<Mutex<Vec<String>>>,
}

impl LiveApp {
    fn fail(&self, msg: String) {
        eprintln!("[live] FAIL {msg}");
        self.failures.lock_ignore_poison().push(msg);
    }
    fn next(&mut self, phase: Phase) {
        eprintln!(
            "[live] frame {}: {:?} -> {phase:?} ({} unmaps, {} maps)",
            self.frame, self.phase, self.probe.unmaps, self.probe.maps
        );
        self.phase = phase;
        self.phase_start = self.frame;
        self.docked_this_phase = false;
        self.probe.unmaps = 0;
        self.probe.maps = 0;
    }
}

fn kill(other_app: &mut Option<std::process::Child>) {
    if let Some(mut child) = other_app.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl eframe::App for LiveApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.frame += 1;
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.label("Slimphonic native GUI live test");
        });
        let viewport_id = egui::ViewportId::from_hash_of("native_gui_live_wrapper");
        let wrapper_visible = !matches!(self.phase, Phase::Hidden | Phase::Done);
        let mut builder = plugin_wrapper_builder(viewport_id, "Synth — Vital")
            .with_inner_size([900.0, 700.0])
            .with_visible(wrapper_visible);
        if self.frame == 1 {
            builder = builder.with_position([200.0, 150.0]);
        }
        let access = NativeGuiAccess(&self.owner, None);
        let embedded = &mut self.embedded;
        let mut wrapper_pos = None;
        // Kept alive while hidden, as the instrument editor does.
        ctx.show_viewport_immediate(viewport_id, builder, |ui, _| {
            let ctx = &ui.ctx().clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(wrapper_visible));
            if !wrapper_visible {
                return;
            }
            wrapper_pos = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_native_gui_or_fallback(
                    ctx,
                    ui,
                    true,
                    &access,
                    ctx.pixels_per_point(),
                    embedded,
                    &mut None,
                    None,
                    true,
                    "live",
                    "Vital",
                    |ui| {
                        ui.label("fallback");
                    },
                );
            });
        });

        let seen = self.embedded.as_ref().map(|w| w.window_id() as u32);
        let seen = seen.map(|id| self.probe.seen(id));
        let since = self.frame - self.phase_start;
        match self.phase {
            Phase::WaitDock | Phase::Reshown if !self.docked_this_phase => {
                if seen == Some(DOCKED_AND_VIEWABLE) {
                    eprintln!(
                        "[live] {:?}: docked and viewable on frame {since}",
                        self.phase
                    );
                    // The steady part of this phase starts now.
                    self.docked_this_phase = true;
                    self.phase_start = self.frame;
                    self.probe.unmaps = 0;
                    self.probe.maps = 0;
                } else if since >= DOCK_FRAMES {
                    self.fail(format!(
                        "{:?}: not docked+viewable after {DOCK_FRAMES} frames: {seen:?}",
                        self.phase
                    ));
                    self.next(Phase::Done);
                }
            }
            Phase::WaitDock
            | Phase::FocusMain
            | Phase::FocusOtherApp
            | Phase::Move
            | Phase::Reshown => {
                if seen != Some(DOCKED_AND_VIEWABLE) {
                    self.fail(format!("{:?} frame +{since}: {seen:?}", self.phase));
                }
                if self.phase == Phase::FocusOtherApp && since == 60 {
                    // A new window's own focus request is refused while
                    // another app is in front (focus-stealing prevention),
                    // so give it focus the way a click would.
                    let focused = self.probe.focus_client_of_class("xclock");
                    eprintln!("[live] focused xclock: {focused}");
                }
                if self.phase == Phase::Move {
                    if let Some(pos) = wrapper_pos {
                        ctx.send_viewport_cmd_to(
                            viewport_id,
                            egui::ViewportCommand::OuterPosition(pos + egui::vec2(6.0, 3.0)),
                        );
                    }
                }
                let phase_frames = if self.phase == Phase::FocusOtherApp {
                    // Long enough for xclock to start and be activated.
                    150
                } else {
                    PHASE_FRAMES
                };
                if since >= phase_frames {
                    eprintln!(
                        "[live] {:?} end: active window {:?}, wrapper at {wrapper_pos:?}",
                        self.phase,
                        self.probe.active_window_class()
                    );
                    if self.probe.unmaps > 0 {
                        self.fail(format!(
                            "{:?}: {} unmaps, {} maps of the companion",
                            self.phase, self.probe.unmaps, self.probe.maps
                        ));
                    }
                    match self.phase {
                        Phase::WaitDock => {
                            self.next(Phase::FocusMain);
                            ctx.send_viewport_cmd_to(
                                egui::ViewportId::ROOT,
                                egui::ViewportCommand::Focus,
                            );
                        }
                        Phase::FocusMain => {
                            self.next(Phase::FocusOtherApp);
                            // Another application takes focus: a window
                            // manager activates a new window on map.
                            self.other_app = std::process::Command::new("xclock")
                                .args(["-geometry", "120x120+40+40"])
                                .spawn()
                                .ok();
                            if self.other_app.is_none() {
                                eprintln!("[live] no xclock; that phase only checks idling");
                            }
                        }
                        Phase::FocusOtherApp => {
                            kill(&mut self.other_app);
                            self.next(Phase::Move);
                        }
                        Phase::Move => {
                            // What `Track::hide_editor` does.
                            if let Some(win) = self.embedded.as_mut() {
                                win.hide();
                            }
                            access.gui_hide();
                            self.next(Phase::Hidden);
                        }
                        _ => self.next(Phase::Done),
                    }
                }
            }
            Phase::Hidden => {
                if seen.is_some_and(|s| s.viewable) {
                    self.fail(format!("Hidden frame +{since}: still viewable"));
                }
                if since >= 20 {
                    self.next(Phase::Reshown);
                }
            }
            Phase::Done => {
                kill(&mut self.other_app);
                // Plugin GUI before its X window.
                if self.embedded.is_some() {
                    access.gui_destroy();
                    self.embedded = None;
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

#[test]
#[ignore]
fn native_gui_live_docks_and_stays_visible() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let path = std::env::var_os("SLIMPHONIC_LIVE_CLAP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".clap/Vital.clap")
        });
    let Some(info) = plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
    else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    let (instrument, _) = instantiate_instrument(&info, 48_000, 512).expect("Vital loads");
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;
    let failures = std::sync::Arc::new(Mutex::new(Vec::new()));
    let app = LiveApp {
        owner: TestOwner {
            instrument: Mutex::new(instrument),
            supported: Default::default(),
        },
        embedded: None,
        probe: Probe {
            conn,
            root,
            watched: None,
            unmaps: 0,
            maps: 0,
        },
        frame: 0,
        phase: Phase::WaitDock,
        phase_start: 0,
        docked_this_phase: false,
        other_app: None,
        failures: failures.clone(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic live test")
            .with_inner_size([500.0, 300.0])
            .with_position([100.0, 100.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
    let failures = failures.lock_ignore_poison();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The real instrument editor (`SlimphonicApp::draw_instrument_windows`)
/// through a swap, as a plugin drop does it (`change_instrument_to_clap_
/// plugin`): Triadic Synth with its editor open, then Vital (its own GUI
/// docks and shows), then Surge XT (same), then back to the Triadic Synth
/// (our panel, nothing embedded). Run alone (one event loop per process):
/// `cargo test instrument_swap_live -- --ignored --nocapture`.
#[test]
#[ignore]
fn instrument_swap_live_gives_each_plugin_its_own_view() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let vital = home.join(".clap/Vital.clap");
    let surge = std::path::PathBuf::from("/usr/lib/clap/Surge XT.clap");
    if !vital.exists() {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    }
    let mut steps: Vec<std::path::PathBuf> = vec![vital];
    if surge.exists() {
        steps.push(surge);
    } else {
        eprintln!("Surge XT not installed: that step is skipped");
    }
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;
    let failures = std::sync::Arc::new(Mutex::new(Vec::new()));

    struct SwapApp {
        app: Option<SlimphonicApp>,
        probe: Probe,
        frame: u32,
        /// The step running: `steps[step]` is loaded; `steps.len()` is the
        /// return to the Triadic Synth.
        step: usize,
        step_start: u32,
        steps: Vec<std::path::PathBuf>,
        failures: std::sync::Arc<Mutex<Vec<String>>>,
        done: bool,
    }

    impl SwapApp {
        fn fail(&self, msg: String) {
            eprintln!("[live] FAIL {msg}");
            self.failures.lock_ignore_poison().push(msg);
        }
        fn swap_to(&mut self, path: &std::path::Path) {
            let app = self.app.as_mut().unwrap();
            let info = plugins_in_file(path)
                .unwrap_or_default()
                .into_iter()
                .find(|i| i.kind() == crate::HostedKind::Instrument)
                .expect("an instrument");
            eprintln!("[live] frame {}: swap to {}", self.frame, info.name);
            app.change_instrument_to_clap_plugin(0, &info.path, &info.plugin_id, &info.name);
            self.step_start = self.frame;
        }
    }

    /// Frames a new native GUI gets (past the 0.5 s recreate cooldown) to
    /// dock and show.
    const SWAP_FRAMES: u32 = 150;

    impl eframe::App for SwapApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ctx = &ui.ctx().clone();
            self.frame += 1;
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.label("Slimphonic instrument swap live test");
            });
            if self.done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if self.app.is_none() {
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                app.add_track_with_clap_plugin(
                    &crate::bundled_triadic_synth_path(),
                    crate::BUNDLED_TRIADIC_SYNTH_ID,
                    "Slim Triadic Synth",
                );
                self.app = Some(app);
                self.step_start = self.frame;
            }
            {
                let app = self.app.as_mut().unwrap();
                app.ui_time = ctx.input(|i| i.time);
                app.draw_instrument_windows(ctx);
            }
            let since = self.frame - self.step_start;
            let app = self.app.as_ref().unwrap();
            let track = &app.tracks[0];
            let view = instrument_editor_view(track);
            let companion = track
                .view
                .embedded_gui
                .as_ref()
                .map(|w| w.window_id() as u32);
            let seen = companion.map(|id| self.probe.seen(id));
            if self.frame == 1 || since == 0 {
                eprintln!("[live] frame {}: view {view:?}", self.frame);
            }
            // `step` 0 is the Triadic Synth before any swap; past the last
            // third-party step it is the Triadic Synth again.
            let on_triadic = self.step == 0 || self.step > self.steps.len();
            if on_triadic {
                if companion.is_some() {
                    self.fail(format!(
                        "frame {}: Triadic Synth has a companion",
                        self.frame
                    ));
                }
                if view.bundled_kind != Some(BundledInstrumentKind::TriadicSynth)
                    || view.effective_tab != crate::WrapperTab::Native
                {
                    self.fail(format!("frame {}: Triadic view {view:?}", self.frame));
                }
            }
            if self.step == 0 {
                if since >= 30 {
                    self.step = 1;
                    let path = self.steps[0].clone();
                    self.swap_to(&path);
                }
            } else if self.step <= self.steps.len() {
                if !view.gui_supported || view.effective_tab != crate::WrapperTab::Native {
                    self.fail(format!("step {}: view {view:?}", self.step));
                    self.done = true;
                } else if seen == Some(DOCKED_AND_VIEWABLE) && since >= 20 {
                    eprintln!(
                        "[live] step {}: docked and viewable {since} frames after the swap",
                        self.step
                    );
                    self.step += 1;
                    if self.step <= self.steps.len() {
                        let path = self.steps[self.step - 1].clone();
                        self.swap_to(&path);
                    } else {
                        let app = self.app.as_mut().unwrap();
                        eprintln!("[live] frame {}: swap back to Triadic Synth", self.frame);
                        app.change_instrument_to_clap_plugin(
                            0,
                            &crate::bundled_triadic_synth_path(),
                            crate::BUNDLED_TRIADIC_SYNTH_ID,
                            "Slim Triadic Synth",
                        );
                        self.step_start = self.frame;
                        self.step += 1;
                    }
                } else if since >= SWAP_FRAMES {
                    self.fail(format!(
                        "step {}: not docked+viewable {SWAP_FRAMES} frames after the swap: {seen:?}",
                        self.step
                    ));
                    self.done = true;
                }
            } else if since >= 30 {
                eprintln!(
                    "[live] frame {}: back on Triadic Synth, view {view:?}",
                    self.frame
                );
                self.done = true;
            }
            if self.done {
                // Plugin GUI before its X window, as on app exit.
                self.app.as_mut().unwrap().graceful_shutdown_plugins();
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    let app = SwapApp {
        app: None,
        probe: Probe {
            conn,
            root,
            watched: None,
            unmaps: 0,
            maps: 0,
        },
        frame: 0,
        step: 0,
        step_start: 0,
        steps,
        failures: failures.clone(),
        done: false,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic swap live test")
            .with_inner_size([500.0, 300.0])
            .with_position([100.0, 100.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-swap-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
    let failures = failures.lock_ignore_poison();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A hidden editor stays alive until `GUI_DESTROY_AFTER_HIDDEN_SECS`: Vital,
/// then Surge XT, each opened through the real instrument editor
/// (`SlimphonicApp::draw_instrument_windows`), hidden for a few seconds
/// with the app clock pushed to just short of the destroy, the destroy
/// check run every frame, then reopened: the same companion window and the
/// same plugin window come back, docked and viewable
/// (`destroyed_editor_live_recreates` covers the destroy itself). Run alone
/// (one event loop per process):
/// `cargo test hidden_editor_live -- --ignored --nocapture`.
#[test]
#[ignore]
fn hidden_editor_live_reopens_the_same_gui() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let mut plugins: Vec<std::path::PathBuf> = Vec::new();
    for path in [
        home.join(".clap/Vital.clap"),
        std::path::PathBuf::from("/usr/lib/clap/Surge XT.clap"),
    ] {
        if path.exists() {
            plugins.push(path);
        } else {
            eprintln!("{} not installed: that step is skipped", path.display());
        }
    }
    if plugins.is_empty() {
        eprintln!("skipping: neither Vital nor Surge XT installed");
        return;
    }
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;
    let failures = std::sync::Arc::new(Mutex::new(Vec::new()));

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Step {
        /// Waiting for the freshly loaded plugin's GUI to dock and show.
        Open,
        /// Hidden; the app clock jumps to just short of the destroy early
        /// in this step.
        Hidden,
        /// Reopened: must be the same windows, docked and viewable.
        Reopened,
    }

    struct HideApp {
        app: Option<SlimphonicApp>,
        probe: Probe,
        frame: u32,
        step: Step,
        step_start: u32,
        plugins: Vec<std::path::PathBuf>,
        /// Index into `plugins` of the one under test.
        current: usize,
        /// Added to the real clock, standing in for a long absence.
        clock_offset: f64,
        /// The companion and the plugin's own window when first shown.
        opened: Option<(u32, u32)>,
        /// egui's clock when the editor was hidden.
        hidden_at: f64,
        failures: std::sync::Arc<Mutex<Vec<String>>>,
        done: bool,
    }

    impl HideApp {
        fn fail(&mut self, msg: String) {
            eprintln!("[live] FAIL {msg}");
            self.failures.lock_ignore_poison().push(msg);
            self.done = true;
        }
        fn info(path: &std::path::Path) -> crate::clap_host::ClapPluginInfo {
            plugins_in_file(path)
                .unwrap_or_default()
                .into_iter()
                .find(|i| i.kind() == crate::HostedKind::Instrument)
                .expect("an instrument")
        }
        /// The plugin's own window inside the companion: its first
        /// viewable child.
        fn plugin_window(&self, companion: u32) -> Option<u32> {
            let children = self
                .probe
                .conn
                .query_tree(companion)
                .ok()?
                .reply()
                .ok()?
                .children;
            children.into_iter().find(|&w| {
                self.probe
                    .conn
                    .get_window_attributes(w)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .is_some_and(|a| a.map_state == MapState::VIEWABLE)
            })
        }
        fn go(&mut self, step: Step) {
            eprintln!("[live] frame {}: {:?} -> {step:?}", self.frame, self.step);
            self.step = step;
            self.step_start = self.frame;
        }
    }

    /// Frames a GUI gets to dock and show (a fresh one waits out the
    /// 0.5 s recreate cooldown after a swap).
    const SHOW_FRAMES: u32 = 150;
    /// Real seconds the editor stays hidden.
    const HIDDEN_SECS: f64 = 5.0;
    /// How far the app clock jumps while hidden: to 5 s before the destroy
    /// (the real hidden time adds the rest of `HIDDEN_SECS`, minus a margin).
    const LONG_ABSENCE_SECS: f64 =
        crate::app_tracks::GUI_DESTROY_AFTER_HIDDEN_SECS - HIDDEN_SECS - 5.0;

    impl eframe::App for HideApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ctx = &ui.ctx().clone();
            self.frame += 1;
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.label("Slimphonic hidden editor live test");
            });
            if self.done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if self.app.is_none() {
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                let info = Self::info(&self.plugins[0]);
                eprintln!("[live] load {}", info.name);
                app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                app.open_editor_exclusively(0);
                self.app = Some(app);
                self.step_start = self.frame;
            }
            {
                let app = self.app.as_mut().unwrap();
                app.ui_time = ctx.input(|i| i.time) + self.clock_offset;
                app.destroy_long_hidden_editors(app.ui_time);
                app.draw_instrument_windows(ctx);
            }
            let since = self.frame - self.step_start;
            let track = &self.app.as_ref().unwrap().tracks[0];
            let show_editor = track.view.show_editor;
            let companion = track
                .view
                .embedded_gui
                .as_ref()
                .map(|w| w.window_id() as u32);
            let seen = companion.map(|id| self.probe.seen(id));
            match self.step {
                Step::Open => {
                    if seen == Some(DOCKED_AND_VIEWABLE) && since >= 20 {
                        let companion = companion.unwrap();
                        let Some(plugin) = self.plugin_window(companion) else {
                            self.fail(format!(
                                "plugin {}: no viewable plugin window",
                                self.current
                            ));
                            return;
                        };
                        eprintln!(
                            "[live] shown {since} frames after loading: companion \
                             {companion:#x}, plugin window {plugin:#x}"
                        );
                        self.opened = Some((companion, plugin));
                        self.app.as_mut().unwrap().close_editor();
                        self.hidden_at = ctx.input(|i| i.time);
                        self.go(Step::Hidden);
                    } else if since >= SHOW_FRAMES {
                        self.fail(format!(
                            "plugin {}: not docked+viewable after {SHOW_FRAMES} frames: {seen:?}",
                            self.current
                        ));
                    }
                }
                Step::Hidden => {
                    if show_editor {
                        self.fail("hidden editor reports show_editor".into());
                    } else if companion != self.opened.map(|o| o.0) {
                        self.fail(format!("hidden editor lost its companion: {companion:?}"));
                    } else if seen.is_some_and(|s| s.viewable) {
                        self.fail(format!("Hidden frame +{since}: still viewable"));
                    } else if since == 10 {
                        // Close to the destroy, never past it.
                        self.clock_offset += LONG_ABSENCE_SECS;
                    } else if ctx.input(|i| i.time) - self.hidden_at >= HIDDEN_SECS {
                        self.app.as_mut().unwrap().open_editor_exclusively(0);
                        self.go(Step::Reopened);
                    }
                }
                Step::Reopened => {
                    let (old_companion, old_plugin) = self.opened.unwrap();
                    if companion != Some(old_companion) {
                        self.fail(format!(
                            "reopened with companion {companion:?}, not {old_companion:#x}"
                        ));
                    } else if seen == Some(DOCKED_AND_VIEWABLE) && since >= 20 {
                        let plugin = self.plugin_window(old_companion);
                        if plugin != Some(old_plugin) {
                            self.fail(format!(
                                "reopened with plugin window {plugin:?}, not {old_plugin:#x}"
                            ));
                            return;
                        }
                        eprintln!("[live] reopened the same GUI, shown after {since} frames");
                        self.current += 1;
                        if self.current < self.plugins.len() {
                            let info = Self::info(&self.plugins[self.current]);
                            eprintln!("[live] frame {}: swap to {}", self.frame, info.name);
                            // Back on egui's clock first: the swap starts
                            // the recreate cooldown at `ui_time`, and the
                            // cooldown is checked against egui's clock.
                            self.clock_offset = 0.0;
                            let app = self.app.as_mut().unwrap();
                            app.ui_time = ctx.input(|i| i.time);
                            app.change_instrument_to_clap_plugin(
                                0,
                                &info.path,
                                &info.plugin_id,
                                &info.name,
                            );
                            self.opened = None;
                            self.go(Step::Open);
                        } else {
                            self.done = true;
                        }
                    } else if since >= SHOW_FRAMES {
                        self.fail(format!(
                            "reopened editor not docked+viewable after {SHOW_FRAMES} frames: \
                             {seen:?}"
                        ));
                    }
                }
            }
            if self.done {
                // Plugin GUI before its X window, as on app exit.
                self.app.as_mut().unwrap().graceful_shutdown_plugins();
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    let app = HideApp {
        app: None,
        probe: Probe {
            conn,
            root,
            watched: None,
            unmaps: 0,
            maps: 0,
        },
        frame: 0,
        step: Step::Open,
        step_start: 0,
        plugins,
        current: 0,
        clock_offset: 0.0,
        opened: None,
        hidden_at: 0.0,
        failures: failures.clone(),
        done: false,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic hidden editor live test")
            .with_inner_size([500.0, 300.0])
            .with_position([100.0, 100.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-hidden-editor-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
    let failures = failures.lock_ignore_poison();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// `set_scale` reaches Vital without breaking `create`, and its size stays
/// physical pixels at 2x (run with `WINIT_X11_SCALE_FACTOR=2` to also see
/// the wrapper at HiDPI): needs `DISPLAY` and `~/.clap/Vital.clap`.
#[test]
#[ignore]
fn native_gui_live_create_at_scale_two_keeps_physical_size() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".clap/Vital.clap");
    let Some(info) = plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
    else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    let (instrument, _) = instantiate_instrument(&info, 48_000, 512).expect("Vital loads");
    let owner = TestOwner {
        instrument: Mutex::new(instrument),
        supported: Default::default(),
    };
    let size = owner
        .with_native_gui(|gui| gui.create(2.0))
        .flatten()
        .expect("Vital creates its GUI");
    eprintln!("Vital reports {size:?} physical pixels at scale 2");
    let wrapper = wrapper_size_for_native(size, 2.0);
    assert_eq!(
        wrapper,
        wrapper_window_size(
            egui::vec2(size.0 as f32 / 2.0, size.1 as f32 / 2.0),
            MIN_WRAPPER_WIDTH
        )
    );
}

/// Measures how each hosted GUI is sized: what `create` reports, what
/// `adjust_size` makes of it, the wrapper window the app opens, and the
/// docked companion's size a second later. Prints everything (run with
/// `--nocapture`). Run alone (one event loop per process):
/// `cargo test wrapper_sizes_live -- --ignored --nocapture`.
#[test]
#[ignore]
fn wrapper_sizes_live() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let mut plugins: Vec<(String, crate::clap_host::ClapPluginInfo)> = Vec::new();
    for (label, path) in [
        (
            "Surge XT",
            std::path::PathBuf::from("/usr/lib/clap/Surge XT.clap"),
        ),
        ("Vital", home.join(".clap/Vital.clap")),
    ] {
        match plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
        {
            Some(info) => plugins.push((label.into(), info)),
            None => eprintln!("[sizes] {label} not installed: skipped"),
        }
    }
    if plugins.is_empty() {
        return;
    }
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let setup_screen = &conn.setup().roots[screen];
    eprintln!(
        "[sizes] X screen {}x{} px",
        setup_screen.width_in_pixels, setup_screen.height_in_pixels
    );

    struct SizesApp {
        conn: x11rb::rust_connection::RustConnection,
        plugins: Vec<(String, crate::clap_host::ClapPluginInfo)>,
        current: usize,
        owner: Option<TestOwner>,
        embedded: Option<crate::embedded_gui::EmbeddedPluginGui>,
        frame: u32,
        step_start: u32,
        last_inner: Option<egui::Vec2>,
        done: bool,
    }
    const SETTLE_FRAMES: u32 = 90;
    impl eframe::App for SizesApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ctx = &ui.ctx().clone();
            self.frame += 1;
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.label("Slimphonic wrapper sizes live test");
            });
            if self.done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            let ppp = ctx.pixels_per_point();
            if self.owner.is_none() {
                let (label, info) = &self.plugins[self.current];
                let (instrument, _) = instantiate_instrument(info, 48_000, 512).expect("loads");
                let owner = TestOwner {
                    instrument: Mutex::new(instrument),
                    supported: Default::default(),
                };
                let monitor = ctx.input(|i| i.viewport().monitor_size);
                eprintln!("[sizes] == {label}: ppp {ppp}, monitor {monitor:?} points");
                let reported = owner.with_native_gui(|gui| gui.create(ppp)).flatten();
                let (can, adjusted) = owner
                    .with_native_gui(|gui| {
                        let can = gui.can_resize();
                        let adj = reported
                            .and_then(|(w, h)| gui.as_clap_main_mut()?.gui_adjust_size(w, h));
                        (can, adj)
                    })
                    .unwrap();
                eprintln!(
                    "[sizes] {label}: create reports {reported:?} px, can_resize {can}, \
                     adjust_size(reported) {adjusted:?}"
                );
                if let Some(r) = reported {
                    eprintln!(
                        "[sizes] {label}: wrapper_size_for_native {:?} points",
                        wrapper_size_for_native(r, ppp)
                    );
                }
                let max = max_native_size(ctx);
                let fitted = owner
                    .with_native_gui(|gui| gui.create_fitted(ppp, max))
                    .flatten();
                eprintln!("[sizes] {label}: cap {max:?} px, fitted size {fitted:?} px");
                self.owner = Some(owner);
                self.step_start = self.frame;
                self.last_inner = None;
            }
            let label = self.plugins[self.current].0.clone();
            let owner = self.owner.as_ref().unwrap();
            let access = NativeGuiAccess(owner, None);
            let default = owner
                .with_native_gui(|gui| gui.create_fitted(ppp, max_native_size(ctx)))
                .flatten()
                .map(|n| wrapper_size_for_native(n, ppp))
                .unwrap_or(egui::vec2(900.0, 700.0));
            let viewport_id = egui::ViewportId::from_hash_of(("sizes_wrapper", self.current));
            let builder = plugin_wrapper_builder(viewport_id, "sizes")
                .with_inner_size(default)
                .with_position([100.0, 100.0]);
            let embedded = &mut self.embedded;
            let mut inner = None;
            ctx.show_viewport_immediate(viewport_id, builder, |ui, _| {
                let ctx = &ui.ctx().clone();
                inner = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size());
                // The bar every editor window has: the content rect depends on it.
                wrapper_bar_panel(ctx, "sizes_bar").show_inside(ui, |_ui| {});
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_native_gui_or_fallback(
                        ctx,
                        ui,
                        true,
                        &access,
                        ctx.pixels_per_point(),
                        embedded,
                        &mut None,
                        None,
                        true,
                        "sizes",
                        &label,
                        |ui| {
                            ui.label("fallback");
                        },
                    );
                });
            });
            if inner != self.last_inner {
                eprintln!(
                    "[sizes] {label}: frame +{} wrapper inner {inner:?} points (opened at {default:?})",
                    self.frame - self.step_start
                );
                self.last_inner = inner;
            }
            if self.frame - self.step_start >= SETTLE_FRAMES {
                if let Some(win) = &self.embedded {
                    let id = win.window_id() as u32;
                    let geom = self.conn.get_geometry(id).ok().and_then(|c| c.reply().ok());
                    let parent = self
                        .conn
                        .query_tree(id)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|t| t.parent);
                    let parent_geom = parent
                        .and_then(|p| self.conn.get_geometry(p).ok())
                        .and_then(|c| c.reply().ok());
                    let kids = self
                        .conn
                        .query_tree(id)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|t| t.children)
                        .unwrap_or_default();
                    for k in kids {
                        let g = self.conn.get_geometry(k).ok().and_then(|c| c.reply().ok());
                        eprintln!(
                            "[sizes] {label}: plugin child window {:?}",
                            g.map(|g| (g.x, g.y, g.width, g.height))
                        );
                    }
                    eprintln!(
                        "[sizes] {label}: docked companion {:?} px, its parent {:?} px",
                        geom.map(|g| (g.width, g.height)),
                        parent_geom.map(|g| (g.width, g.height))
                    );
                }
                access.gui_destroy();
                self.embedded = None;
                self.owner = None;
                self.current += 1;
                if self.current >= self.plugins.len() {
                    self.done = true;
                }
                // Plugins share driver state: let a destroy settle.
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
    let app = SizesApp {
        conn,
        plugins,
        current: 0,
        owner: None,
        embedded: None,
        frame: 0,
        step_start: 0,
        last_inner: None,
        done: false,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic sizes live test")
            .with_inner_size([400.0, 200.0])
            .with_position([20.0, 20.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-sizes-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
}

/// What an idle plugin costs with its editor closed, then open and docked
/// while nobody touches it, then while the mouse moves over it: the real
/// app (`SlimphonicApp`'s own `update`, so every per-frame service and
/// repaint request is the shipping one) on the fake audio backend, pumped
/// at real-time pace (256-frame blocks at 48 kHz) by a thread standing in
/// for the audio callback. Prints, per phase (10 s never opened, 10 s open
/// idle, 5 s of pointer motion warped across the plugin's window, 10 s
/// closed again, so hidden with its GUI alive): frames per
/// second, fd wakes per second, the GUI thread's and the audio thread's
/// own CPU time, the audio thread's mean and worst block, and the
/// process's CPU time (all threads, the plugin's own included). Vital by
/// default, `SLIMPHONIC_LIVE_CLAP=<path>` for another. Run alone (one
/// event loop per process):
/// `cargo test native_gui_idle_cost_live -- --ignored --nocapture`.
#[test]
#[ignore]
fn native_gui_idle_cost_live() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let path = std::env::var_os("SLIMPHONIC_LIVE_CLAP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".clap/Vital.clap")
        });
    let Some(info) = plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .find(|i| i.kind() == crate::HostedKind::Instrument)
    else {
        eprintln!("skipping: no instrument in {}", path.display());
        return;
    };
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;

    fn cpu_seconds() -> f64 {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 * 1e-6;
        secs(usage.ru_utime) + secs(usage.ru_stime)
    }
    /// What the stand-in audio thread has done: its CPU time (ns), blocks,
    /// the summed and worst block time (ns), read and reset per phase.
    #[derive(Default)]
    struct AudioStats {
        cpu_ns: std::sync::atomic::AtomicU64,
        blocks: std::sync::atomic::AtomicU64,
        block_ns: std::sync::atomic::AtomicU64,
        worst_ns: std::sync::atomic::AtomicU64,
    }
    const BLOCK: usize = 256;
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).expect("fake device");
    let audio_stats = std::sync::Arc::new(AudioStats::default());
    let audio_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let audio_thread = {
        let (stats, stop) = (audio_stats.clone(), audio_stop.clone());
        let spawn = std::thread::Builder::new().name("audio stand-in".into());
        spawn
            .spawn(move || {
                use std::sync::atomic::Ordering::Relaxed;
                let period = std::time::Duration::from_secs_f64(BLOCK as f64 / 48_000.0);
                let mut next = std::time::Instant::now();
                while !stop.load(Relaxed) {
                    let cpu = thread_cpu_seconds();
                    let start = std::time::Instant::now();
                    if !driver.pump(BLOCK) {
                        break; // the app has shut its stream down
                    }
                    let ns = start.elapsed().as_nanos() as u64;
                    stats.blocks.fetch_add(1, Relaxed);
                    stats.block_ns.fetch_add(ns, Relaxed);
                    stats.worst_ns.fetch_max(ns, Relaxed);
                    stats
                        .cpu_ns
                        .fetch_add(((thread_cpu_seconds() - cpu) * 1e9) as u64, Relaxed);
                    next += period;
                    if let Some(wait) = next.checked_duration_since(std::time::Instant::now()) {
                        std::thread::sleep(wait);
                    }
                }
            })
            .expect("spawns")
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Step {
        Closed,
        Open,
        Settle,
        Idle,
        Mouse,
        Hidden,
        Done,
    }

    struct CostApp {
        app: Option<SlimphonicApp>,
        info: crate::clap_host::ClapPluginInfo,
        probe: Probe,
        step: Step,
        step_at: std::time::Instant,
        frames: u32,
        cpu_at: f64,
        gui_cpu_at: f64,
        /// The repaints the root asked for this phase (egui's repaint
        /// causes, `file:line`), and how often; an editor viewport's own
        /// requests (a plugin's timers) are not among them.
        causes: std::collections::HashMap<String, u32>,
        /// `thread_ticks` at the start of the phase.
        threads_at: std::collections::HashMap<u32, (String, u64)>,
        wakes_at: u64,
        engine: Option<crate::audio::AudioEngine>,
        audio: std::sync::Arc<AudioStats>,
        mover: Option<(
            std::sync::Arc<std::sync::atomic::AtomicBool>,
            std::thread::JoinHandle<()>,
        )>,
        results: std::sync::Arc<Mutex<Vec<String>>>,
    }

    impl CostApp {
        fn go(&mut self, step: Step) {
            use std::sync::atomic::Ordering::Relaxed;
            let secs = self.step_at.elapsed().as_secs_f64();
            let blocks = self.audio.blocks.swap(0, Relaxed).max(1);
            let block_ns = self.audio.block_ns.swap(0, Relaxed);
            let worst_ns = self.audio.worst_ns.swap(0, Relaxed);
            let audio_cpu = self.audio.cpu_ns.swap(0, Relaxed) as f64 * 1e-9;
            if matches!(
                self.step,
                Step::Closed | Step::Idle | Step::Mouse | Step::Hidden
            ) {
                let line = format!(
                    "{:?}: {:.1} frames/s ({:.1} fd wakes/s); GUI thread {:.2} %, audio \
                     thread {:.2} % of one core ({:.1} us mean, {:.1} us worst per \
                     {BLOCK}-frame block); process {:.1} % over {secs:.1} s",
                    self.step,
                    self.frames as f64 / secs,
                    (crate::fd_waker::repaints_requested() - self.wakes_at) as f64 / secs,
                    100.0 * (thread_cpu_seconds() - self.gui_cpu_at) / secs,
                    100.0 * audio_cpu / secs,
                    block_ns as f64 / blocks as f64 * 1e-3,
                    worst_ns as f64 * 1e-3,
                    100.0 * (cpu_seconds() - self.cpu_at) / secs
                );
                eprintln!("[cost] {line}");
                let mut causes: Vec<_> = self.causes.drain().collect();
                causes.sort_by_key(|a| std::cmp::Reverse(a.1));
                for (cause, n) in causes.iter().take(6) {
                    eprintln!("[cost]     {:.1}/s asked by {cause}", *n as f64 / secs);
                }
                // The busiest threads, by name (a plugin's own included).
                let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
                let mut busy: Vec<(String, f64)> = thread_ticks()
                    .into_iter()
                    .map(|(tid, (name, now))| {
                        let before = self.threads_at.get(&tid).map_or(0, |t| t.1);
                        let share = 100.0 * (now - before.min(now)) as f64 / ticks_per_sec / secs;
                        (format!("{name} ({tid})"), share)
                    })
                    .filter(|(_, share)| *share >= 0.5)
                    .collect();
                busy.sort_by(|a, b| b.1.total_cmp(&a.1));
                for (name, share) in busy.iter().take(6) {
                    eprintln!("[cost]     thread {name}: {share:.1} %");
                }
                self.results.lock_ignore_poison().push(line);
            }
            self.step = step;
            self.step_at = std::time::Instant::now();
            self.frames = 0;
            self.cpu_at = cpu_seconds();
            self.gui_cpu_at = thread_cpu_seconds();
            self.causes.clear();
            self.threads_at = thread_ticks();
            self.wakes_at = crate::fd_waker::repaints_requested();
        }
    }

    impl eframe::App for CostApp {
        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let ctx = &ui.ctx().clone();
            self.frames += 1;
            for cause in ctx.repaint_causes() {
                *self
                    .causes
                    .entry(format!("{}:{}", cause.file, cause.line))
                    .or_default() += 1;
            }
            if self.step == Step::Done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if self.app.is_none() {
                let mut app = SlimphonicApp::new(ctx.clone(), self.engine.take(), None);
                app.add_track_with_clap_plugin(
                    &self.info.path,
                    &self.info.plugin_id,
                    &self.info.name,
                );
                // Picking a plugin opens its editor; closed before the
                // first draw, its GUI is never created.
                app.close_editor();
                self.app = Some(app);
                // A second of load chatter first, then the closed phase.
                self.go(Step::Settle);
                self.step = Step::Closed;
                self.step_at += std::time::Duration::from_secs(1);
            }
            eframe::App::ui(self.app.as_mut().unwrap(), ui, frame);
            let companion = self.app.as_ref().unwrap().tracks[0]
                .view
                .embedded_gui
                .as_ref()
                .map(|w| w.window_id() as u32);
            let elapsed = self.step_at.elapsed();
            match self.step {
                Step::Closed => {
                    if elapsed >= std::time::Duration::from_secs(10) {
                        self.app.as_mut().unwrap().open_editor_exclusively(0);
                        self.go(Step::Open);
                    } else {
                        // One wake at the end of the phase, nothing more.
                        ctx.request_repaint_after(
                            std::time::Duration::from_secs(11).saturating_sub(elapsed),
                        );
                    }
                }
                Step::Open => {
                    if companion.map(|id| self.probe.seen(id)) == Some(DOCKED_AND_VIEWABLE) {
                        self.go(Step::Settle);
                    } else if elapsed.as_secs() >= 10 {
                        self.results
                            .lock_ignore_poison()
                            .push("never docked".into());
                        self.go(Step::Done);
                    } else {
                        // The probe needs frames while opening.
                        ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    }
                }
                Step::Settle if elapsed.as_secs() >= 3 => self.go(Step::Idle),
                Step::Idle if elapsed.as_secs() >= 10 => {
                    let window = companion.unwrap();
                    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let thread_stop = stop.clone();
                    let mover = std::thread::spawn(move || {
                        let (conn, _) = x11rb::connect(None).expect("X server");
                        let mut i = 0i16;
                        while !thread_stop.load(std::sync::atomic::Ordering::Relaxed) {
                            i = i.wrapping_add(7);
                            let x = 100 + (i.rem_euclid(400));
                            let y = 100 + ((i / 3).rem_euclid(300));
                            let _ = conn.warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, x, y);
                            let _ = conn.flush();
                            std::thread::sleep(std::time::Duration::from_millis(8));
                        }
                    });
                    self.mover = Some((stop, mover));
                    self.go(Step::Mouse);
                }
                Step::Mouse if elapsed.as_secs() >= 5 => {
                    if let Some((stop, mover)) = self.mover.take() {
                        stop.store(true, std::sync::atomic::Ordering::Relaxed);
                        let _ = mover.join();
                    }
                    // Closed again: hidden, its GUI kept alive.
                    self.app.as_mut().unwrap().close_editor();
                    self.go(Step::Hidden);
                }
                Step::Hidden => {
                    if elapsed >= std::time::Duration::from_secs(10) {
                        self.go(Step::Done);
                        self.app.as_mut().unwrap().graceful_shutdown_plugins();
                        ctx.request_repaint();
                    } else {
                        ctx.request_repaint_after(
                            std::time::Duration::from_secs(11).saturating_sub(elapsed),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    let results = std::sync::Arc::new(Mutex::new(Vec::new()));
    let app = CostApp {
        app: None,
        info,
        probe: Probe {
            conn,
            root,
            watched: None,
            unmaps: 0,
            maps: 0,
        },
        step: Step::Settle,
        step_at: std::time::Instant::now(),
        frames: 0,
        cpu_at: 0.0,
        gui_cpu_at: 0.0,
        causes: Default::default(),
        threads_at: Default::default(),
        wakes_at: 0,
        engine: Some(engine),
        audio: audio_stats,
        mover: None,
        results: results.clone(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic idle cost live test")
            .with_inner_size([1200.0, 800.0])
            .with_position([100.0, 100.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-idle-cost-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
    audio_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    audio_thread.join().expect("the audio stand-in ran clean");
    let results = results.lock_ignore_poison();
    eprintln!("[cost] {}: {results:#?}", path.display());
    assert!(!results.iter().any(|r| r == "never docked"));
}

/// A window's pixels (32-bit BGRX rows) as a second X connection reads
/// them, or `None` while it isn't viewable.
fn window_image(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
) -> Option<(u16, u16, Vec<u8>)> {
    use x11rb::protocol::xproto::ImageFormat;
    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    let image = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            window,
            0,
            0,
            geometry.width,
            geometry.height,
            !0,
        )
        .ok()?
        .reply()
        .ok()?;
    Some((geometry.width, geometry.height, image.data))
}

/// The share of pixels that differ from the first one: 0 for a blank
/// (black, or any single colour) window.
fn drawn_share(image: &(u16, u16, Vec<u8>)) -> f64 {
    let px = image.2.as_chunks::<4>().0;
    let Some(first) = px.first() else { return 0.0 };
    px.iter().filter(|p| p[..3] != first[..3]).count() as f64 / px.len() as f64
}

/// Pixels that differ between two same-sized images.
fn changed_pixels(a: &(u16, u16, Vec<u8>), b: &(u16, u16, Vec<u8>)) -> Option<usize> {
    ((a.0, a.1) == (b.0, b.1)).then(|| {
        a.2.as_chunks::<4>()
            .0
            .iter()
            .zip(b.2.as_chunks::<4>().0)
            .filter(|(p, q)| p[..3] != q[..3])
            .count()
    })
}

/// Writes `image` as a binary PPM under `target/live/`.
fn save_ppm(image: &(u16, u16, Vec<u8>), name: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/live");
    let _ = std::fs::create_dir_all(&dir);
    let mut out = format!("P6\n{} {}\n255\n", image.0, image.1).into_bytes();
    for p in image.2.as_chunks::<4>().0 {
        out.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    let _ = std::fs::write(dir.join(format!("{name}.ppm")), out);
}

/// A cycle number from the environment variable `name`, 0 without one.
fn env_cycle(name: &str) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// A click at (`x`, `y`) inside `top` (physical pixels): a synthetic
/// press and release sent to the deepest viewable window there, as a
/// user's click would arrive (no XTest).
fn click_in(conn: &x11rb::rust_connection::RustConnection, top: u32, x: i16, y: i16) {
    use x11rb::protocol::xproto::{ButtonPressEvent, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT};
    let (mut window, mut lx, mut ly) = (top, x, y);
    'descend: while let Some(tree) = conn.query_tree(window).ok().and_then(|c| c.reply().ok()) {
        for child in tree.children.into_iter().rev() {
            let viewable = conn
                .get_window_attributes(child)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
            let Some(g) = conn.get_geometry(child).ok().and_then(|c| c.reply().ok()) else {
                continue;
            };
            if viewable
                && lx >= g.x
                && ly >= g.y
                && (lx - g.x) < g.width as i16
                && (ly - g.y) < g.height as i16
            {
                window = child;
                lx -= g.x;
                ly -= g.y;
                continue 'descend;
            }
        }
        break;
    }
    let root = conn.setup().roots[0].root;
    let (rx, ry) = conn
        .translate_coordinates(window, root, lx, ly)
        .ok()
        .and_then(|c| c.reply().ok())
        .map_or((0, 0), |t| (t.dst_x, t.dst_y));
    let _ = conn.warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, lx, ly);
    for (response_type, state, mask) in [
        (BUTTON_PRESS_EVENT, 0u16, EventMask::BUTTON_PRESS),
        (BUTTON_RELEASE_EVENT, 0x100, EventMask::BUTTON_RELEASE),
    ] {
        let event = ButtonPressEvent {
            response_type,
            detail: 1,
            sequence: 0,
            time: x11rb::CURRENT_TIME,
            root,
            event: window,
            child: x11rb::NONE,
            root_x: rx,
            root_y: ry,
            event_x: lx,
            event_y: ly,
            state: state.into(),
            same_screen: true,
        };
        let _ = conn.send_event(true, window, mask, event);
        let _ = conn.flush();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    eprintln!("[destroy] clicked ({x}, {y}) in {top:#x}: window {window:#x} at ({lx}, {ly})");
}

/// Destroying a hidden editor's GUI (CLAP `gui.destroy`, a VST3 view's
/// `removed` and release) and building it again, while a held note keeps
/// the plugin rendering on a stand-in audio thread: Vital (CLAP), Surge XT
/// (CLAP) and Surge XT (VST3), three cycles each. Per cycle it reports
/// how long the recreated GUI took to draw, whether it draws (not one
/// colour), lives (its pixels change with the note held) and follows a
/// host-side parameter change, the plugin's threads' CPU while hidden and
/// once destroyed, and any silent audio block or lost lock. Snapshots go
/// to `target/live/*.ppm`. Needs `DISPLAY`; a plugin not installed is
/// skipped. `cargo test destroyed_editor_live -- --ignored --nocapture`
/// (`SLIMPHONIC_LIVE_ONLY=Vital`, `SLIMPHONIC_LIVE_CYCLES`,
/// `SLIMPHONIC_LIVE_PHASE_SECS` narrow it).
#[test]
#[ignore]
fn destroyed_editor_live_recreates() {
    use crate::plugin_format::ScannedPlugin as _;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let clap = |path: std::path::PathBuf| {
        plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .find(|i| i.kind() == crate::HostedKind::Instrument)
            .map(|i| (i.source(), format!("{} (CLAP)", i.name)))
    };
    let mut plugins = Vec::new();
    plugins.extend(clap(home.join(".clap/Vital.clap")));
    plugins.extend(clap("/usr/lib/clap/Surge XT.clap".into()));
    plugins.extend(
        crate::vst3_host::scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument && p.so_path.starts_with("/usr/lib/vst3/Surge XT.vst3"))
            .map(|i| (i.source(), format!("{} (VST3)", i.name))),
    );
    if let Ok(only) = std::env::var("SLIMPHONIC_LIVE_ONLY") {
        // "Surge_XT_CLAP" picks "Surge XT (CLAP)".
        plugins.retain(|p| {
            p.1.replace(['(', ')'], "")
                .replace(' ', "_")
                .contains(&only)
        });
    }
    if plugins.is_empty() {
        eprintln!("skipping: none of the plugins installed");
        return;
    }
    let env_number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|c| c.parse().ok())
            .unwrap_or(default)
    };
    let cycles = env_number("SLIMPHONIC_LIVE_CYCLES", 3) as u32;
    let phase_secs = env_number("SLIMPHONIC_LIVE_PHASE_SECS", 5);
    // "x,y/x,y": clicks (physical pixels in the companion) made once the
    // first GUI drew, to see which UI state a recreate keeps.
    let clicks: Vec<(i16, i16)> = std::env::var("SLIMPHONIC_LIVE_CLICKS")
        .unwrap_or_default()
        .split('/')
        .filter_map(|c| {
            let (x, y) = c.split_once(',')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        })
        .collect();
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;

    /// The stand-in audio thread's view per phase: blocks, silent blocks
    /// once the note has sounded, and the worst block time (ns).
    #[derive(Default)]
    struct AudioWatch {
        blocks: AtomicU64,
        silent: AtomicU64,
        worst_ns: AtomicU64,
        /// The note has sounded since the last load.
        sounding: AtomicBool,
        /// Silence counts (not during a load).
        armed: AtomicBool,
    }
    const BLOCK: usize = 256;
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).expect("fake device");
    let watch = std::sync::Arc::new(AudioWatch::default());
    let audio_stop = std::sync::Arc::new(AtomicBool::new(false));
    let audio_thread = {
        let (watch, stop) = (watch.clone(), audio_stop.clone());
        std::thread::Builder::new()
            .name("audio stand-in".into())
            .spawn(move || {
                let period = Duration::from_secs_f64(BLOCK as f64 / 48_000.0);
                let mut next = Instant::now();
                while !stop.load(Relaxed) {
                    let start = Instant::now();
                    if !driver.pump(BLOCK) {
                        // No stream yet, or shut down.
                        std::thread::sleep(period);
                        next = Instant::now();
                        continue;
                    }
                    watch
                        .worst_ns
                        .fetch_max(start.elapsed().as_nanos() as u64, Relaxed);
                    let peak = driver.output().iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    watch.blocks.fetch_add(1, Relaxed);
                    if peak > 1e-5 {
                        watch.sounding.store(true, Relaxed);
                    } else if watch.sounding.load(Relaxed) && watch.armed.load(Relaxed) {
                        watch.silent.fetch_add(1, Relaxed);
                    }
                    next += period;
                    if let Some(wait) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                }
            })
            .expect("spawns")
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Step {
        /// Waiting for the GUI to dock, map and draw.
        Showing,
        /// Drawn; a moment to settle before the checks.
        Settle,
        /// Two snapshots apart in time, then a parameter change.
        Alive,
        /// After the parameter change.
        Param,
        /// Hidden (the app's ordinary close).
        Hidden,
        /// Its GUI destroyed.
        Destroyed,
        Done,
    }

    type Image = (u16, u16, Vec<u8>);

    struct DestroyApp {
        app: Option<SlimphonicApp>,
        engine: Option<crate::audio::AudioEngine>,
        plugins: Vec<(crate::plugin_source::PluginSource, String)>,
        current: usize,
        cycle: u32,
        cycles: u32,
        phase_secs: u64,
        clicks: Vec<(i16, i16)>,
        probe: Probe,
        step: Step,
        step_at: Instant,
        /// When the editor was asked to open, for the time to first draw.
        opened_at: Instant,
        snapshot: Option<Image>,
        threads_at: std::collections::HashMap<u32, (String, u64)>,
        dropouts_at: Option<crate::audio::DropoutSnapshot>,
        watch: std::sync::Arc<AudioWatch>,
        results: std::sync::Arc<Mutex<Vec<String>>>,
        failures: std::sync::Arc<Mutex<Vec<String>>>,
    }

    impl DestroyApp {
        fn label(&self) -> String {
            let name = self.plugins.get(self.current).map_or("-", |p| p.1.as_str());
            format!("{name} cycle {}", self.cycle)
        }
        fn report(&self, line: String) {
            eprintln!("[destroy] {line}");
            self.results.lock_ignore_poison().push(line);
        }
        fn fail(&mut self, msg: String) {
            eprintln!("[destroy] FAIL {msg}");
            self.failures.lock_ignore_poison().push(msg);
        }
        fn companion(&self) -> Option<u32> {
            self.app.as_ref()?.tracks[0]
                .view
                .embedded_gui
                .as_ref()
                .map(|w| w.window_id() as u32)
        }
        fn image(&self) -> Option<Image> {
            window_image(&self.probe.conn, self.companion()?)
        }
        fn dropouts(&self) -> Option<crate::audio::DropoutSnapshot> {
            Some(self.app.as_ref()?.audio.as_ref()?.dropouts().snapshot())
        }
        /// The plugin's own threads (neither this test's GUI thread nor
        /// its audio thread) over the phase just ending, as a share of one
        /// core, and the busiest of them.
        fn plugin_thread_cpu(&self, secs: f64) -> (f64, String) {
            let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
            let gui_tid = unsafe { libc::gettid() } as u32;
            let mut busy: Vec<(String, f64)> = thread_ticks()
                .into_iter()
                .filter(|(tid, (name, _))| *tid != gui_tid && name != "audio stand-in")
                .map(|(tid, (name, now))| {
                    let before = self.threads_at.get(&tid).map_or(0, |t| t.1);
                    let share = 100.0 * (now - before.min(now)) as f64 / ticks_per_sec / secs;
                    (name, share)
                })
                .filter(|(_, share)| *share > 0.0)
                .collect();
            busy.sort_by(|a, b| b.1.total_cmp(&a.1));
            let total = busy.iter().map(|b| b.1).sum();
            let top = busy
                .iter()
                .take(4)
                .map(|(n, s)| format!("{n} {s:.1}%"))
                .collect::<Vec<_>>()
                .join(", ");
            (total, top)
        }
        fn go(&mut self, step: Step) {
            let secs = self.step_at.elapsed().as_secs_f64();
            if matches!(self.step, Step::Hidden | Step::Destroyed) {
                let (total, top) = self.plugin_thread_cpu(secs);
                let line = format!(
                    "{}: {:?} {secs:.1} s: plugin threads {total:.1} % of a core [{top}]",
                    self.label(),
                    self.step
                );
                self.report(line);
            }
            // Every phase but a load's own opening, where the swap is
            // allowed its silence.
            let loading = self.step == Step::Showing && self.cycle == 0;
            let silent = self.watch.silent.swap(0, Relaxed);
            let worst = self.watch.worst_ns.swap(0, Relaxed);
            let blocks = self.watch.blocks.swap(0, Relaxed);
            let (mut overruns, mut lost) = (0, Vec::new());
            if let (Some(now), Some(at)) = (self.dropouts(), self.dropouts_at) {
                for ((name, n), (_, before)) in now.iter().zip(at.iter()) {
                    match (name.name, n - before) {
                        (_, 0) => {}
                        ("overrun_blocks", d) => overruns = d,
                        (name, d) => lost.push(format!("{name} {d}")),
                    }
                }
            }
            if !loading && self.step != Step::Done && blocks > 0 {
                let line = format!(
                    "{}: audio during {:?}: {blocks} blocks, {silent} silent, {overruns} \
                     overruns, lost {lost:?}, worst block {:.0} us",
                    self.label(),
                    self.step,
                    worst as f64 * 1e-3
                );
                self.report(line);
                if silent > 0 || !lost.is_empty() {
                    let msg = format!("{}: audio gap during {:?}", self.label(), self.step);
                    self.fail(msg);
                }
            }
            self.dropouts_at = self.dropouts();
            self.threads_at = thread_ticks();
            self.step = step;
            self.step_at = Instant::now();
        }
        /// Loads the current plugin (a fresh track, or a swap), holds a
        /// note and opens its editor.
        fn load_current(&mut self) {
            let (source, name) = self.plugins[self.current].clone();
            eprintln!("[destroy] load {name}");
            self.watch.armed.store(false, Relaxed);
            self.watch.sounding.store(false, Relaxed);
            let app = self.app.as_mut().unwrap();
            if app.tracks.is_empty() {
                app.add_track_with_plugin(&source, &name);
            } else {
                app.change_instrument_to_plugin(0, &source, &name);
            }
            app.open_editor_exclusively(0);
            app.tracks[0].track.note_on(48, 100);
            self.cycle = 0;
            self.opened_at = Instant::now();
            self.go(Step::Showing);
        }
        /// A control the GUI shows, moved a good way along its range but
        /// never to silence.
        fn move_a_param(&mut self) -> Option<String> {
            let app = self.app.as_ref()?;
            let handle = app.tracks[0].slot.handle()?;
            let wanted = [
                "volume",
                "global volume",
                "osc 1 level",
                "oscillator 1 level",
            ];
            let control = wanted
                .iter()
                .find_map(|w| {
                    handle
                        .controls
                        .iter()
                        .find(|c| c.name().to_lowercase() == *w)
                })
                .or_else(|| handle.controls.first())?;
            let (min, max) = (control.range.min(), control.range.max());
            let now = control.value.get();
            let target = if now - min > max - now {
                min + 0.4 * (max - min)
            } else {
                max
            };
            control.value.set(target);
            Some(format!("{} {now:.3} -> {target:.3}", control.name()))
        }
        /// On to the next plugin, or done.
        fn next_plugin(&mut self) {
            if self.current + 1 < self.plugins.len() {
                // Reported under the outgoing plugin's name.
                self.go(Step::Showing);
                self.current += 1;
                self.load_current();
            } else {
                self.go(Step::Done);
                self.app.as_mut().unwrap().graceful_shutdown_plugins();
            }
        }
    }

    impl eframe::App for DestroyApp {
        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let ctx = &ui.ctx().clone();
            if self.step == Step::Done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if self.app.is_none() {
                self.app = Some(SlimphonicApp::new(ctx.clone(), self.engine.take(), None));
                self.load_current();
            }
            eframe::App::ui(self.app.as_mut().unwrap(), ui, frame);
            let elapsed = self.step_at.elapsed();
            let mut repaint = Duration::from_millis(16);
            match self.step {
                Step::Showing => {
                    let seen = self.companion().map(|c| self.probe.seen(c));
                    let image = (seen == Some(DOCKED_AND_VIEWABLE))
                        .then(|| self.image())
                        .flatten();
                    let share = image.as_ref().map_or(0.0, drawn_share);
                    if share > 0.05 {
                        let image = image.unwrap();
                        let ms = self.opened_at.elapsed().as_secs_f64() * 1e3;
                        let line = format!(
                            "{}: drawn {ms:.0} ms after opening ({:.0} % of {}x{} not \
                             background)",
                            self.label(),
                            share * 100.0,
                            image.0,
                            image.1
                        );
                        self.report(line);
                        self.go(Step::Settle);
                    } else if elapsed >= Duration::from_secs(15) {
                        if let Some(image) = self.image() {
                            save_ppm(&image, &format!("destroy-fail-{}", self.current));
                        }
                        let msg = format!(
                            "{}: not drawn 15 s after opening: {seen:?}, {:.1} % drawn",
                            self.label(),
                            share * 100.0
                        );
                        self.fail(msg);
                        self.next_plugin();
                    }
                }
                Step::Settle
                    if self.cycle == env_cycle("SLIMPHONIC_LIVE_CLICK_CYCLE")
                        && elapsed >= Duration::from_millis(1500)
                        && !self.clicks.is_empty() =>
                {
                    let (x, y) = self.clicks.remove(0);
                    if let Some(companion) = self.companion() {
                        click_in(&self.probe.conn, companion, x, y);
                    }
                    self.step_at = Instant::now() - Duration::from_millis(500);
                }
                Step::Settle if elapsed >= Duration::from_millis(1500) => {
                    self.watch.armed.store(true, Relaxed);
                    self.snapshot = self.image();
                    self.go(Step::Alive);
                }
                Step::Alive if elapsed >= Duration::from_millis(700) => {
                    let now = self.image();
                    let alive = match (&self.snapshot, &now) {
                        (Some(a), Some(b)) => changed_pixels(a, b),
                        _ => None,
                    };
                    let moved = self.move_a_param();
                    let line = format!(
                        "{}: change over 0.7 s, nothing moved: {alive:?} px; then {moved:?}",
                        self.label()
                    );
                    self.report(line);
                    self.snapshot = now;
                    self.go(Step::Param);
                }
                Step::Param if elapsed >= Duration::from_millis(700) => {
                    let now = self.image();
                    let changed = match (&self.snapshot, &now) {
                        (Some(a), Some(b)) => changed_pixels(a, b),
                        _ => None,
                    };
                    if let Some(image) = &now {
                        let name = self.plugins[self.current].1.replace([' ', '(', ')'], "_");
                        save_ppm(image, &format!("destroy-{name}-{}", self.cycle));
                    }
                    let line = format!(
                        "{}: change over 0.7 s after the param move: {changed:?} px",
                        self.label()
                    );
                    self.report(line);
                    // Its volume control is on screen: a GUI that doesn't
                    // follow it is frozen or drawn at the wrong size.
                    if changed.unwrap_or(0) == 0 {
                        let msg = format!("{}: the param move changed nothing", self.label());
                        self.fail(msg);
                    }
                    if self.cycle >= self.cycles {
                        self.next_plugin();
                    } else {
                        self.app.as_mut().unwrap().close_editor();
                        self.go(Step::Hidden);
                    }
                }
                Step::Hidden => {
                    repaint = Duration::from_millis(100);
                    if elapsed >= Duration::from_secs(self.phase_secs) {
                        // The app's own destroy, its clock run out.
                        let app = self.app.as_mut().unwrap();
                        let stamped = app.tracks[0].view.gui_hidden_since.is_some();
                        let start = Instant::now();
                        // Backdated, so the recreate cooldown starts now.
                        if let Some(since) = app.tracks[0].view.gui_hidden_since.as_mut() {
                            *since -= crate::app_tracks::GUI_DESTROY_AFTER_HIDDEN_SECS;
                        }
                        app.destroy_long_hidden_editors(app.ui_time);
                        let ms = start.elapsed().as_secs_f64() * 1e3;
                        let destroyed = app.tracks[0].view.embedded_gui.is_none()
                            && app.tracks[0].view.gui_hidden_since.is_none();
                        let line = format!("{}: destroy took {ms:.1} ms", self.label());
                        self.report(line);
                        if !stamped || !destroyed {
                            let msg = format!(
                                "{}: hidden clock stamped {stamped}, destroyed {destroyed}",
                                self.label()
                            );
                            self.fail(msg);
                        }
                        self.go(Step::Destroyed);
                    }
                }
                Step::Destroyed => {
                    repaint = Duration::from_millis(100);
                    if elapsed >= Duration::from_secs(self.phase_secs) {
                        self.cycle += 1;
                        self.app.as_mut().unwrap().open_editor_exclusively(0);
                        self.opened_at = Instant::now();
                        self.go(Step::Showing);
                    }
                }
                _ => {}
            }
            ctx.request_repaint_after(repaint);
        }
    }

    let results = std::sync::Arc::new(Mutex::new(Vec::new()));
    let failures = std::sync::Arc::new(Mutex::new(Vec::new()));
    let app = DestroyApp {
        app: None,
        engine: Some(engine),
        plugins,
        current: 0,
        cycle: 0,
        cycles,
        phase_secs,
        clicks,
        probe: Probe {
            conn,
            root,
            watched: None,
            unmaps: 0,
            maps: 0,
        },
        step: Step::Showing,
        step_at: Instant::now(),
        opened_at: Instant::now(),
        snapshot: None,
        threads_at: Default::default(),
        dropouts_at: None,
        watch: watch.clone(),
        results: results.clone(),
        failures: failures.clone(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Slimphonic destroyed editor live test")
            .with_inner_size([900.0, 600.0])
            .with_position([50.0, 50.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true).with_x11();
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-destroyed-editor-live-test",
        options,
        Box::new(|cc| {
            crate::embedded_gui::keep_foreign_x_errors_from_winit(cc);
            Ok(Box::new(app))
        }),
    )
    .expect("eframe runs");
    audio_stop.store(true, Relaxed);
    audio_thread.join().expect("the audio stand-in ran clean");
    eprintln!("[destroy] summary:");
    for line in results.lock_ignore_poison().iter() {
        eprintln!("[destroy]   {line}");
    }
    let failures = failures.lock_ignore_poison();
    assert!(failures.is_empty(), "{failures:#?}");
}
