//! Tutorial mode: the webcam whose picture lies over the Mixer's Master part, the texture it is
//! drawn from and its fade. Never saved, and no song touches it: every start has it off. The
//! dialog's choices (`CameraInfo`, `MicChoice`) are kept in settings.json.

use crate::audio_input::InputChannels;
use crate::platform::camera::{Camera, CameraInfo, Failure, State};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;

/// The webcams there are, received once the listing has answered.
pub(crate) type CameraListing = Receiver<Result<Vec<CameraInfo>, Failure>>;

/// The microphone picked for the voice-over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct MicChoice {
    pub(crate) source: String,
    /// As the dialog listed it, to name it while it is not there.
    pub(crate) name: String,
    pub(crate) channels: InputChannels,
}

/// How cameras are listed and opened: the system's, and in tests none at all but the moving
/// bars, so no test lists or opens a real one.
pub(crate) struct CameraSystem {
    pub(crate) list: Box<dyn Fn() -> CameraListing>,
    pub(crate) open: Box<dyn Fn(&str) -> Camera>,
}

impl Default for CameraSystem {
    fn default() -> Self {
        let system = Self {
            list: Box::new(|| crate::platform::camera::cameras(crate::gui_wake::wake)),
            open: Box::new(|id| Camera::open(id, crate::gui_wake::wake)),
        };
        #[cfg(test)]
        let system = system.faked();
        system
    }
}

#[cfg(test)]
impl CameraSystem {
    fn faked(mut self) -> Self {
        self.list = Box::new(|| {
            let (answer, listing) = std::sync::mpsc::channel();
            let _ = answer.send(Ok(Vec::new()));
            listing
        });
        self.open = Box::new(|_| crate::platform::camera::test_source::bars(|| {}));
        self
    }
}

const MIXER_WIDTH: f32 = 140.0;
/// The wider Mixer column while the mode is on.
const TUTORIAL_MIXER_WIDTH: f32 = 260.0;
/// The shortest time between two pictures taken into the texture: 20 a second, with room for
/// frames that come a little early.
const UPLOAD_GAP: f64 = 0.045;

#[derive(Default)]
pub(crate) struct Tutorial {
    pub(crate) system: CameraSystem,
    /// The mode is on while there is one, also when it failed.
    camera: Option<Camera>,
    /// The webcam `camera` was opened as.
    camera_id: String,
    failure_said: bool,
    texture: Option<egui::TextureHandle>,
    /// The number of the picture in `texture`, and the time it went there.
    uploaded: (u64, f64),
    pub(crate) fade: Fade,
}

impl Tutorial {
    pub(crate) fn switch_on(&mut self, camera_id: &str) {
        let camera = (self.system.open)(camera_id);
        self.show(camera);
        self.camera_id = camera_id.to_string();
    }

    /// Switches the mode on with a camera already open.
    pub(crate) fn show(&mut self, camera: Camera) {
        *self = Self {
            system: std::mem::take(&mut self.system),
            camera: Some(camera),
            ..Default::default()
        };
    }

    pub(crate) fn switch_off(&mut self) {
        *self = Self {
            system: std::mem::take(&mut self.system),
            ..Default::default()
        };
    }

    pub(crate) fn is_on(&self) -> bool {
        self.camera.is_some()
    }

    pub(crate) fn camera_id(&self) -> &str {
        &self.camera_id
    }

    pub(crate) fn mixer_width(&self) -> f32 {
        match self.camera {
            Some(_) => TUTORIAL_MIXER_WIDTH,
            None => MIXER_WIDTH,
        }
    }

    /// The Status line for a camera that stopped, given once.
    pub(crate) fn take_failure(&mut self) -> Option<String> {
        let State::Failed(why) = self.camera.as_ref()?.state() else {
            return None;
        };
        if std::mem::replace(&mut self.failure_said, true) {
            return None;
        }
        Some(match why {
            Failure::Busy => "Webcam: used by another program".to_string(),
            Failure::NoSuchCamera => "Webcam: not found".to_string(),
            Failure::Refused => "Webcam: the system does not allow it".to_string(),
            Failure::Unplugged => "Webcam: unplugged".to_string(),
            Failure::Broken(words) => format!("Webcam: {words}"),
        })
    }

    #[cfg(test)]
    pub(crate) fn latest(&self) -> Option<std::sync::Arc<crate::platform::camera::Picture>> {
        self.camera.as_ref()?.latest()
    }

    #[cfg(test)]
    pub(crate) fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture.as_ref().map(egui::TextureHandle::id)
    }

    #[cfg(test)]
    pub(crate) fn uploaded_number(&self) -> u64 {
        self.uploaded.0
    }

    /// Whether there is a picture to show: none while starting, failed or off.
    pub(crate) fn has_picture(&mut self) -> bool {
        let has = self.camera.as_ref().and_then(Camera::latest).is_some();
        if !has {
            self.texture = None;
        }
        has
    }

    /// The one texture, brought to the latest picture if that is new and due. Ask only for a
    /// picture that is seen: this is what uploads it.
    pub(crate) fn texture(
        &mut self,
        ctx: &egui::Context,
        now: f64,
    ) -> Option<&egui::TextureHandle> {
        let picture = self.camera.as_ref()?.latest()?;
        let due = self.texture.is_none() || now - self.uploaded.1 >= UPLOAD_GAP;
        if picture.number != self.uploaded.0 && due {
            let size = [picture.width as usize, picture.height as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &picture.rgba);
            match &mut self.texture {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.texture =
                        Some(ctx.load_texture("webcam", image, egui::TextureOptions::LINEAR))
                }
            }
            self.uploaded = (picture.number, now);
        }
        self.texture.as_ref()
    }
}

/// How long the picture takes to go or come back.
const FADE_SECS: f64 = 0.2;
/// How long the pointer is away before the picture comes back.
const AWAY_SECS: f64 = 1.0;
/// The most one frame moves the fade, so it does not jump after a pause between frames.
const MAX_STEP_SECS: f64 = 0.05;

/// The picture's opacity over time.
pub(crate) struct Fade {
    alpha: f32,
    last: f64,
    /// The pointer was near, or a drag held, on the last step.
    was_near: bool,
    left_at: f64,
}

impl Default for Fade {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            last: 0.0,
            was_near: false,
            left_at: f64::NEG_INFINITY,
        }
    }
}

impl Fade {
    /// The opacity at `now`, given whether the pointer is near the picture and whether a drag
    /// keeps it away.
    pub(crate) fn step(&mut self, now: f64, near: bool, held: bool) -> f32 {
        if near || held {
            self.was_near = true;
        } else if std::mem::take(&mut self.was_near) {
            self.left_at = now;
        }
        let step = ((now - self.last).clamp(0.0, MAX_STEP_SECS) / FADE_SECS) as f32;
        self.last = now;
        let step = if self.shows(now) { step } else { -step };
        self.alpha = (self.alpha + step).clamp(0.0, 1.0);
        self.alpha
    }

    fn shows(&self, now: f64) -> bool {
        !self.was_near && now - self.left_at >= AWAY_SECS
    }

    /// Seconds until the next frame the fade needs on its own: 0 while it moves, the rest of
    /// the wait while the picture is due back, `None` at rest.
    pub(crate) fn next_frame_in(&self, now: f64) -> Option<f64> {
        let target = if self.shows(now) { 1.0 } else { 0.0 };
        if self.alpha != target {
            Some(0.0)
        } else if !self.was_near && !self.shows(now) {
            Some(self.left_at + AWAY_SECS - now)
        } else {
            None
        }
    }
}
