//! V4L2. Listing only asks each `/dev/video*` node what it can do, which leaves the
//! camera's light off.

use super::{decode, CameraInfo, Failure, Picture, Source, HEIGHT, RATE, READ_WAIT, WIDTH};
use linuxvideo::format::{PixFormat, PixelFormat};
use linuxvideo::stream::ReadStream;
use linuxvideo::{BufType, CapabilityFlags, Device, Fract};
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

/// The formats read, best first: MJPEG reaches the frame rate on any USB port.
const FORMATS: [PixelFormat; 3] = [PixelFormat::MJPG, PixelFormat::JPEG, PixelFormat::YUYV];

pub(super) struct Node {
    pub(super) number: u32,
    /// Where the camera is plugged in, the same for all of its nodes.
    pub(super) info: CameraInfo,
    pub(super) format: PixelFormat,
}

/// One entry per camera: its lowest node that has a format we read.
pub(super) fn one_per_camera(mut nodes: Vec<Node>) -> Vec<Node> {
    nodes.sort_by(|a, b| (&a.info.id, a.number).cmp(&(&b.info.id, b.number)));
    nodes.dedup_by(|a, b| a.info.id == b.info.id);
    nodes
}

fn path(number: u32) -> PathBuf {
    format!("/dev/video{number}").into()
}

/// The cameras, and whether the system refused us one of the nodes.
fn scan() -> (Vec<Node>, bool) {
    let mut refused = false;
    let mut nodes = Vec::new();
    for entry in std::fs::read_dir("/dev").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let number = name.to_str().and_then(|n| n.strip_prefix("video"));
        let Some(number) = number.and_then(|n| n.parse().ok()) else {
            continue;
        };
        match probe(number) {
            Ok(Some(node)) => nodes.push(node),
            Ok(None) => {}
            Err(e) => refused |= failure(&e) == Failure::Refused,
        }
    }
    (one_per_camera(nodes), refused)
}

/// What node `number` is, if it captures a format we read.
fn probe(number: u32) -> io::Result<Option<Node>> {
    let device = Device::open(path(number))?;
    let caps = device.capabilities()?;
    if !caps
        .device_capabilities()
        .contains(CapabilityFlags::VIDEO_CAPTURE)
    {
        return Ok(None);
    }
    let offered: Vec<PixelFormat> = device
        .formats(BufType::VIDEO_CAPTURE)
        .flatten()
        .map(|f| f.pixel_format())
        .collect();
    let format = FORMATS.into_iter().find(|f| offered.contains(f));
    Ok(format.map(|format| Node {
        number,
        info: CameraInfo {
            id: caps.bus_info().to_string(),
            name: card_name(number),
        },
        format,
    }))
}

/// Not the capabilities' `card`: it panics on a long name cut inside a character.
fn card_name(number: u32) -> String {
    let name = std::fs::read(format!("/sys/class/video4linux/video{number}/name"));
    String::from_utf8_lossy(&name.unwrap_or_default())
        .trim_end()
        .to_string()
}

pub(super) fn list() -> Result<Vec<CameraInfo>, Failure> {
    let (nodes, refused) = scan();
    if nodes.is_empty() && refused {
        return Err(Failure::Refused);
    }
    Ok(nodes.into_iter().map(|n| n.info).collect())
}

pub(super) fn failure(e: &io::Error) -> Failure {
    match e.raw_os_error() {
        Some(libc::EBUSY) => Failure::Busy,
        Some(libc::EACCES | libc::EPERM) => Failure::Refused,
        Some(libc::ENODEV | libc::ENXIO | libc::ENOENT) => Failure::Unplugged,
        _ => Failure::Broken(e.to_string()),
    }
}

pub(super) struct Stream {
    stream: ReadStream,
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
}

pub(super) fn open(id: &str) -> Result<Stream, Failure> {
    let (nodes, refused) = scan();
    let Some(node) = nodes.into_iter().find(|n| n.info.id == id) else {
        return Err(if refused {
            Failure::Refused
        } else {
            Failure::NoSuchCamera
        });
    };
    let start = || -> io::Result<Stream> {
        // The driver answers with the nearest size it has.
        let want = PixFormat::new(WIDTH, HEIGHT, node.format);
        let capture = Device::open(path(node.number))?.video_capture(want)?;
        // A camera without a settable rate keeps its own.
        let _ = capture.set_frame_interval(Fract::new(1, RATE));
        let got = capture.format();
        let (format, width, height, stride) = (
            got.pixel_format(),
            got.width(),
            got.height(),
            got.bytes_per_line(),
        );
        Ok(Stream {
            stream: capture.into_stream()?,
            format,
            width,
            height,
            stride,
        })
    };
    start().map_err(|e| failure(&e))
}

impl Source for Stream {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        let mut wait = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd for the length of the call.
        let ready = unsafe { libc::poll(&mut wait, 1, READ_WAIT.as_millis() as libc::c_int) };
        // Nothing yet, or interrupted. An error on the descriptor counts as ready, and the
        // dequeue says what it is.
        if ready <= 0 {
            return Ok(None);
        }
        let (format, width, height, stride) = (self.format, self.width, self.height, self.stride);
        self.stream
            .dequeue(|data| {
                Ok(match format {
                    _ if data.is_error() => None,
                    PixelFormat::MJPG | PixelFormat::JPEG => decode::mjpeg(&data),
                    PixelFormat::YUYV => decode::yuyv(width, height, stride, &data),
                    _ => None,
                })
            })
            .map_err(|e| failure(&e))
    }
}
