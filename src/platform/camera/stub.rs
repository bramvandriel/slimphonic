//! A system without a camera backend: no cameras.

use super::{CameraInfo, Failure, Picture, Source};

pub(super) fn list() -> Result<Vec<CameraInfo>, Failure> {
    Ok(Vec::new())
}

pub(super) enum NoCamera {}

impl Source for NoCamera {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        match *self {}
    }
}

pub(super) fn open(_id: &str) -> Result<NoCamera, Failure> {
    Err(Failure::NoSuchCamera)
}
