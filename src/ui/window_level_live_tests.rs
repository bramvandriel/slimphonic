//! Live, on the real X server and window manager: an editor-like viewport
//! leveled by `editor_window_level` stays above the main window when the
//! main window is activated, and drops below it while a modal dialog shows
//! there. `#[ignore]`d: it opens windows for a few seconds. Run alone (one
//! event loop per process): `cargo test window_level_live -- --ignored
//! --nocapture`.

use super::*;
use std::sync::{Arc, Mutex};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask};

const MAIN: &str = "slimphonic-window-level-live-main";
const EDITOR: &str = "slimphonic-window-level-live-editor";

struct LiveApp {
    frame: u32,
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    results: Arc<Mutex<Vec<String>>>,
}

impl LiveApp {
    fn atom(&self, name: &[u8]) -> u32 {
        self.conn
            .intern_atom(false, name)
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    fn client_of_class(&self, class: &str) -> Option<u32> {
        let list = self.atom(b"_NET_CLIENT_LIST");
        let clients: Vec<u32> = self
            .conn
            .get_property(false, self.root, list, AtomEnum::WINDOW, 0, 4096)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .collect();
        clients.into_iter().find(|&w| {
            self.conn
                .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| crate::embedded_gui::wm_class_is(&r.value, class))
        })
    }

    /// Asks the window manager to activate (and raise) `window`, as a
    /// pager would.
    fn activate(&self, window: u32) {
        let event = ClientMessageEvent::new(
            32,
            window,
            self.atom(b"_NET_ACTIVE_WINDOW"),
            [2, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
        let _ = self.conn.flush();
    }

    /// Whether `upper` stacks above `lower` (`_NET_CLIENT_LIST_STACKING`,
    /// bottom to top).
    fn above(&self, upper: u32, lower: u32) -> Option<bool> {
        let list = self.atom(b"_NET_CLIENT_LIST_STACKING");
        let order: Vec<u32> = self
            .conn
            .get_property(false, self.root, list, AtomEnum::WINDOW, 0, 4096)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .collect();
        let pos = |w| order.iter().position(|&x| x == w);
        Some(pos(upper)? > pos(lower)?)
    }
}

impl eframe::App for LiveApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame += 1;
        note_window_focus(ctx, ctx.input(|i| i.focused));
        let modal = (120..200).contains(&self.frame);
        if modal {
            // What the quit question does: the main window on top.
            crate::ui::confirm_modal(ctx, "Live", "modal", &["OK"], 0);
        }
        if self.frame == 120 {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.frame == 200 {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal,
            ));
        }
        egui::CentralPanel::default().show(ctx, |ui| ui.label("main"));
        let viewport_id = egui::ViewportId::from_hash_of("window_level_live_editor");
        let builder = egui::ViewportBuilder::default()
            .with_title("editor")
            .with_app_id(EDITOR)
            .with_inner_size([300.0, 200.0])
            .with_position([150.0, 150.0]);
        ctx.show_viewport_immediate(viewport_id, builder, |ctx, _| {
            egui::CentralPanel::default().show(ctx, |ui| ui.label("editor"));
            note_window_focus(ctx, ctx.input(|i| i.focused));
            let level = editor_window_level(ctx);
            let id = egui::Id::new("live_level_sent");
            if ctx.memory(|m| m.data.get_temp::<egui::WindowLevel>(id)) != Some(level) {
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                ctx.memory_mut(|m| m.data.insert_temp(id, level));
            }
        });
        if let (Some(main), Some(editor)) =
            (self.client_of_class(MAIN), self.client_of_class(EDITOR))
        {
            let record = |what: &str| {
                let line = format!("{what}: editor above main = {:?}", self.above(editor, main));
                self.results.lock().unwrap().push(line);
            };
            match self.frame {
                40 => self.activate(main),
                100 => record("main activated"),
                180 => record("modal dialog"),
                240 => self.activate(main),
                290 => {
                    record("after the dialog");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

#[test]
#[ignore]
fn window_level_live_keeps_the_editor_above_the_main_window() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping: no DISPLAY");
        return;
    }
    let (conn, screen) = x11rb::connect(None).expect("X server");
    let root = conn.setup().roots[screen].root;
    let results = Arc::new(Mutex::new(Vec::new()));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("main")
            .with_app_id(MAIN)
            .with_inner_size([600.0, 400.0])
            .with_position([100.0, 100.0]),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    let shared = results.clone();
    eframe::run_native(
        "slimphonic-window-level-live",
        options,
        Box::new(move |_| {
            Ok(Box::new(LiveApp {
                frame: 0,
                conn,
                root,
                results: shared,
            }))
        }),
    )
    .expect("eframe runs");
    let results = results.lock().unwrap();
    assert_eq!(
        *results,
        vec![
            "main activated: editor above main = Some(true)".to_string(),
            "modal dialog: editor above main = Some(false)".to_string(),
            "after the dialog: editor above main = Some(true)".to_string(),
        ]
    );
}
