//! Windows (Media Foundation) and Mac (AVFoundation), both through the `cameras` crate.
//! Listing does not probe the formats, which would open each camera.
//!
//! MAC-CHECK: never run on a Mac; the app bundle needs a camera usage text there.

use super::{decode, CameraInfo, Failure, Picture, Source, HEIGHT, RATE, READ_WAIT, WIDTH};
use cameras::{Error, Frame, PixelFormat, Resolution, StreamConfig};

pub(super) fn list() -> Vec<CameraInfo> {
    let devices = cameras::devices().unwrap_or_else(|e| {
        eprintln!("Camera: couldn't list cameras ({e})");
        Vec::new()
    });
    devices
        .into_iter()
        .map(|d| CameraInfo {
            id: d.id.0,
            name: d.name,
        })
        .collect()
}

fn failure(e: Error) -> Failure {
    match e {
        Error::DeviceInUse => Failure::Busy,
        Error::PermissionDenied => Failure::Refused,
        Error::DeviceNotFound(_) => Failure::NoSuchCamera,
        Error::StreamEnded => Failure::Unplugged,
        e => Failure::Broken(e.to_string()),
    }
}

pub(super) fn open(id: &str) -> Result<cameras::Camera, Failure> {
    let device = cameras::devices()
        .map_err(failure)?
        .into_iter()
        .find(|d| d.id.0 == id)
        .ok_or(Failure::NoSuchCamera)?;
    // The size nearest the one asked for, MJPEG first among equals.
    let format = cameras::probe(&device)
        .map_err(failure)?
        .formats
        .into_iter()
        .min_by_key(|f| {
            let Resolution { width, height } = f.resolution;
            (
                width.abs_diff(WIDTH) + height.abs_diff(HEIGHT),
                f.pixel_format != PixelFormat::Mjpeg,
            )
        })
        .ok_or_else(|| Failure::Broken("no format".into()))?;
    let config = StreamConfig {
        resolution: format.resolution,
        framerate: RATE,
        pixel_format: format.pixel_format,
    };
    cameras::open(&device, config).map_err(failure)
}

impl Source for cameras::Camera {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        match cameras::next_frame(self, READ_WAIT) {
            Ok(frame) => Ok(picture(&frame)),
            Err(Error::Timeout) => Ok(None),
            Err(e) => Err(failure(e)),
        }
    }
}

fn picture(frame: &Frame) -> Option<Picture> {
    let (width, height, stride) = (frame.width, frame.height, frame.stride);
    match frame.pixel_format {
        PixelFormat::Mjpeg => decode::mjpeg(&frame.plane_primary),
        PixelFormat::Yuyv => decode::yuyv(width, height, stride, &frame.plane_primary),
        PixelFormat::Nv12 => {
            let luma = (stride as usize).checked_mul(height as usize)?;
            let mut planes = frame.plane_primary.get(..luma)?.to_vec();
            planes.extend_from_slice(&frame.plane_secondary);
            decode::nv12(width, height, stride, &planes)
        }
        // RGB orders: the library's own conversion, kept only when the size adds up.
        _ => {
            let rgba = cameras::to_rgba8(frame).ok()?;
            let size = (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?;
            (rgba.len() == size).then_some(Picture {
                width,
                height,
                rgba,
                number: 0,
            })
        }
    }
}
