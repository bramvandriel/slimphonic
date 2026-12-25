//! V9: the editor view's size, display scale and focus, against the fake
//! VST3 plugin's view (`FakeViewConfig`), whose every call lands in the
//! call log: nothing reaches it before `attached` but what creating it
//! needs, `onSize` only for a size that changed, a `resizeView` granted
//! with one `onSize` and never recursing, the content scale before the
//! size is read, `onFocus` on a change only, and grabbed keys offered
//! to `onKeyDown` first.

use super::fake_plugin::{load, FakeConfig, FakeState, FakeViewConfig};
use super::*;
use crate::plugin_gui::NativeGui;

/// A fake effect with `view` as its editor, brought up; the GUI half.
fn with_view(view: FakeViewConfig) -> (Arc<FakeState>, Arc<Vst3Core>, Box<Vst3Gui>) {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    *state.view.lock().unwrap() = Some(view);
    let loaded = load(&state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    (state, parts.core, parts.gui)
}

/// The view's calls, in order.
fn view_calls(state: &FakeState) -> Vec<String> {
    state
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("view.") || c == "controller.createView")
        .collect()
}

fn on_sizes(state: &FakeState) -> Vec<String> {
    view_calls(state)
        .into_iter()
        .filter(|c| c.starts_with("view.onSize"))
        .collect()
}

/// Torn down the way a track does it, then every reference given back.
fn drop_all(state: &FakeState, core: Arc<Vst3Core>, gui: Box<Vst3Gui>) {
    drop(core);
    drop(gui);
    assert!(state.all_released(), "{:?}", state.calls());
}

/// Each system has one platform type, NUL included. The fake view refuses any but this
/// system's, so every test here that attaches it proves the two calls send it.
#[test]
fn a_view_is_asked_for_this_systems_platform_type() {
    use crate::platform::os::Os;
    for (os, name) in [
        (Os::Linux, c"X11EmbedWindowID"),
        (Os::Windows, c"HWND"),
        (Os::MacOs, c"NSView"),
    ] {
        assert_eq!(gui::platform_type(os), name.to_bytes_with_nul(), "{os:?}");
    }
}

/// Creating and fitting the view before `attached` sends it no `onSize`;
/// the size the host chose goes out once, right after `attached`.
#[test]
fn nothing_but_creation_reaches_the_view_before_it_is_attached() {
    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    assert!(gui.supported());
    assert_eq!(gui.create(1.0), Some((400, 300)));
    assert!(gui.can_resize());
    // The first open, fitted into a 200x200 screen.
    assert_eq!(gui.create_fitted(1.0, Some((200, 200))), Some((200, 150)));
    gui.set_focus(true);
    assert!(on_sizes(&state).is_empty(), "{:?}", view_calls(&state));
    assert!(gui.embed(0));
    assert_eq!(on_sizes(&state), ["view.onSize(200x150)"]);
    let calls = view_calls(&state);
    let attached = calls.iter().position(|c| c == "view.attached").unwrap();
    assert!(
        calls[..attached]
            .iter()
            .all(|c| !c.starts_with("view.onSize") && !c.starts_with("view.onFocus")),
        "{calls:?}"
    );
    drop_all(&state, core, gui);
}

/// `set_size` asks `checkSizeConstraint` and sends its answer, and sends
/// nothing for the size the view already has, however it got it; the one
/// `onSize` after `attached` tells it the size it reported.
#[test]
fn an_unchanged_size_sends_no_on_size() {
    let mut view = FakeViewConfig::resizable((400, 300));
    view.step = 7;
    let (state, core, mut gui) = with_view(view);
    gui.create(1.0);
    assert!(gui.embed(0));
    assert_eq!(on_sizes(&state), ["view.onSize(400x300)"], "once attached");
    assert_eq!(gui.set_size(400, 300), Some((400, 300)));
    assert_eq!(on_sizes(&state).len(), 1, "the size it reported");
    assert_eq!(gui.set_size(305, 205), Some((301, 203)), "constrained");
    assert_eq!(gui.set_size(305, 205), Some((301, 203)));
    assert_eq!(
        gui.set_size(302, 204),
        Some((301, 203)),
        "constrains to the same"
    );
    assert_eq!(
        on_sizes(&state),
        ["view.onSize(400x300)", "view.onSize(301x203)"]
    );
    drop_all(&state, core, gui);
}

