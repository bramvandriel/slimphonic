//! Cameras for tests: moving colour bars, one that never delivers, one that fails.

use super::{Camera, Failure, Picture, Source};
use crate::app_state::CameraSystem;
use crate::one_shot::OneShot;
use std::time::Duration;

/// The app's cameras in a test: none listed, and one opened shows the bars.
pub(crate) fn fake_system(mut system: CameraSystem) -> CameraSystem {
    system.list = Box::new(|| OneShot::spawn("test-cameras", || Ok(Vec::new())).ok());
    system.open = Box::new(|_| bars(|| {}));
    system
}

/// The bars' colours, left to right in the first picture; each is a quarter wide and they
/// move one quarter left per picture.
pub(crate) const BARS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 255, 255],
];

struct Bars {
    count: usize,
}

impl Source for Bars {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        std::thread::sleep(Duration::from_millis(33));
        let (width, height) = (super::WIDTH, super::HEIGHT);
        let row: Vec<u8> = (0..width)
            .flat_map(|x| BARS[((x * 4 / width) as usize + self.count) % 4])
            .collect();
        self.count += 1;
        Ok(Some(Picture::new(
            width,
            height,
            row.repeat(height as usize),
        )))
    }
}

pub(crate) fn bars(wake: impl Fn() + Send + 'static) -> Camera {
    Camera::start(|_| Ok(Bars { count: 0 }), wake)
}

/// A hung driver: its read never returns.
struct Hung;

impl Source for Hung {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        loop {
            std::thread::park();
        }
    }
}

pub(crate) fn never(wake: impl Fn() + Send + 'static) -> Camera {
    Camera::start(|_| Ok(Hung), wake)
}

/// Bars until `after` pictures, then `why`; `after` 0 fails at opening. `closed` hears
/// when the device is let go of.
struct Failing {
    bars: Bars,
    after: usize,
    why: Failure,
    closed: std::sync::mpsc::Sender<()>,
}

impl Source for Failing {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        if self.bars.count == self.after {
            return Err(self.why.clone());
        }
        self.bars.read()
    }
}

impl Drop for Failing {
    fn drop(&mut self) {
        let _ = self.closed.send(());
    }
}

pub(crate) fn failing(
    after: usize,
    why: Failure,
    wake: impl Fn() + Send + 'static,
) -> (Camera, std::sync::mpsc::Receiver<()>) {
    let (closed, heard) = std::sync::mpsc::channel();
    let camera = Camera::start(
        move |_| {
            if after == 0 {
                return Err(why);
            }
            Ok(Failing {
                bars: Bars { count: 0 },
                after,
                why,
                closed,
            })
        },
        wake,
    );
    (camera, heard)
}
