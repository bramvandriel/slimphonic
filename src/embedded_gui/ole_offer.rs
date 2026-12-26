//! Hands a Browser file to a docked plugin GUI on Windows, as an OLE drop that starts and ends
//! under the pointer: the Browser's own drag is egui's, so the plugin never saw it.

use std::path::Path;

use windows::core::{implement, Result as ComResult, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::{DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetCursorPos, GetPropW, WindowFromPoint, GA_PARENT,
};

/// Drops `path` on the plugin window under the pointer, inside `companion`; whether the plugin
/// took it. On the GUI thread only (winit started OLE there); the plugin handles the drop
/// before this returns.
pub(super) fn offer(companion: HWND, path: &Path) -> bool {
    let mut mouse = POINT::default();
    let read = unsafe { GetCursorPos(&mut mouse) } != 0;
    if !read || !takes_drops(unsafe { WindowFromPoint(mouse) }, companion) {
        gui_debug!("offer: no drop target of the plugin under the pointer");
        return false;
    }
    let mut effect = DROPEFFECT_NONE;
    let source = IDropSource::from(ReleasedButton);
    // SAFETY: both objects and `effect` outlive the call.
    let ended = file_object(path)
        .map(|file| unsafe { DoDragDrop(&file, &source, DROPEFFECT_COPY, &mut effect) });
    gui_debug!("offer: {ended:?}, effect {}", effect.0);
    ended == Ok(DRAGDROP_S_DROP) && effect != DROPEFFECT_NONE
}

/// Whether `window` is inside `companion` and it or a window between the two is a drop target.
/// OLE gives a drop to the nearest target upwards, so with one there it never reaches the
/// wrapper, which winit registered and which would take the file as a drop on us.
pub(super) fn takes_drops(mut window: HWND, companion: HWND) -> bool {
    let mut found = false;
    while !window.is_null() && window != companion {
        // Set by `RegisterDragDrop`. Undocumented, and Windows has no call that asks, so it
        // is only tested for being there, never used as the interface it points to.
        found |= !unsafe { GetPropW(window, w!("OleDropTargetInterface")) }.is_null();
        window = unsafe { GetAncestor(window, GA_PARENT) };
    }
    found && !window.is_null()
}

/// The shell's own data object for the file `path`, as a drag from Explorer carries it.
pub(super) fn file_object(path: &Path) -> ComResult<IDataObject> {
    // The shell parses only an absolute path with backslashes.
    let path = std::path::absolute(path)?;
    // SAFETY: plain COM calls on interfaces this block owns.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None)?;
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