/// A `resizeView` is granted and recorded for the wrapper, with one
/// `onSize`; the plugin answering that `onSize` with another `resizeView`
/// is refused rather than recursing, and the same size again sends
/// nothing. Before `attached` it only records the size, sent once attached.
#[test]
fn resize_view_is_granted_once_and_never_recurses() {
    let mut view = FakeViewConfig::resizable((400, 300));
    view.resize_from_on_size = true;
    let (state, core, mut gui) = with_view(view);
    gui.create(1.0);
    assert_eq!(state.view_requests_resize((420, 310)), K_RESULT_TRUE);
    assert!(on_sizes(&state).is_empty(), "not attached yet");
    assert_eq!(gui.create(1.0), Some((420, 310)), "the size it asked for");
    assert_eq!(gui.take_pending_resize(), Some((420, 310)));
    assert!(gui.embed(0));
    assert_eq!(on_sizes(&state), ["view.onSize(420x310)"]);

    assert_eq!(state.view_requests_resize((500, 400)), K_RESULT_TRUE);
    assert_eq!(
        on_sizes(&state),
        ["view.onSize(420x310)", "view.onSize(500x400)"]
    );
    assert!(
        view_calls(&state).contains(&format!("view.resizeView from onSize = {K_RESULT_FALSE}")),
        "{:?}",
        view_calls(&state)
    );
    assert_eq!(gui.take_pending_resize(), Some((500, 400)));
    assert_eq!(gui.take_pending_resize(), None, "taken once");
    assert_eq!(state.view_requests_resize((500, 400)), K_RESULT_TRUE);
    assert_eq!(gui.set_size(500, 400), Some((500, 400)));
    assert_eq!(on_sizes(&state).len(), 2, "{:?}", view_calls(&state));
    drop_all(&state, core, gui);
}

/// A view the host may not resize gets no `onSize` from the wrapper, but
/// one for a size it asks for itself, which the wrapper then follows.
#[test]
fn a_fixed_size_view_is_only_resized_by_itself() {
    let mut view = FakeViewConfig::resizable((400, 300));
    view.resizable = false;
    let (state, core, mut gui) = with_view(view);
    gui.create(1.0);
    assert!(!gui.can_resize());
    assert!(gui.embed(0));
    assert_eq!(gui.set_size(300, 200), None);
    assert_eq!(state.view_requests_resize((450, 320)), K_RESULT_TRUE);
    assert_eq!(on_sizes(&state), ["view.onSize(450x320)"]);
    assert_eq!(
        gui.create(1.0),
        Some((450, 320)),
        "what the wrapper sizes to"
    );
    drop_all(&state, core, gui);
}

/// A fixed-size JUCE editor (RipplerX) grows by the content scale and asks
/// `resizeView` for it before and from inside `attached`, both granted
/// while unattached; its content follows only `onSize`, so it hears the
/// scaled size once right after `attached`, matching the wrapper's size.
#[test]
fn a_fixed_size_juce_view_scaled_before_attached_hears_its_size_once_attached() {
    let (state, core, mut gui) = with_view(FakeViewConfig::juce_fixed((650, 485)));
    assert_eq!(gui.create(1.5), Some((975, 728)));
    assert!(!gui.can_resize());
    assert!(on_sizes(&state).is_empty(), "{:?}", view_calls(&state));
    assert!(gui.embed(0));
    let calls = view_calls(&state);
    assert!(
        calls.contains(&format!("view.resizeView from attached = {K_RESULT_TRUE}")),
        "{calls:?}"
    );
    assert_eq!(on_sizes(&state), ["view.onSize(975x728)"], "{calls:?}");
    let attached = calls.iter().position(|c| c == "view.attached").unwrap();
    let on_size = calls
        .iter()
        .position(|c| c == "view.onSize(975x728)")
        .unwrap();
    assert!(attached < on_size, "{calls:?}");
    assert_eq!(*state.drawn_size.lock().unwrap(), (975, 728));
    assert_eq!(
        gui.create(1.5),
        Some((975, 728)),
        "what the wrapper sizes to"
    );
    assert_eq!(gui.take_pending_resize(), Some((975, 728)));
    // Paid once: the host still never resizes it.
    assert_eq!(gui.set_size(600, 400), None);
    assert_eq!(on_sizes(&state).len(), 1, "{:?}", view_calls(&state));
    drop_all(&state, core, gui);
}

