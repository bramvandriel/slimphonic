//! A sandboxed plugin's own window, against the fake CLAP plugin with a window hosted in the
//! child (`fake_with_gui`): each row crosses with its arguments and its answer is kept for the
//! wrapper's every-frame calls, `embed` hands the plugin the X11 window the app passed, a size
//! the plugin asks for and its closing reach the app once; a `create` the child does not answer
//! falls back within 2 s, makes no companion window and leaves the Generic tab waiting on
//! nothing; the 60 s hidden-window rule destroys the window in the child. No window is ever opened: the fake draws nothing and no test lets the wrapper
//! make its companion window.

use super::failure_tests::find;
use super::link::{Reply, Request};
use super::{instantiate_effect, Hosting, SandboxedGui};
use crate::clap_host::fake_plugin::{
    fake_effect_sized, FakeDiscovery, FakeState, FAKE_PRESET, OTHER_PRESET,
};
use crate::effects::{Effect, EffectSlot, MAX_BLOCK_FRAMES};
use crate::lock::LockIgnorePoison;
use crate::plugin_gui::NativeGui;
use crate::plugin_source::{Instantiated, PluginSource};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use test_tmp::TestDir;

/// The library path a child hosts the fake with a window for, instead of loading it.
const FAKE_GUI_PATH: &str = "/nowhere/sandboxed-fake-gui.clap";

/// The fake hosted in this child process.
static FAKE: OnceLock<Arc<FakeState>> = OnceLock::new();

/// What a test has the fake in the child do before it reports what it saw.
#[derive(Serialize, Deserialize)]
pub(crate) enum FakeGuiAct {
    Nothing,
    /// The plugin asks for this size of its window.
    AskResize(u32, u32),
    /// The plugin closes its window.
    Close,
    /// The plugin marks its state changed (`clap_host_state.mark_dirty`).
    MarkDirty,
    /// From now on the plugin also marks its state changed inside each state load.
    MarkDirtyInLoads,
    /// The plugin makes a hidden window, on a thread that must be ready for one.
    #[cfg(windows)]
    HiddenWindow,
}

/// The fake's window calls since the last report.
#[derive(Serialize, Deserialize)]
pub(crate) struct FakeGuiSeen {
    calls: Vec<String>,
    sizes: Vec<String>,
    scales: Vec<f64>,
    /// The X11 window `set_parent` was last given.
    parent: u64,
    /// Preset-discovery providers created in the child so far.
    discovery_creates: usize,
    /// `FakeGuiAct::HiddenWindow`'s window, else 0.
    hidden_window: u64,
}

/// In the child: the fake with an embeddable, resizable window, for `source` at
/// `FAKE_GUI_PATH`.
pub(super) fn fake_with_gui(source: &PluginSource) -> Option<Instantiated<Box<dyn Effect>>> {
    if source.path() != Path::new(FAKE_GUI_PATH) {
        return None;
    }
    let state = FAKE.get_or_init(|| {
        let state = FakeState::default();
        state.answers.lock_ignore_poison().push(c"clap.gui");
        state.answers.lock_ignore_poison().push(c"clap.state");
        state
            .answers
            .lock_ignore_poison()
            .push(c"clap.preset-load/2");
        *state.preset_extension.lock_ignore_poison() = Some("fxp");
        *state.discovery.lock_ignore_poison() = Some(FakeDiscovery {
            types: vec![(Some("Fake preset".to_string()), Some("fxp".to_string()))],
        });
        state.gui_embeddable.store(true, Ordering::Relaxed);
        state.gui_resizable.store(true, Ordering::Relaxed);
        Arc::new(state)
    });
    let (mut plugin, controls) = fake_effect_sized(state.clone(), "Fake", MAX_BLOCK_FRAMES);
    let (native_gui, facts) = crate::plugin_source::detach_effect(&mut plugin);
    Some(Instantiated {
        plugin,
        controls,
        state_refused: false,
        native_gui,
        facts,
    })
}

