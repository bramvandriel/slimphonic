//! A native GUI that declines the host's scale (`set_scale` answers false)
//! but can resize is asked for its natural size times the scale; one that
//! can't resize is never sent a size (Odin 2 aborts on it); proven with
//! `fake_plugin`'s embeddable GUI and its logged sizing calls.

use super::fake_plugin::{fake_effect, FakeState};
use super::*;
use crate::plugin_gui::NativeGui;

fn main_half(declines_scale: bool, resizable: bool) -> (Arc<FakeState>, Box<ClapMainThread>) {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.gui");
    state.gui_embeddable.store(true, Ordering::Relaxed);
    state
        .gui_declines_scale
        .store(declines_scale, Ordering::Relaxed);
    state.gui_resizable.store(resizable, Ordering::Relaxed);
    let (mut effect, _) = fake_effect(state.clone(), "Fake");
    let main = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .take_main_thread()
        .expect("the main-thread half");
    (state, main)
}

fn size_calls(state: &FakeState) -> Vec<String> {
    state.gui_size_calls.lock_ignore_poison().clone()
}

/// The order is scale, can_resize, get_size, adjust_size, set_size, get_size,
/// and the size reported is the applied one.
#[test]
fn a_plugin_declining_the_scale_but_resizable_is_sized_by_it() {
    let (state, mut main) = main_half(true, true);
    let gui: &mut dyn NativeGui = &mut *main;
    assert_eq!(gui.create(1.5), Some((600, 450)));
    assert_eq!(
        size_calls(&state),
        [
            "scale",
            "can_resize",
            "get_size",
            "adjust_size 600x450",
            "set_size 600x450",
            "get_size"
        ]
    );
    assert!(gui.scale_fallback_applied());
}

/// A plugin that took the scale is sent no size.
#[test]
fn a_plugin_accepting_the_scale_is_sent_no_size() {
    let (state, mut main) = main_half(false, true);
    let gui: &mut dyn NativeGui = &mut *main;
    assert_eq!(gui.create(1.5), Some((400, 300)));
    assert!(!size_calls(&state).iter().any(|c| c.starts_with("set_size")));
    assert!(!gui.scale_fallback_applied());
}

/// A fixed-size GUI is never sent a size, and stays natural.
#[test]
fn a_fixed_size_plugin_declining_the_scale_stays_natural_and_is_sent_no_size() {
    let (state, mut main) = main_half(true, false);
    let gui: &mut dyn NativeGui = &mut *main;
    assert_eq!(gui.create(1.5), Some((400, 300)));
    let calls = size_calls(&state);
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("set_size") || c.starts_with("adjust_size")),
        "{calls:?}"
    );
    assert!(!gui.scale_fallback_applied());
}

/// At scale 1 there is nothing to ask for.
#[test]
fn a_scale_of_one_sends_no_size() {
    let (state, mut main) = main_half(true, true);
    let gui: &mut dyn NativeGui = &mut *main;
    assert_eq!(gui.create(1.0), Some((400, 300)));
    assert!(!size_calls(&state).iter().any(|c| c.starts_with("set_size")));
    assert!(!gui.scale_fallback_applied());
}