/// The wrapper's scale pill throws the view away and creates it again at
/// the new scale: the new view hears that scale before its size is read and
/// reports the size it has at it, which the wrapper then sizes to.
#[test]
fn a_view_created_again_at_a_new_scale_hears_it_and_reports_its_new_size() {
    let (state, core, mut gui) = with_view(FakeViewConfig::juce_fixed((400, 300)));
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert!(gui.embed(0));
    gui.destroy();
    assert_eq!(gui.create(1.25), Some((500, 375)));
    let calls = view_calls(&state);
    let scales: Vec<_> = calls
        .iter()
        .filter(|c| c.starts_with("view.setContentScaleFactor"))
        .collect();
    assert_eq!(
        scales,
        [
            "view.setContentScaleFactor(1.5)",
            "view.setContentScaleFactor(1.25)"
        ]
    );
    drop_all(&state, core, gui);
}

/// A resizable JUCE editor asking `resizeView` before and during
/// `attached` still hears exactly one `onSize` after it, not one per ask.
#[test]
fn a_resizable_juce_view_hears_one_on_size_after_attached() {
    let mut view = FakeViewConfig::juce_fixed((400, 300));
    view.resizable = true;
    let (state, core, mut gui) = with_view(view);
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert!(gui.embed(0));
    assert_eq!(on_sizes(&state), ["view.onSize(600x450)"]);
    assert_eq!(*state.drawn_size.lock().unwrap(), (600, 450));
    drop_all(&state, core, gui);
}

/// The display scale goes out once, before the size is read and before
/// `attached`, and the size read is the scaled one, not scaled again. A
/// view without the interface is never asked.
#[test]
fn the_content_scale_goes_out_before_the_size_is_read() {
    let mut view = FakeViewConfig::resizable((400, 300));
    view.content_scale = true;
    let (state, core, mut gui) = with_view(view);
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert!(gui.embed(0));
    let calls = view_calls(&state);
    let scale = calls
        .iter()
        .position(|c| c == "view.setContentScaleFactor(1.5)")
        .expect("scaled");
    let size = calls.iter().position(|c| c == "view.getSize").unwrap();
    let attached = calls.iter().position(|c| c == "view.attached").unwrap();
    assert!(scale < size && size < attached, "{calls:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("view.setContentScaleFactor"))
            .count(),
        1
    );
    drop_all(&state, core, gui);

    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    gui.create(1.5);
    assert!(!view_calls(&state)
        .iter()
        .any(|c| c.starts_with("view.setContentScaleFactor")));
    drop_all(&state, core, gui);
}

/// A resizable view that declines the content scale is asked for its
/// natural size times the scale before `attached`, which then sends the
/// one `onSize`; a fixed-size one, or scale 1, is left alone.
#[test]
fn a_resizable_view_without_content_scale_support_is_sized_by_the_scale() {
    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert!(gui.scale_fallback_applied());
    assert!(on_sizes(&state).is_empty(), "{:?}", view_calls(&state));
    assert!(gui.embed(0));
    let calls = view_calls(&state);
    let check = calls
        .iter()
        .position(|c| c.starts_with("view.checkSizeConstraint"))
        .expect("asked");
    let attached = calls.iter().position(|c| c == "view.attached").unwrap();
    assert!(check < attached, "{calls:?}");
    assert_eq!(on_sizes(&state), ["view.onSize(600x450)"]);
    drop_all(&state, core, gui);

    let mut fixed = FakeViewConfig::resizable((400, 300));
    fixed.resizable = false;
    let (state, core, mut gui) = with_view(fixed);
    assert_eq!(gui.create(1.5), Some((400, 300)));
    assert!(!gui.scale_fallback_applied());
    drop_all(&state, core, gui);

    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    assert_eq!(gui.create(1.0), Some((400, 300)));
    assert!(!gui.scale_fallback_applied());
    drop_all(&state, core, gui);
}

