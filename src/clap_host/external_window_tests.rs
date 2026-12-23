//! A plugin whose `clap.gui` only floats on X11 gets its own window through
//! `NativeGui::{external_window, set_external_window_visible,
//! external_window_visible}`, kept in step with the plugin closing it
//! itself; proven with `fake_plugin`'s floating-only GUI.

use super::fake_plugin::{fake_effect, FakeState};
use super::*;
use crate::plugin_gui::NativeGui;

fn main_half(state: &Arc<FakeState>) -> Box<ClapMainThread> {
    let (mut effect, _) = fake_effect(state.clone(), "Fake");
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .take_main_thread()
        .expect("the main-thread half")
}

fn floating_fake() -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.gui");
    state
}

/// Opened, it is created floating, titled and shown once; a wrapper that
/// closes hides it and keeps it open for the user, so reopening the
/// wrapper shows it again; the button closes it with a hide, never a
/// destroy.
#[test]
fn a_floating_only_gui_opens_as_its_own_window_and_follows_the_wrapper() {
    let state = floating_fake();
    let mut main = main_half(&state);
    let gui: &mut dyn NativeGui = &mut *main;
    assert!(!gui.supported(), "nothing to embed");
    assert!(gui.external_window());
    assert!(!gui.external_window_visible(), "closed until asked");

    assert!(gui.set_external_window_visible(true, "Fake Delay", 1.5));
    assert_eq!(
        state.take_gui_calls(),
        ["create floating", "scale", "title Fake Delay", "show"]
    );
    assert!(gui.external_window_visible());
    assert!(gui.set_external_window_visible(true, "Fake Delay", 1.5));
    assert!(
        state.take_gui_calls().is_empty(),
        "shown once, not per frame"
    );

    gui.hide();
    assert_eq!(state.take_gui_calls(), ["hide"]);
    assert!(gui.external_window_visible(), "still open for the user");
    assert!(gui.set_external_window_visible(true, "Fake Delay", 1.5));
    assert_eq!(state.take_gui_calls(), ["show"], "back with the wrapper");

    assert!(!gui.set_external_window_visible(false, "Fake Delay", 1.5));
    assert_eq!(state.take_gui_calls(), ["hide"]);
    assert!(!gui.external_window_visible());

    drop(main);
    assert_eq!(state.take_gui_calls(), ["destroy"], "freed with the plugin");
}

/// The plugin closing its own window turns it off; one it says it destroyed
/// is destroyed by the host (`gui.h`: the host must call `destroy`) and
/// created afresh on the next open.
#[test]
fn the_plugin_closing_its_window_is_followed() {
    let state = floating_fake();
    let mut main = main_half(&state);
    let gui: &mut dyn NativeGui = &mut *main;
    assert!(gui.set_external_window_visible(true, "Fake", 1.0));
    state.take_gui_calls();

    state.close_gui(false);
    assert!(!gui.external_window_visible());
    assert!(state.take_gui_calls().is_empty(), "closed, not destroyed");
    assert!(gui.set_external_window_visible(true, "Fake", 1.0));
    assert_eq!(state.take_gui_calls(), ["show"], "reopened as it was");

    state.close_gui(true);
    assert!(!gui.external_window_visible());
    assert_eq!(state.take_gui_calls(), ["destroy"]);
    assert!(gui.set_external_window_visible(true, "Fake", 1.0));
    assert_eq!(
        state.take_gui_calls(),
        ["create floating", "scale", "title Fake", "show"]
    );
}

/// Each system has one window API, and a GUI is offered, created and embedded through this
/// system's only: a plugin that speaks another's has no GUI here.
#[test]
fn a_gui_is_negotiated_in_this_systems_window_api() {
    use crate::platform::os::Os;
    for (os, name) in [
        (Os::Linux, c"x11"),
        (Os::Windows, c"win32"),
        (Os::MacOs, c"cocoa"),
    ] {
        assert_eq!(unsafe { CStr::from_ptr(gui::window_api(os)) }, name);
        let state = floating_fake();
        state.gui_embeddable.store(true, Ordering::Relaxed);
        *state.gui_os.lock_ignore_poison() = Some(os);
        let mut main = main_half(&state);
        let gui: &mut dyn NativeGui = &mut *main;
        let here = os == Os::CURRENT;
        assert_eq!(gui.supported(), here, "{os:?}");
        assert_eq!(gui.create(1.0).is_some(), here, "{os:?}");
        assert_eq!(gui.embed(7), here, "{os:?}");
    }
}

/// A plugin with no `clap.gui` has no window to offer, and asking opens
/// nothing.
#[test]
fn a_plugin_without_a_gui_has_no_external_window() {
    let state = Arc::new(FakeState::default());
    let mut main = main_half(&state);
    let gui: &mut dyn NativeGui = &mut *main;
    assert!(!gui.external_window());
    assert!(!gui.set_external_window_visible(true, "Fake", 1.0));
    assert!(!gui.external_window_visible());
    assert!(state.take_gui_calls().is_empty());
}