/// In the child: `act`, then what the fake saw since the last report.
pub(super) fn fake_gui(act: FakeGuiAct) -> FakeGuiSeen {
    let state = FAKE.get().expect("the fake is hosted");
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut hidden_window = 0;
    match act {
        #[cfg(windows)]
        FakeGuiAct::HiddenWindow => hidden_window = make_hidden_window(),
        FakeGuiAct::Nothing => {}
        FakeGuiAct::AskResize(width, height) => state.request_gui_resize(width, height),
        FakeGuiAct::Close => state.close_gui(false),
        FakeGuiAct::MarkDirty => state.mark_dirty(),
        FakeGuiAct::MarkDirtyInLoads => state.mark_dirty_in_load.store(true, Ordering::Relaxed),
    }
    FakeGuiSeen {
        calls: state.take_gui_calls(),
        sizes: std::mem::take(&mut *state.gui_size_calls.lock_ignore_poison()),
        scales: std::mem::take(&mut *state.gui_scales.lock_ignore_poison()),
        parent: state.gui_parent.load(Ordering::Relaxed),
        discovery_creates: state.discovery_creates.load(Ordering::Relaxed),
        hidden_window,
    }
}

/// In the child: a window nobody sees, once the thread is found ready for a plugin's.
#[cfg(windows)]
fn make_hidden_window() -> u64 {
    use windows_sys::Win32::{System::Com, UI::HiDpi as dpi};
    let window = crate::embedded_gui::windows_tests::hidden(std::ptr::null_mut(), 0);
    let (mut apartment, mut qualifier) = (Com::APTTYPE_MTA, 0);
    // SAFETY: a live window of this thread and two live out pointers.
    unsafe {
        let aware = dpi::GetWindowDpiAwarenessContext(window);
        let wanted = dpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
        assert_ne!(dpi::AreDpiAwarenessContextsEqual(aware, wanted), 0);
        Com::CoGetApartmentType(&mut apartment, &mut qualifier);
    }
    // The apartment OLE makes.
    assert!([Com::APTTYPE_STA, Com::APTTYPE_MAINSTA].contains(&apartment));
    window as u64
}

#[cfg(windows)]
#[test]
fn a_message_posted_to_a_plugins_hidden_window_is_handled_with_no_editor_open() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_CLOSE};
    let mut loaded = sandboxed_fake();
    let gui = sandboxed(loaded.native_gui.as_deref_mut().unwrap());
    let window = ask_fake(gui, FakeGuiAct::HiddenWindow).hidden_window as *mut _;
    assert!(!gui.gui_created());
    // SAFETY: the child's window, which the message closes, or a number that is none.
    unsafe {
        assert_ne!(IsWindow(window), 0);
        assert_ne!(PostMessageW(window, WM_CLOSE, 0, 0), 0);
        tick_until(gui, |_| (IsWindow(window) == 0).then_some(()));
    }
}

/// The child's own window: the plugin parented into it, the DAW's keys pressed there coming back
/// under the grab the app told, and the user's [X] hiding it until it is asked for again.
#[cfg(windows)]
#[test]
fn the_childs_own_window_holds_the_plugin_gives_the_daw_its_keys_and_closes() {
    use crate::embedded_gui::KeyGrab;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    let mut loaded = sandboxed_fake();
    let gui = sandboxed(loaded.native_gui.as_deref_mut().unwrap());
    assert!(!gui.supported() && gui.external_window());
    assert!(gui.set_external_window_visible(true, "Fake", 1.0));
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(
        seen.calls,
        ["create embedded", "scale", "set_parent", "show"]
    );
    let window = seen.parent as *mut _;
    // SAFETY: the child's window, alive until its plugin goes.
    let post = |message, key| unsafe { assert_ne!(wm::PostMessageW(window, message, key, 1), 0) };

    let (space, a) = (0x20, 0x41);
    let note = vec![(egui::Key::A, true), (egui::Key::A, false)];
    // A key whose release never comes is let go: this hidden window has no focus.
    for (to_plugin, playing, key, released, transport, notes) in [
        (false, true, space, true, true, vec![]),
        (false, true, a, true, false, note.clone()),
        (false, true, a, false, false, note),
        (false, false, a, true, false, vec![]),
        (true, true, space, true, false, vec![]),
    ] {
        let mut grab = |_| KeyGrab::for_wrapper(to_plugin, playing);
        gui.external_window_keys(&mut grab).expect("shown");
        ask_fake(gui, FakeGuiAct::Nothing);
        post(wm::WM_KEYDOWN, key);
        if released {
            post(wm::WM_KEYUP, key);
        }
        // The child sends the keys at the latest between two answers.
        ask_fake(gui, FakeGuiAct::Nothing);
        ask_fake(gui, FakeGuiAct::Nothing);
        let routed = gui.external_window_keys(&mut grab).expect("shown");
        let case = (to_plugin, playing, key, released);
        assert_eq!(
            (routed.transport, routed.notes),
            (transport, notes),
            "{case:?}"
        );
    }

    post(wm::WM_CLOSE, 0);
    tick_until(gui, |gui| (!gui.external_window_visible()).then_some(()));
    assert!(gui.set_external_window_visible(true, "Fake", 1.0));
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(seen.calls, ["hide", "show"], "the same window");
}

