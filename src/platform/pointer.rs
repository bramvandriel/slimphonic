//! Where the pointer is in the main window while a file manager drags files over it: winit
//! delivers no pointer moves during an XDND drag, so egui's own position is stale. The query
//! runs only on the frames the caller asks (hover and release), never per idle frame.

use eframe::egui;

/// Window pixels to egui points.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // only the X11 arm converts
fn points_from_pixels(x: i16, y: i16, pixels_per_point: f32) -> egui::Pos2 {
    egui::pos2(
        f32::from(x) / pixels_per_point,
        f32::from(y) / pixels_per_point,
    )
}

/// The pointer in the main window's egui points, or `None` where the system gives no answer
/// (the caller then behaves as without a position).
#[cfg(target_os = "linux")]
pub(crate) fn main_window_pointer(pixels_per_point: f32) -> Option<egui::Pos2> {
    use std::sync::{Mutex, OnceLock};
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    // One connection, opened on first use and kept.
    static CONN: OnceLock<Option<Mutex<RustConnection>>> = OnceLock::new();
    let window = crate::embedded_gui::main_window_id()?;
    let conn = CONN
        .get_or_init(|| x11rb::connect(None).ok().map(|(c, _)| Mutex::new(c)))
        .as_ref()?;
    let conn = crate::lock::LockIgnorePoison::lock_ignore_poison(conn);
    let reply = conn.query_pointer(window).ok()?.reply().ok()?;
    reply
        .same_screen
        .then(|| points_from_pixels(reply.win_x, reply.win_y, pixels_per_point))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn main_window_pointer(_pixels_per_point: f32) -> Option<egui::Pos2> {
    // WINDOWS: GetCursorPos + ScreenToClient on the main window, then `points_from_pixels`.
    // macOS: NSWindow mouseLocationOutsideOfEventStream, flipped to the top-left origin.
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_pixels_become_points_by_the_scale() {
        assert_eq!(points_from_pixels(300, 150, 1.0), egui::pos2(300.0, 150.0));
        assert_eq!(points_from_pixels(300, 150, 1.5), egui::pos2(200.0, 100.0));
    }
}
