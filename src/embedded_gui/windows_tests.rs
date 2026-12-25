//! Which key messages the hook takes from a docked plugin GUI; no window is opened.

use super::windows::CompanionKeys;
use super::{GrabbedKey, KeyGrab};
use eframe::egui::{Key, Modifiers};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[test]
fn the_hook_takes_the_grabbed_keys_of_the_docked_window_and_nothing_else() {
    const NONE: Modifiers = Modifiers::NONE;
    const REPEAT: isize = 1 << 30;
    let mut keys = CompanionKeys::default();
    keys.grab = KeyGrab::for_wrapper(false, true);
    // In order, on one companion: (case, message, virtual key, lParam, removed, inside,
    // modifiers, the key taken).
    #[rustfmt::skip]
    let steps = [
        ("a peek", WM_KEYDOWN, 0x20, 0, false, true, NONE, None),
        ("Space down", WM_KEYDOWN, 0x20, 0, true, true, NONE, Some((Key::Space, true))),
        ("its repeat", WM_KEYDOWN, 0x20, REPEAT, true, true, NONE, Some((Key::Space, true))),
        ("Space up", WM_KEYUP, 0x20, REPEAT, true, true, NONE, Some((Key::Space, false))),
        ("Ctrl+Space", WM_KEYDOWN, 0x20, 0, true, true, Modifiers::CTRL, Some((Key::Space, true))),
        ("a digit", WM_KEYDOWN, 0x39, 0, true, true, NONE, Some((Key::Num9, true))),
        ("a letter", WM_KEYDOWN, 0x5a, 0, true, true, NONE, Some((Key::Z, true))),
        ("its release elsewhere", WM_KEYUP, 0x5a, REPEAT, true, false, NONE, Some((Key::Z, false))),
        ("another window", WM_KEYDOWN, 0x41, 0, true, false, NONE, None),
        ("a release without its press", WM_KEYUP, 0x41, REPEAT, true, true, NONE, None),
        ("Shift+A", WM_KEYDOWN, 0x41, 0, true, true, Modifiers::SHIFT, None),
        ("Ctrl+A", WM_KEYDOWN, 0x41, 0, true, true, Modifiers::CTRL, None),
        ("Alt+A", WM_SYSKEYDOWN, 0x41, 0, true, true, Modifiers::ALT, None),
        ("A down", WM_KEYDOWN, 0x41, 0, true, true, NONE, Some((Key::A, true))),
        ("A up under Alt", WM_SYSKEYUP, 0x41, REPEAT, true, true, Modifiers::ALT, Some((Key::A, false))),
        ("F5", WM_KEYDOWN, 0x74, 0, true, true, NONE, None),
        ("a typed character", WM_CHAR, 0x41, 0, true, true, NONE, None),
    ];
    for (case, message, key, lparam, removed, inside, modifiers, expected) in steps {
        let msg = MSG {
            message,
            wParam: key,
            lParam: lparam,
            ..Default::default()
        };
        let expected = expected.map(|(key, pressed)| GrabbedKey {
            key,
            pressed,
            modifiers,
        });
        let taken = keys.take(&msg, removed, inside, modifiers);
        assert_eq!(taken, expected, "{case}");
    }
}