/// Opening the wrapper brings the child's own window back after the user closed it, and one
/// still open to the front, each time once the wrapper has the focus and once per open.
#[cfg(windows)]
#[test]
fn opening_the_wrapper_shows_the_childs_window_again_once_the_wrapper_has_the_focus() {
    let mut app = crate::SlimphonicApp::for_test();
    let slot = fake_slot_on_bus(&mut app);
    let (ctx, mut sent) = (egui::Context::default(), 0);
    // The app's focus pass, then the wrapper button's frame: is it open, was the child told.
    let mut frame = |app: &mut crate::SlimphonicApp, focused: bool| {
        let mut input = egui::RawInput::default();
        let wrapper = crate::ui::effects_ui::effect_viewport_id(slot.id);
        input.viewports.entry(wrapper).or_default().focused = Some(focused);
        crate::headless_frame::run_frame(&ctx, input, |ui| app.send_editor_focus(ui.ctx()));
        let seen = slot.with_native_gui_mut(|gui| {
            let open = gui.external_window_visible();
            gui.set_external_window_visible(open, "Fake", 1.0);
            (open, sandboxed(gui).host().messages_sent())
        });
        let (open, now) = seen.unwrap();
        (open, std::mem::replace(&mut sent, now) != now)
    };
    frame(&mut app, false);
    slot.with_native_gui_mut(|gui| gui.set_external_window_visible(false, "Fake", 1.0));
    frame(&mut app, true);
    for open in [false, true] {
        app.open_editor(crate::editor_window::EditorWindow::Effect(slot.id));
        assert_eq!(frame(&mut app, false), (open, false), "the wrapper first");
        assert_eq!(frame(&mut app, true), (true, true), "shown in front");
        assert_eq!(frame(&mut app, true), (true, false), "once");
    }
}

fn fake_source() -> PluginSource {
    PluginSource::clap(Path::new(FAKE_GUI_PATH), "com.slimphonic.fake")
}

/// The fake with a window through the app's load path, in a host child.
fn sandboxed_fake() -> Instantiated<Box<dyn Effect>> {
    instantiate_effect(
        &fake_source(),
        "Fake",
        48_000,
        None,
        crate::effects::EffectRole::Audio,
        Hosting::Sandboxed,
        Some(256),
    )
    .expect("the fake loads in a host child")
}

fn sandboxed(gui: &mut dyn NativeGui) -> &mut SandboxedGui {
    gui.as_sandboxed_mut().expect("a sandboxed plugin")
}

/// Has the fake in `gui`'s child do `act` and report.
fn ask_fake(gui: &mut SandboxedGui, act: FakeGuiAct) -> FakeGuiSeen {
    match gui
        .host_mut()
        .request(&Request::FakeGui(act), Duration::from_secs(5))
    {
        Ok(Reply::FakeGui(seen)) => seen,
        _ => panic!("the child reports"),
    }
}

