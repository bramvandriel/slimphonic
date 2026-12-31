//! Windows (Media Foundation) and Mac (AVFoundation), both through the `cameras` crate.
//! MAC-CHECK: never run on a Mac. The app bundle needs a camera usage text there: without
//! it macOS kills the app, already on listing.

use super::{CameraInfo, Failure, Picture, Source, HEIGHT, RATE, READ_WAIT, WIDTH};
use cameras::{Error, Frame, PixelFormat, Resolution, StreamConfig};

/// Reads without a picture before asking whether the camera is still there: about 2 s.
const QUIET_READS: u32 = 10;

pub(super) fn list() -> Result<Vec<CameraInfo>, Failure> {
    let devices = cameras::devices().map_err(failure)?;
    Ok(devices
        .into_iter()
        .map(|d| CameraInfo {
            id: d.id.0,
            name: d.name,
        })
        .collect())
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

pub(super) struct Stream {
    camera: cameras::Camera,
    id: String,
    quiet: u32,
}

pub(super) fn open(id: &str) -> Result<Stream, Failure> {
    let device = cameras::devices()
        .map_err(failure)?
        .into_iter()
        .find(|d| d.id.0 == id)
        .ok_or(Failure::NoSuchCamera)?;
    // The library picks the nearest size; a Mac gives BGRA whatever is asked.
    let config = StreamConfig {
        resolution: Resolution {
            width: WIDTH,
            height: HEIGHT,
        },
        framerate: RATE,
        pixel_format: PixelFormat::Bgra8,
    };
    Ok(Stream {
        camera: cameras::open(&device, config).map_err(failure)?,
        id: id.to_string(),
        quiet: 0,
    })
}

impl Stream {
    /// Whether the system no longer lists the camera: the library does not always say.
    fn gone(&self) -> bool {
        cameras::devices().is_ok_and(|all| !all.iter().any(|d| d.id.0 == self.id))
    }
}

impl Source for Stream {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        match cameras::next_frame(&self.camera, READ_WAIT) {
            Ok(frame) => {
                self.quiet = 0;
                Ok(picture(&frame))
            }
            Err(Error::Timeout) => {
                self.quiet = (self.quiet + 1) % QUIET_READS;
                if self.quiet == 0 && self.gone() {
                    return Err(Failure::Unplugged);
                }
                Ok(None)
            }
            Err(_) if self.gone() => Err(Failure::Unplugged),
            Err(e) => Err(failure(e)),
        }
    }
}

/// The library's own conversion, kept only when the size adds up.
fn picture(frame: &Frame) -> Option<Picture> {
    let (width, height) = (frame.width, frame.height);
    let rgba = cameras::to_rgba8(frame).ok()?;
    let size = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    (rgba.len() == size).then(|| Picture::new(width, height, rgba))
}
