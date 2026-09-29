//! Live check of a native plugin GUI docked in its wrapper window, on the
//! real X server with the real Vital (`~/.clap/Vital.clap`), through
//! `draw_native_gui_or_fallback` exactly as the instrument editor calls
//! it: a fresh instance docks and maps within a few frames and then is
//! never unmapped while another window of this app, or another
//! application, is activated, or while the wrapper moves; hiding the
//! wrapper hides it and showing the wrapper again brings it back docked.
//! `#[ignore]`d: it opens real windows for a few seconds. Run with
//! `cargo test native_gui_live -- --ignored --nocapture`; it skips itself
//! without `DISPLAY` or Vital. One test only: winit allows one event loop
//! per process.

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
    hidden_since: Option<f64>,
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame += 1;
        egui::CentralPanel::default().show(ctx, |ui| {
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
        let access = NativeGuiAccess(&self.owner);
        let embedded = &mut self.embedded;
        let hidden_since = &mut self.hidden_since;
        let mut wrapper_pos = None;
        // Kept alive while hidden, as the instrument editor does.
        ctx.show_viewport_immediate(viewport_id, builder, |ctx, _| {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(wrapper_visible));
            if !wrapper_visible {
                return;
            }
            wrapper_pos = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_native_gui_or_fallback(
                    ctx,
                    ui,
                    true,
                    &access,
                    embedded,
                    hidden_since,
                    None,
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
    let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".clap/Vital.clap");
    let Some(info) = plugins_in_file(&path).into_iter().next() else {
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
        hidden_since: None,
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
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-live-test",
        options,
        Box::new(|_| Ok(Box::new(app))),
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
                .into_iter()
                .find(|i| i.is_instrument)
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
        fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
            self.frame += 1;
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("Slimphonic instrument swap live test");
            });
            if self.done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if self.app.is_none() {
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                app.add_track_with_clap_plugin(
                    std::path::Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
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
            let companion = track.embedded_gui.as_ref().map(|w| w.window_id() as u32);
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
                            std::path::Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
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
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "slimphonic-swap-live-test",
        options,
        Box::new(|_| Ok(Box::new(app))),
    )
    .expect("eframe runs");
    let failures = failures.lock_ignore_poison();
    assert!(failures.is_empty(), "{failures:#?}");
}
