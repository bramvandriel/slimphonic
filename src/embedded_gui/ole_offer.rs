//! Hands a Browser file to a docked plugin GUI on Windows, as an OLE drop that starts and ends
//! under the pointer, or as the older `WM_DROPFILES`: the Browser's own drag is egui's, so the
//! plugin never saw it.

use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows::core::{implement, Result as ComResult, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::{DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    BHID_DataObject, IShellItem, SHCreateItemFromParsingName, DROPFILES,
};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GlobalFree, HWND, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GPTR};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetCursorPos, GetPropW, GetWindowLongPtrW, PostMessageW, WindowFromPoint,
    GA_PARENT, GWL_EXSTYLE, WM_DROPFILES, WS_EX_ACCEPTFILES,
};

/// Drops `path` on the plugin window under the pointer, inside `companion`. Whether the plugin
/// took it, `None` when it cannot say. On the GUI thread only (winit started OLE there); an OLE
/// target handles the drop before this returns.
pub(super) fn offer(companion: HWND, path: &Path) -> Option<bool> {
    let mut mouse = POINT::default();
    let read = unsafe { GetCursorPos(&mut mouse) } != 0;
    let target = drop_target(unsafe { WindowFromPoint(mouse) }, companion).filter(|_| read);
    gui_debug!("offer: the plugin's drop target under the pointer: {target:?}");
    // The shell parses only an absolute path with backslashes.
    let Ok(path) = std::path::absolute(path) else {
        return Some(false);
    };
    match target {
        Some(Target::Ole) => Some(drop_by_ole(&path)),
        // The message has no reply.
        Some(Target::Message(window)) if post_file(window, &path, mouse) => None,
        _ => Some(false),
    }
}

fn drop_by_ole(path: &Path) -> bool {
    let mut effect = DROPEFFECT_NONE;
    let source = IDropSource::from(ReleasedButton);
    // SAFETY: both objects and `effect` outlive the call.
    let ended = file_object(path)
        .map(|file| unsafe { DoDragDrop(&file, &source, DROPEFFECT_COPY, &mut effect) });
    gui_debug!("offer: {ended:?}, effect {}", effect.0);
    ended == Ok(DRAGDROP_S_DROP) && effect != DROPEFFECT_NONE
}

/// How a plugin takes a dropped file.
#[derive(Debug, PartialEq)]
pub(super) enum Target {
    Ole,
    /// This window asked for `WM_DROPFILES` (`DragAcceptFiles`).
    Message(HWND),
}

/// The drop target that `window` or a window between it and `companion` is, OLE before a
/// message; `None` for a `window` outside `companion`. OLE gives a drop to the nearest OLE
/// target upwards, so with one there it never reaches the wrapper, which winit registered and
/// which would take the file as a drop on us.
pub(super) fn drop_target(mut window: HWND, companion: HWND) -> Option<Target> {
    let mut found = None;
    while !window.is_null() && window != companion {
        // Set by `RegisterDragDrop`. Undocumented, and Windows has no call that asks, so it
        // is only tested for being there, never used as the interface it points to.
        if !unsafe { GetPropW(window, w!("OleDropTargetInterface")) }.is_null() {
            found = Some(Target::Ole);
        }
        let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
        let accepts = style & WS_EX_ACCEPTFILES != 0;
        found = found.or(accepts.then_some(Target::Message(window)));
        window = unsafe { GetAncestor(window, GA_PARENT) };
    }
    found.filter(|_| !window.is_null())
}

/// Posts `path` to `window` as a file dropped at the screen point `at`; whether it was posted.
/// `DoDragDrop` simulates this message for a window that is no OLE target, but the wrapper above
/// is one, and which of the two it would pick is unproven; a post reaches the window we chose.
pub(super) fn post_file(window: HWND, path: &Path, mut at: POINT) -> bool {
    // A list of names, each ended by a NUL, ended by one more.
    let names: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let (header, len) = (size_of::<DROPFILES>(), size_of_val(&names[..]));
    // SAFETY: the zeroed block holds the header and the names; once posted, the receiver frees it.
    unsafe {
        ScreenToClient(window, &mut at);
        let files = GlobalAlloc(GPTR, header + len).cast::<DROPFILES>();
        if files.is_null() {
            return false;
        }
        ((*files).pFiles, (*files).fWide) = (header as u32, true.into());
        ((*files).pt.x, (*files).pt.y) = (at.x, at.y);
        files
            .add(1)
            .cast::<u8>()
            .copy_from_nonoverlapping(names.as_ptr().cast(), len);
        let posted = PostMessageW(window, WM_DROPFILES, files as WPARAM, 0) != 0;
        if !posted {
            GlobalFree(files.cast());
        }
        posted
    }
}

/// The shell's own data object for the file `path`, as a drag from Explorer carries it.
fn file_object(path: &Path) -> ComResult<IDataObject> {
    // SAFETY: plain COM calls on interfaces this block owns.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        item.BindToHandler(None, &BHID_DataObject)
    }
}

/// The source of a drag whose button is already up: it drops at the first question.
#[implement(IDropSource)]
struct ReleasedButton;

impl IDropSource_Impl for ReleasedButton_Impl {
    fn QueryContinueDrag(&self, _escape: BOOL, _keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        DRAGDROP_S_DROP
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
