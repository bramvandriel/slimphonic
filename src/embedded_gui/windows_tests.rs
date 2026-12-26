//! Which key messages the hook takes from a docked plugin GUI, and which of two windows with one
//! title is docked into, and the pointer in points; no window is opened.

use super::windows::{client_point, newest_window, CompanionKeys};
use super::{GrabbedKey, KeyGrab};
use eframe::egui::{pos2, Key, Modifiers};
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[test]
fn a_reopened_window_is_told_from_the_dying_one_with_its_title() {
    let mut seen = Vec::new();
    // (the windows with the title now, the one to dock into)
    for (found, newest) in [
        (&[7][..], Some(7)),
        (&[9, 7], Some(9)),
        (&[7, 9], Some(9)),
        (&[], None),
    ] {
        assert_eq!(newest_window(&mut seen, found), newest, "{found:?}");
    }
}

#[test]
fn the_pointer_is_in_points_and_none_outside_the_client_area() {
    let mut client = RECT::default();
    (client.right, client.bottom) = (900, 600);
    for (x, y, scale, point) in [
        (300, 150, 1.0, Some(pos2(300.0, 150.0))),
        (300, 150, 1.5, Some(pos2(200.0, 100.0))),
        (900, 150, 1.5, None),
        (300, -1, 1.0, None),
    ] {
        assert_eq!(client_point(&client, POINT { x, y }, scale), point);
    }
}

#[test]
fn the_hook_takes_the_grabbed_keys_of_the_docked_window_and_nothing_else() {
    const NONE: Modifiers = Modifiers::NONE;
    const REPEAT: isize = 1 << 30;
    // From this row on the wrapper's keyboard pill is selected.
    const TYPING: &str = "B up, the pill selected while it was down";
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
        ("its repeat with Shift released", WM_KEYDOWN, 0x41, REPEAT, true, true, NONE, None),
        ("Ctrl+A", WM_KEYDOWN, 0x41, 0, true, true, Modifiers::CTRL, None),
        ("Alt+A", WM_SYSKEYDOWN, 0x41, 0, true, true, Modifiers::ALT, None),
        ("A down", WM_KEYDOWN, 0x41, 0, true, true, NONE, Some((Key::A, true))),
        ("A up under Alt", WM_SYSKEYUP, 0x41, REPEAT, true, true, Modifiers::ALT, Some((Key::A, false))),
        ("F5", WM_KEYDOWN, 0x74, 0, true, true, NONE, None),
        ("a typed character", WM_CHAR, 0x41, 0, true, true, NONE, None),
        ("B down", WM_KEYDOWN, 0x42, 0, true, true, NONE, Some((Key::B, true))),
        (TYPING, WM_KEYUP, 0x42, REPEAT, true, true, NONE, Some((Key::B, false))),
        ("a typed letter", WM_KEYDOWN, 0x42, 0, true, true, NONE, None),
        ("a typed Space", WM_KEYDOWN, 0x20, 0, true, true, NONE, None),
        ("Ctrl+Space while typing", WM_KEYDOWN, 0x20, 0, true, true, Modifiers::CTRL, Some((Key::Space, true))),
    ];
    for (case, message, key, lparam, removed, inside, modifiers, expected) in steps {
        if case == TYPING {
            keys.grab = KeyGrab::for_wrapper(true, true);
        }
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
