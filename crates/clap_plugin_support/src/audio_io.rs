//! Reading one audio port of a block: [`port_channels`], and its two pointers as slices.

use clap_abi::ClapAudioBuffer;

/// The first two channel pointers of port `index` of `count` ports (the first one twice for a
/// one-channel port), or `None` when there is no such port, it has fewer than `min_channels`
/// channels, or its `data32` or a channel pointer is null: a block that fails the check is
/// never read.
///
/// # Safety
/// `ports` is null or points to `count` buffers whose `data32` holds `channel_count` pointers.
#[inline]
pub unsafe fn port_channels(
    ports: *const ClapAudioBuffer,
    count: u32,
    index: u32,
    min_channels: u32,
) -> Option<(*mut f32, *mut f32)> {
    if index >= count || ports.is_null() {
        return None;
    }
    let port = &*ports.add(index as usize);
    if port.channel_count < min_channels || port.data32.is_null() {
        return None;
    }
    let left = *port.data32;
    let right = if port.channel_count >= 2 {
        *port.data32.add(1)
    } else {
        left
    };
    (!left.is_null() && !right.is_null()).then_some((left, right))
}

/// The two pointers of a [`port_channels`] answer as `frames` samples each.
///
/// # Safety
/// Each pointer is valid for `frames` reads for as long as the slices live.
#[inline]
pub unsafe fn stereo_slices<'a>(
    (left, right): (*mut f32, *mut f32),
    frames: usize,
) -> (&'a [f32], &'a [f32]) {
    (
        std::slice::from_raw_parts(left, frames),
        std::slice::from_raw_parts(right, frames),
    )
}

/// [`stereo_slices`], writable.
///
/// # Safety
/// As [`stereo_slices`], and the two pointers do not overlap each other or any other live slice.
#[inline]
pub unsafe fn stereo_slices_mut<'a>(
    (left, right): (*mut f32, *mut f32),
    frames: usize,
) -> (&'a mut [f32], &'a mut [f32]) {
    (
        std::slice::from_raw_parts_mut(left, frames),
        std::slice::from_raw_parts_mut(right, frames),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn buffer(data32: *mut *mut f32, channel_count: u32) -> ClapAudioBuffer {
        ClapAudioBuffer {
            data32,
            data64: null_mut(),
            channel_count,
            latency: 0,
            constant_mask: 0,
        }
    }

    #[test]
    fn port_channels_answers_every_shape_of_port() {
        let (mut a, mut b, mut c, mut d) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (pa, pb, pc, pd) = (
            &mut a as *mut f32,
            &mut b as *mut f32,
            &mut c as *mut f32,
            &mut d as *mut f32,
        );
        let mut stereo = [pa, pb];
        let mut mono = [pc];
        let mut second = [pd, pd];
        let mut null_channel = [pa, null_mut()];
        let ports = [
            buffer(stereo.as_mut_ptr(), 2),
            buffer(null_mut(), 2),
            buffer(null_channel.as_mut_ptr(), 2),
            buffer(mono.as_mut_ptr(), 1),
            buffer(second.as_mut_ptr(), 2),
            buffer(stereo.as_mut_ptr(), 0),
        ];
        // SAFETY: every buffer above holds as many pointers as its channel count.
        let at = |first: usize, count, index, min| unsafe {
            port_channels(ports[first..].as_ptr(), count, index, min)
        };
        assert_eq!(at(0, 0, 0, 1), None, "count 0");
        assert_eq!(
            unsafe { port_channels(null(), 1, 0, 1) },
            None,
            "null ports"
        );
        assert_eq!(at(0, 1, 1, 1), None, "index past count");
        assert_eq!(at(0, 1, 0, 2), Some((pa, pb)), "stereo");
        assert_eq!(at(1, 1, 0, 1), None, "null data32");
        assert_eq!(at(2, 1, 0, 1), None, "null channel pointer");
        assert_eq!(at(3, 1, 0, 1), Some((pc, pc)), "mono is L = R");
        assert_eq!(at(3, 1, 0, 2), None, "mono where two are needed");
        assert_eq!(at(5, 1, 0, 1), None, "no channels");
        assert_eq!(at(0, 5, 4, 2), Some((pd, pd)), "a later port present");
        assert_eq!(at(0, 4, 4, 2), None, "a later port absent");
    }
}