/// The app's per-frame `tick` until `got` gives something (at most 5 s).
fn tick_until<T>(gui: &mut SandboxedGui, mut got: impl FnMut(&mut SandboxedGui) -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        gui.tick();
        if let Some(value) = got(gui) {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "nothing came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The sandboxed fake on a new Bus track's chain.
fn fake_slot_on_bus(app: &mut crate::SlimphonicApp) -> Arc<EffectSlot> {
    let loaded = sandboxed_fake();
    let slot = EffectSlot::from_parts(
        "Fake".to_string(),
        fake_source(),
        loaded.controls,
        loaded.plugin,
        loaded.native_gui,
        loaded.facts,
        None,
    );
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    slot
}

#[test]
fn each_window_row_reaches_the_plugin_in_the_child_and_its_answer_is_kept_for_every_frame() {
    let mut loaded = sandboxed_fake();
    let gui = sandboxed(loaded.native_gui.as_deref_mut().unwrap());
    gui.own_window = false;
    let sent = |gui: &SandboxedGui| gui.host().messages_sent();

    assert!(gui.supported());
    let before = sent(gui);
    assert!(gui.supported());
    assert_eq!(sent(gui), before, "asked once");
    assert!(!gui.gui_created());

    assert_eq!(gui.create(1.5), Some((400, 300)));
    assert!(gui.gui_created());
    assert!(gui.can_resize());
    assert!(!gui.scale_fallback_applied());
    let before = sent(gui);
    assert_eq!(gui.create(1.5), Some((400, 300)));
    assert_eq!(
        sent(gui),
        before,
        "the wrapper's every-frame call reads the kept answer"
    );
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(seen.calls, ["create embedded", "scale"]);
    assert_eq!(seen.scales, [1.5]);

    assert!(gui.embed(0x2a0_0007));
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(seen.calls, ["set_parent", "show"]);
    assert_eq!(seen.parent, 0x2a0_0007, "the X11 window the app passed");

    assert_eq!(gui.set_size(640, 480), Some((640, 480)));
    let before = sent(gui);
    assert_eq!(gui.set_size(640, 480), Some((640, 480)));
    // Shown by `embed`; the focus once per change.
    gui.show();
    gui.set_focus(true);
    gui.set_focus(true);
    assert_eq!(sent(gui), before + 1, "only the focus went");
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert!(seen.sizes.contains(&"set_size 640x480".to_string()));

    gui.hide();
    gui.hide();
    gui.show();
    gui.show();
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(seen.calls, ["hide", "show"], "each on a change only");

    ask_fake(gui, FakeGuiAct::AskResize(800, 600));
    let resize = tick_until(gui, |gui| gui.take_pending_resize());
    assert_eq!(resize, (800, 600));
    gui.tick();
    assert_eq!(gui.take_pending_resize(), None, "once");
    assert_eq!(
        gui.create(1.5),
        Some((800, 600)),
        "the size the window took"
    );

    ask_fake(gui, FakeGuiAct::Close);
    tick_until(gui, |gui| gui.was_closed().then_some(()));
    assert!(!gui.was_closed(), "once");
    gui.destroy();
    assert!(!gui.gui_created());
    let seen = ask_fake(gui, FakeGuiAct::Nothing);
    assert_eq!(seen.calls, ["destroy"]);
}

/// The child's main thread asleep when the wrapper first draws the Native tab: the window it
/// asks for is not made within 2 s, no companion window is made, the wrapper bar says the plugin
/// is not responding and the Generic tab lists its controls without waiting.
#[test]
fn a_window_the_child_does_not_make_in_2_s_falls_back_with_no_companion_and_the_generic_tab_waits_on_nothing(
) {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let slot = fake_slot_on_bus(&mut app);
        // Asked while the child still answers.
        let shows = slot.with_native_gui_mut(|gui| gui.supported() || gui.external_window());
        assert_eq!(shows, Some(true));
        slot.with_native_gui_mut(|gui| {
            let asleep = Request::SleepMainThread(4_000);
            assert!(sandboxed(gui).host_mut().tell(&asleep).unwrap());
        });
        slot.show_editor.store(true, Ordering::Relaxed);
        let mut frame = || {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                let _ = app.draw_effect_windows(&ui.ctx().clone());
            })
        };
        let started = Instant::now();
        frame();
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(1_900) && took < Duration::from_millis(2_900),
            "{took:?}"
        );
        assert!(
            slot.embedded_gui.lock_ignore_poison().is_none(),
            "no window"
        );
        // A child still not responding is asked nothing: each frame comes at once, and the
        // Generic tab lists the plugin's controls.
        *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
        let started = Instant::now();
        frame();
        let window = frame();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(find(&window, "P").is_some(), "the Generic tab's control");
        let notice = format!("{} Fake not responding", crate::ui::icons::WARNING);
        assert!(find(&window, &notice).is_some(), "in the wrapper bar");
    });
}

