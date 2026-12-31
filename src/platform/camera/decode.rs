//! A camera's bytes to RGBA. They are untrusted: sizes are checked against the data, the
//! JPEG decoder is limited and guarded, and anything wrong drops that one picture.

use super::Picture;
use crate::load_safety::load_guarded;
use image::{ImageFormat, ImageReader, Limits};
use std::io::Cursor;

/// Far above what is asked for, far below what could exhaust memory.
const MAX_SIDE: u32 = 4096;

/// A Motion JPEG frame, which may leave out its Huffman tables.
pub(super) fn mjpeg(data: &[u8]) -> Option<Picture> {
    // The decoder fills in the standard tables only for a frame marked `AVI1`, and not
    // every camera marks them: the mark goes in behind the start marker.
    let (start, rest) = data.split_at_checked(2)?;
    let data = [start, b"\xFF\xE0\x00\x07AVI1\x00", rest].concat();
    load_guarded(|| {
        let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg);
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(u64::from(MAX_SIDE * MAX_SIDE) * 4);
        reader.limits(limits);
        let image = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
        Ok(Picture::new(
            image.width(),
            image.height(),
            image.into_raw(),
        ))
    })
    .ok()
}

/// Packed 4:2:2: Y0 U Y1 V for each pair of pixels, rows `stride` bytes apart.
pub(super) fn yuyv(width: u32, height: u32, stride: u32, data: &[u8]) -> Option<Picture> {
    // Absurd sizes first: below them nothing overflows.
    let sides = 1..=MAX_SIDE;
    if !sides.contains(&width) || !sides.contains(&height) || stride > MAX_SIDE * 4 {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let stride = (stride as usize).max(w * 2);
    if w % 2 != 0 || data.len() < stride * (h - 1) + w * 2 {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in data.chunks(stride).take(h) {
        for pair in row[..w * 2].as_chunks::<4>().0 {
            rgba.extend_from_slice(&yuv_to_rgba(pair[0], pair[1], pair[3]));
            rgba.extend_from_slice(&yuv_to_rgba(pair[2], pair[1], pair[3]));
        }
    }
    Some(Picture::new(width, height, rgba))
}

/// BT.601, studio range: what webcams send.
fn yuv_to_rgba(y: u8, u: u8, v: u8) -> [u8; 4] {
    let c = 298 * (i32::from(y) - 16) + 128;
    let (d, e) = (i32::from(u) - 128, i32::from(v) - 128);
    let byte = |x: i32| (x >> 8).clamp(0, 255) as u8;
    [
        byte(c + 409 * e),
        byte(c - 100 * d - 208 * e),
        byte(c + 516 * d),
        255,
    ]
}
