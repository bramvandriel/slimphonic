//! Which key messages the hook takes from a docked plugin GUI, where the keyboard focus goes, which
//! of two windows with one title is docked into, the pointer in points, and where a Browser file
//! may be offered to a plugin GUI. No window is shown.

use super::ole_offer::{drop_target, post_file, Target};
use super::windows::{client_point, newest_window, CompanionKeys, EditorWindow, EmbeddedPluginGui};
use super::{GrabbedKey, KeyGrab};
use eframe::egui::{pos2, Key, Modifiers};
use windows::Win32::System::Ole::{IDropTarget, OleInitialize, RegisterDragDrop};
use windows::Win32::UI::Shell::*;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetActiveWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// A window nobody sees, at (40, 30) of its parent or of the screen.
#[rustfmt::skip] // One argument per line otherwise.
pub(crate) fn hidden(parent: HWND, ex_style: u32) -> HWND {
    let (class, none) = (windows_sys::core::w!("STATIC"), std::ptr::null_mut());
    let style = if parent.is_null() { WS_POPUP } else { WS_CHILD };
    unsafe { CreateWindowExW(ex_style, class, class, style, 40, 30, 9, 9, parent, none, none, none) }
}

#[test]
fn a_posted_file_arrives_with_its_path_and_the_point_in_the_window() {
    let window = hidden(std::ptr::null_mut(), WS_EX_ACCEPTFILES);
    let path = r"C:\kits\kick é.wav";
    assert!(post_file(window, path.as_ref(), POINT { x: 45, y: 37 }));
    let (mut msg, mut name) = (MSG::default(), [0; 64]);
    let mut at = windows::Win32::Foundation::POINT::default();
    unsafe {
        assert!(PeekMessageW(&mut msg, window, WM_DROPFILES, WM_DROPFILES, PM_REMOVE) != 0);
        let files = HDROP(msg.wParam as _);
        assert_eq!(DragQueryFileW(files, u32::MAX, None), 1);
        let len = DragQueryFileW(files, 0, Some(&mut name)) as usize;
        assert_eq!(String::from_utf16_lossy(&name[..len]), path);
        assert!(DragQueryPoint(files, &mut at).as_bool());
        DragFinish(files);
        DestroyWindow(window);
    }
    assert_eq!((at.x, at.y), (5, 7));
}

#[test]
fn a_file_is_offered_only_where_the_plugin_has_a_drop_target() {
    let wrapper = hidden(std::ptr::null_mut(), WS_EX_ACCEPTFILES);
    let companion = hidden(wrapper, 0);
    let (deaf, plugin) = (hidden(companion, 0), hidden(companion, 0));
    let knob = hidden(plugin, WS_EX_ACCEPTFILES);
    let older = hidden(companion, WS_EX_ACCEPTFILES);
    let older_knob = hidden(older, 0);
    let dir = test_tmp::TestDir::new("offer_target");
    unsafe {
        OleInitialize(None).unwrap();
        // Any drop target will do: a folder's own.
        let folder = &windows::core::HSTRING::from(dir.path());
        let folder: IShellItem = SHCreateItemFromParsingName(folder, None).unwrap();
        let target: IDropTarget = folder.BindToHandler(None, &BHID_SFUIObject).unwrap();
        // The wrapper has one too: winit's.
        for window in [wrapper, plugin] {
            RegisterDragDrop(windows::Win32::Foundation::HWND(window), &target).unwrap();
        }
    }
    for (place, window, offered) in [
        ("the plugin", plugin, Some(Target::Ole)),
        ("a window in the plugin", knob, Some(Target::Ole)),
        ("an older plugin", older, Some(Target::Message(older))),
        (
            "in an older plugin",
            older_knob,
            Some(Target::Message(older)),
        ),
        ("a plugin window without a target", deaf, None),
        ("the companion", companion, None),
        ("the wrapper's bar", wrapper, None),
        ("no window", std::ptr::null_mut(), None),
    ] {
        assert_eq!(drop_target(window, companion), offered, "{place}");
    }
    unsafe { DestroyWindow(wrapper) };
}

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

/// A companion docked in a wrapper: (the wrapper, the companion, the plugin's window in it, a
/// text field in that).
fn docked() -> (HWND, EmbeddedPluginGui, HWND, HWND) {
    let wrapper = hidden(std::ptr::null_mut(), 0);
    let companion = EmbeddedPluginGui::create("", WS_EX_TOOLWINDOW, WS_POPUP, 0).unwrap();
    assert!(companion.set_parent(wrapper as isize));
    let plugin = hidden(companion.window_id() as HWND, 0);
    // Not judged: with no window in the foreground (an unattended, locked machine), Windows was
    // measured to refuse the first activation call a process makes and to grant the later ones.
    unsafe { SetFocus(wrapper) };
    (wrapper, companion, plugin, hidden(plugin, 0))
}

#[test]
fn the_keyboard_follows_a_mouse_press_into_the_plugin_and_back() {
    const PILL: &str = "the keyboard pill, now lit";
    let (wrapper, mut gui, plugin, field) = docked();
    let (companion, popup) = (gui.window_id() as HWND, hidden(std::ptr::null_mut(), 0));
    for (case, focus, message, pressed, expected) in [
        ("the plugin", wrapper, WM_LBUTTONDOWN, plugin, plugin),
        ("deeper in it", wrapper, WM_RBUTTONDOWN, field, field),
        ("inside already", field, WM_LBUTTONDOWN, plugin, field),
        ("beside it", wrapper, WM_LBUTTONDOWN, companion, wrapper),
        ("the bar", field, WM_LBUTTONDOWN, wrapper, wrapper),
        ("the title", field, WM_NCLBUTTONDOWN, wrapper, field),
        ("another window", field, WM_LBUTTONDOWN, popup, field),
        (PILL, field, WM_LBUTTONDOWN, wrapper, field),
    ] {
        let mut msg = MSG::default();
        let now = unsafe {
            SetFocus(focus);
            assert_eq!(GetFocus(), focus, "{case}");
            PostMessageW(pressed, message, 0, 0);
            assert!(PeekMessageW(&mut msg, pressed, message, message, PM_REMOVE) != 0);
            gui.set_key_grab(KeyGrab::for_wrapper(case == PILL, true));
            GetFocus()
        };
        assert_eq!(now, expected, "{case}");
    }
    drop(gui);
    unsafe { (DestroyWindow(wrapper), DestroyWindow(popup)) };
}

#[test]
fn a_window_that_is_active_again_gives_the_plugin_its_focus_back() {
    let (wrapper, gui, _, field) = docked();
    // A sandbox child's, which has no wrapper.
    let editor = EditorWindow::new("", (9, 9), false).unwrap();
    let own = editor.window_id() as HWND;
    let child = hidden(own, 0);
    let other = hidden(std::ptr::null_mut(), 0);
    for (case, root, focus) in [
        ("the bar", wrapper, wrapper),
        ("a text field", wrapper, field),
        ("a sandboxed plugin", own, child),
    ] {
        let now = unsafe {
            SetFocus(focus);
            SetActiveWindow(other);
            assert_eq!(GetFocus(), other, "{case}");
            SetActiveWindow(root);
            GetFocus()
        };
        assert_eq!(now, focus, "{case}");
    }
    drop((gui, editor));
    unsafe { (DestroyWindow(wrapper), DestroyWindow(other)) };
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
        ("a digit is left to the plugin", WM_KEYDOWN, 0x39, 0, true, true, NONE, None),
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