/// A window hidden for `GUI_DESTROY_AFTER_HIDDEN_SECS` is destroyed in the child by the app's
/// own schedule (`destroy_long_hidden_editors`), and the next open makes a new one.
#[test]
fn the_hidden_window_rule_destroys_the_window_in_the_child() {
    crate::settings::with_temp_config_home(|| {
        let mut app = crate::SlimphonicApp::for_test();
        let slot = fake_slot_on_bus(&mut app);
        slot.with_native_gui_mut(|gui| {
            sandboxed(gui).own_window = false;
            assert!(gui.supported());
            assert!(gui.create(1.0).is_some());
            assert!(gui.embed(7));
            gui.hide();
        });
        *slot.gui_hidden_since.lock_ignore_poison() = Some(100.0);
        let now = 100.0 + crate::app_tracks::GUI_DESTROY_AFTER_HIDDEN_SECS;
        app.destroy_long_hidden_editors(now - 1.0);
        assert_eq!(
            slot.with_native_gui_mut(|gui| gui.gui_created()),
            Some(true)
        );
        app.destroy_long_hidden_editors(now);
        assert_eq!(app.any_gui_destroyed_at, Some(now));
        slot.with_native_gui_mut(|gui| {
            assert!(!gui.gui_created());
            let seen = ask_fake(sandboxed(gui), FakeGuiAct::Nothing);
            assert_eq!(
                seen.calls,
                [
                    "create embedded",
                    "scale",
                    "set_parent",
                    "show",
                    "hide",
                    "destroy"
                ]
            );
            assert!(gui.create(1.0).is_some(), "made anew");
            let seen = ask_fake(sandboxed(gui), FakeGuiAct::Nothing);
            assert_eq!(seen.calls, ["create embedded", "scale"]);
        });
    });
}

/// The app marked saved, so that only what the plugin does moves the unsaved check.
fn saved_app_with_fake() -> (crate::SlimphonicApp, Arc<EffectSlot>) {
    let mut app = crate::SlimphonicApp::for_test();
    let slot = fake_slot_on_bus(&mut app);
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    app.mark_saved();
    assert!(!app.has_unsaved_work());
    (app, slot)
}

/// The app's per-frame `tick` of the slot's plugin.
fn tick_slot(slot: &EffectSlot) {
    slot.with_native_gui_mut(|gui| gui.tick());
}

#[test]
fn a_sandboxed_plugin_marking_its_state_dirty_makes_the_project_unsaved_until_saved() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, slot) = saved_app_with_fake();
        slot.with_native_gui_mut(|gui| ask_fake(sandboxed(gui), FakeGuiAct::MarkDirty));
        let started = Instant::now();
        while !app.has_unsaved_work() {
            tick_slot(&slot);
            assert!(started.elapsed() < Duration::from_secs(5), "nothing came");
            std::thread::sleep(Duration::from_millis(5));
        }
        app.mark_saved();
        // One mark is one push: saving leaves nothing behind that reads as unsaved again.
        std::thread::sleep(Duration::from_millis(200));
        tick_slot(&slot);
        assert!(!app.has_unsaved_work(), "the save saw it");
    });
}