/// `onFocus` follows the wrapper's focus on a change only, a hidden view
/// loses it, and the teardown is `onFocus(0)`, `removed`, `setFrame(null)`.
#[test]
fn focus_changes_reach_an_attached_view_once_each() {
    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    gui.create(1.0);
    assert!(gui.embed(0));
    gui.set_focus(true);
    gui.set_focus(true);
    gui.hide();
    gui.hide();
    gui.set_focus(true);
    gui.destroy();
    let calls: Vec<_> = view_calls(&state)
        .into_iter()
        .filter(|c| !c.starts_with("view.getSize") && c != "controller.createView")
        .collect();
    assert_eq!(
        calls,
        [
            "view.setFrame",
            "view.attached",
            "view.onSize(400x300)",
            "view.onFocus(1)",
            "view.onFocus(0)",
            "view.onFocus(1)",
            "view.onFocus(0)",
            "view.removed",
            "view.setFrame(null)",
            "view.destroyed",
        ]
    );
    drop_all(&state, core, gui);
}

/// The wrapper's grabbed keys, offered to the view as the wrapper offers them.
fn route_through_view(
    gui: &mut Vst3Gui,
    events: &[(eframe::egui::Key, bool)],
) -> crate::embedded_gui::RoutedKeys {
    let events = events
        .iter()
        .map(|&(key, pressed)| crate::embedded_gui::GrabbedKey {
            key,
            pressed,
            modifiers: eframe::egui::Modifiers::NONE,
        });
    crate::embedded_gui::KeyRouter::default().route(events, |key| gui.key_event(key))
}

/// A grabbed key goes to `onKeyDown` (its release to `onKeyUp`) first; a
/// view that consumes it keeps it from the DAW: Space toggles no playback
/// and a letter plays no note.
#[test]
fn a_key_the_view_consumes_never_reaches_the_daw() {
    use eframe::egui::Key;
    let (state, core, mut gui) = with_view(FakeViewConfig {
        consumes_keys: true,
        ..FakeViewConfig::resizable((400, 300))
    });
    gui.create(1.0);
    assert!(gui.embed(0));
    let routed = route_through_view(
        &mut gui,
        &[
            (Key::Space, true),
            (Key::Space, false),
            (Key::A, true),
            (Key::A, false),
        ],
    );
    assert_eq!(routed, crate::embedded_gui::RoutedKeys::default());
    let keys: Vec<_> = view_calls(&state)
        .into_iter()
        .filter(|c| c.contains("onKey"))
        .collect();
    assert_eq!(
        keys,
        [
            "view.onKeyDown(32,7,0)",
            "view.onKeyUp(32,7,0)",
            "view.onKeyDown(97,0,0)",
            "view.onKeyUp(97,0,0)",
        ]
    );
    gui.destroy();
    drop_all(&state, core, gui);
}

/// A view that does not consume a key (a JUCE view never does) leaves it to
/// the DAW: Space is the transport, a letter a note on and off.
#[test]
fn a_key_the_view_passes_on_reaches_the_daw() {
    use eframe::egui::Key;
    let (state, core, mut gui) = with_view(FakeViewConfig::resizable((400, 300)));
    let before_attached = route_through_view(&mut gui, &[(Key::A, true)]);
    assert_eq!(before_attached.notes, [(Key::A, true)], "no view yet");
    gui.create(1.0);
    assert!(gui.embed(0));
    let routed = route_through_view(
        &mut gui,
        &[
            (Key::Space, true),
            (Key::Space, false),
            (Key::A, true),
            (Key::A, false),
        ],
    );
    assert!(routed.transport);
    assert_eq!(routed.notes, [(Key::A, true), (Key::A, false)]);
    assert_eq!(
        view_calls(&state)
            .iter()
            .filter(|c| c.contains("onKey"))
            .count(),
        4,
        "every key offered first"
    );
    gui.destroy();
    drop_all(&state, core, gui);
}

/// The frame and the host application report an interface a plugin asks
/// for and does not get, once per interface, at debug level.
#[test]
fn the_frame_and_host_application_log_unoffered_interfaces_once() {
    let queue: &'static crate::plugin_log::LogQueue =
        Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
    let frame = new_host_frame_raw(Arc::default(), "Test VST3");
    let app = new_host_application_raw("Test VST3");
    unsafe {
        (*(frame as *mut HostFrameObj)).guard.log = queue;
        (*(app as *mut HostApplicationObj)).guard.log = queue;
        for object in [frame, app] {
            for _ in 0..2 {
                assert!(qi(object, &IID_IEDIT_CONTROLLER).is_none());
            }
        }
        release(frame);
        release(app);
    }
    let lines: Vec<_> = std::iter::from_fn(|| queue.pop()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in &lines {
        assert_eq!(line.severity, clap_abi::CLAP_LOG_DEBUG);
        assert!(line.text.contains("does not offer"));
    }
}