#[test]
fn a_sandboxed_plugin_marking_dirty_during_a_host_state_load_leaves_the_project_saved() {
    crate::settings::with_temp_config_home(|| {
        let (app, slot) = saved_app_with_fake();
        let saved = slot
            .with_native_gui_mut(|gui| {
                ask_fake(sandboxed(gui), FakeGuiAct::MarkDirtyInLoads);
                gui.save_state()
            })
            .flatten()
            .expect("the fake saves");
        // A project open and an undo both load through `load_state`.
        assert_eq!(
            slot.with_native_gui_mut(|gui| gui.load_state(&saved)),
            Some(true)
        );
        std::thread::sleep(Duration::from_millis(200));
        tick_slot(&slot);
        assert!(!app.has_unsaved_work(), "the host's own load");
        // The path itself works: the plugin's own mark after the load is unsaved work.
        slot.with_native_gui_mut(|gui| ask_fake(sandboxed(gui), FakeGuiAct::MarkDirty));
        let started = Instant::now();
        while !app.has_unsaved_work() {
            tick_slot(&slot);
            assert!(started.elapsed() < Duration::from_secs(5), "nothing came");
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

/// Loading a plugin in its child runs no preset-discovery provider; the first file dropped
/// creates one for the declarations and one for the check, the second only the check.
#[test]
fn a_sandboxed_plugin_runs_no_discovery_provider_until_a_file_is_dropped() {
    let dir = TestDir::new("lazy");
    let mut loaded = sandboxed_fake();
    let gui = loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half");
    let creates =
        |gui: &mut dyn NativeGui| ask_fake(sandboxed(gui), FakeGuiAct::Nothing).discovery_creates;
    assert_eq!(creates(gui), 0, "nothing at load");
    gui.load_file(&dir.file("a.fxp", FAKE_PRESET));
    assert_eq!(creates(gui), 2);
    gui.load_file(&dir.file("b.fxp", FAKE_PRESET));
    assert_eq!(creates(gui), 3, "the declarations are read once");
}

/// A file dropped on a sandboxed plugin's window is checked against the plugin's preset
/// discovery in the child and reaches the plugin there (`Request::LoadFile`); the answer comes
/// back, a file that is not its own is not offered, and a load is undone through the state the
/// window kept, as in-process.
#[test]
fn a_file_handed_to_a_sandboxed_plugin_is_gated_and_loaded_in_the_child_and_its_answer_returns() {
    use crate::plugin_gui::FileLoad;
    let dir = TestDir::new("gate");
    let mut loaded = sandboxed_fake();
    assert!(loaded.facts.loads_files);
    let gui = loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half");
    assert!(gui.loads_files());
    let before = gui.save_state().expect("the fake saves");
    assert_eq!(
        gui.load_file(&dir.file("Warm.fxp", FAKE_PRESET)),
        FileLoad::Loaded
    );
    let after = gui.save_state().expect("the fake saves");
    assert_ne!(
        before.encode(),
        after.encode(),
        "the load reached the plugin"
    );
    assert_eq!(
        gui.load_file(&dir.file("Kit.sfz", FAKE_PRESET)),
        FileLoad::NotOffered("it lists only .fxp files".to_string())
    );
    assert_eq!(
        gui.load_file(&dir.file("Theirs.fxp", OTHER_PRESET)),
        FileLoad::NotOffered("it holds no preset for this plugin".to_string())
    );
    assert!(gui.load_state(&before));
    assert_eq!(gui.save_state().map(|s| s.encode()), Some(before.encode()));
}

/// A `.vstpreset` dropped on a sandboxed VST3 plugin is read and checked in the child
/// (`Request::LoadFile`), reaches the plugin there, and the window's undo state, encoded as the
/// project keeps it, puts the earlier state back through `decode_state`.
#[test]
fn a_vstpreset_handed_to_a_sandboxed_vst3_plugin_loads_in_the_child() {
    use crate::plugin_gui::FileLoad;
    use crate::vst3_host::fake_plugin::{COMPONENT_CID, ECHOING_NOTE_EFFECT};
    use crate::vst3_host::preset_file_tests::vstpreset;
    let dir = TestDir::new("vstpreset");
    let source = PluginSource::Vst3 {
        so_path: ECHOING_NOTE_EFFECT.into(),
        class_id: COMPONENT_CID,
    };
    let mut loaded = instantiate_effect(
        &source,
        "Fake",
        48_000,
        None,
        crate::effects::EffectRole::Audio,
        Hosting::Sandboxed,
        Some(256),
    )
    .expect("the fake loads in a host child");
    assert!(loaded.facts.loads_files);
    let gui = loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half");
    assert!(gui.loads_files());
    let class = crate::plugin_key::vst3_class_id_hex(&COMPONENT_CID);
    let first = gui
        .decode_state(vec![2, 0, 0, 0, 5, 6, 0, 0, 0, 0])
        .expect("decodes");
    assert!(gui.load_state(&first));
    let before = gui.save_state().expect("the fake saves").encode();
    assert_eq!(
        gui.load_file(&dir.file(
            "Mine.vstpreset",
            vstpreset(&class, &[(b"Comp", &[51, 204])])
        )),
        FileLoad::Loaded
    );
    let after = gui.save_state().expect("the fake saves").encode();
    assert_ne!(before, after, "the load reached the plugin");
    assert_eq!(
        gui.load_file(&dir.file(
            "Theirs.vstpreset",
            vstpreset(&"AB".repeat(16), &[(b"Comp", &[1])])
        )),
        FileLoad::NotOffered("it is a preset for another plugin".to_string())
    );
    let back = gui.decode_state(before.clone()).expect("decodes");
    assert!(gui.load_state(&back));
    assert_eq!(gui.save_state().map(|s| s.encode()), Some(before));
}
