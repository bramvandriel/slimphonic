//! The Tutorial mode dialog (Settings > Tutorial mode…): the webcam and the microphone, the
//! voice-over track and the mode's switch. A read-only view in, an action out; the mode itself
//! is `app_state::Tutorial`, the choices are kept in settings.json.

use crate::app_state::{CameraListing, MicChoice};
use crate::one_shot::JobPoll;
use crate::platform::camera::{CameraInfo, Failure};
use crate::texts;
use crate::ui::input_source_ui::{interface_picks, DevicePick};
use crate::ui::widgets::{
    dropdown, level_bar, modal_window, option_row, pill, pill_button, pill_button_enabled,
    BarColour, DropdownOpts,
};
use crate::{InstrumentKind, SlimphonicApp, TrackKind};
use eframe::egui;

const VOICE_OVER: &str = "Voice-over";
const DIALOG_WIDTH: f32 = 390.0;
const LEVEL_WIDTH: f32 = 6.0;

/// The open dialog.
pub(crate) struct TutorialDialog {
    /// The webcams asked for when it opened, until `cameras` has the answer.
    listing: Option<CameraListing>,
    cameras: Option<Result<Vec<CameraInfo>, Failure>>,
    /// The kept choices.
    camera: Option<CameraInfo>,
    mic: Option<MicChoice>,
}

impl TutorialDialog {
    fn listed(&self) -> &[CameraInfo] {
        match &self.cameras {
            Some(Ok(cameras)) => cameras,
            _ => &[],
        }
    }

    /// The kept webcam, or the first there is while none is kept.
    fn chosen_camera(&self) -> Option<&CameraInfo> {
        self.camera.as_ref().or_else(|| self.listed().first())
    }

    fn connected(&self, camera: &CameraInfo) -> bool {
        self.listed().iter().any(|c| c.id == camera.id)
    }

    /// The webcam box's text.
    fn camera_text(&self) -> String {
        match (&self.cameras, self.chosen_camera()) {
            (None, _) => "Looking for webcams…".to_string(),
            (Some(Err(Failure::Refused)), _) => {
                "The system does not allow access to the webcam".to_string()
            }
            (_, Some(camera)) if self.connected(camera) => camera.name.clone(),
            (_, Some(camera)) => format!("{} (not connected)", camera.name),
            (_, None) => "No webcam found".to_string(),
        }
    }

    /// The kept microphone among `picks`, or the first while none is kept.
    fn chosen_mic(&self, picks: &[DevicePick]) -> Option<usize> {
        match &self.mic {
            Some(mic) => picks
                .iter()
                .position(|p| p.source.id == mic.source && p.channels == mic.channels),
            None => (!picks.is_empty()).then_some(0),
        }
    }
}

/// What the dialog shows.
pub(crate) struct TutorialView {
    pub cameras: Vec<CameraInfo>,
    pub camera_text: String,
    pub camera_id: Option<String>,
    pub mics: Vec<String>,
    pub mic: Option<usize>,
    pub mic_text: String,
    /// The voice-over track's level in dB; `None` without one.
    pub level: Option<f32>,
    pub has_voice_over: bool,
    pub on: bool,
    pub can_switch: bool,
}

pub(crate) enum TutorialAction {
    PickCamera(CameraInfo),
    PickMic(usize),
    AddVoiceOver,
    SetOn(bool),
    Close,
}

impl SlimphonicApp {
    pub(crate) fn open_tutorial_dialog(&mut self) {
        self.refresh_input_sources();
        let listing = (self.tutorial.system.list)();
        self.dialogs.tutorial = Some(TutorialDialog {
            // No thread to list on: nothing to wait for.
            cameras: listing.is_none().then(|| Ok(Vec::new())),
            listing,
            camera: crate::settings::load_tutorial_camera(),
            mic: crate::settings::load_tutorial_mic(),
        });
    }

    /// The dialog as it stands, the webcam listing taken in once it answered.
    pub(crate) fn tutorial_view(&mut self) -> Option<TutorialView> {
        let dialog = self.dialogs.tutorial.as_mut()?;
        if let Some(listing) = &dialog.listing {
            let answer = match listing.poll() {
                JobPoll::Pending => None,
                JobPoll::Done(answer) => Some(answer),
                JobPoll::Lost => Some(Ok(Vec::new())),
            };
            if answer.is_some() {
                dialog.cameras = answer;
                dialog.listing = None;
            }
        }
        let dialog = self.dialogs.tutorial.as_ref()?;
        let picks = interface_picks(&self.input_sources);
        let mic = dialog.chosen_mic(&picks);
        let listed = !self.input_sources.is_empty();
        let mic_text = match (mic, &dialog.mic) {
            (Some(i), _) => picks[i].label.clone(),
            (None, Some(gone)) if listed => format!("{} (not connected)", gone.name),
            _ if !listed && self.input_sources_rx.is_some() => {
                "Looking for microphones…".to_string()
            }
            _ => "No microphone found".to_string(),
        };
        let voice_over = mic.and_then(|i| self.voice_over_track(&picks[i]));
        let level = voice_over
            .and_then(|i| self.tracks[i].track.input_capture())
            .map(|capture| crate::metering::dbfs_peak(&[capture.peak()]));
        let chosen = dialog.chosen_camera();
        let on = self.tutorial.is_on();
        Some(TutorialView {
            cameras: dialog.listed().to_vec(),
            camera_text: dialog.camera_text(),
            camera_id: chosen.map(|c| c.id.clone()),
            mics: picks.iter().map(|p| p.label.clone()).collect(),
            mic,
            mic_text,
            level,
            has_voice_over: voice_over.is_some(),
            on,
            can_switch: on || chosen.is_some_and(|c| dialog.connected(c)),
        })
    }

    pub(crate) fn apply_tutorial_action(&mut self, action: TutorialAction) {
        let Some(dialog) = &mut self.dialogs.tutorial else {
            return;
        };
        let saved = match action {
            TutorialAction::PickCamera(camera) => {
                let saved = crate::settings::save_tutorial_camera(&camera);
                // The same one again retries a camera that failed.
                if self.tutorial.is_on() {
                    self.tutorial.switch_on(&camera.id);
                }
                dialog.camera = Some(camera);
                saved
            }
            TutorialAction::PickMic(i) => {
                let picks = interface_picks(&self.input_sources);
                let Some(pick) = picks.get(i) else {
                    return;
                };
                let mic = MicChoice {
                    source: pick.source.id.clone(),
                    name: pick.label.clone(),
                    channels: pick.channels,
                };
                let saved = crate::settings::save_tutorial_mic(&mic);
                dialog.mic = Some(mic);
                saved
            }
            TutorialAction::AddVoiceOver => {
                let sources = self.input_sources.clone();
                let picks = interface_picks(&sources);
                if let Some(i) = dialog.chosen_mic(&picks) {
                    self.add_voice_over_track(&picks[i]);
                }
                return;
            }
            TutorialAction::SetOn(on) => {
                match dialog.chosen_camera() {
                    Some(camera) if on => self.tutorial.switch_on(&camera.id),
                    _ => self.tutorial.switch_off(),
                }
                return;
            }
            TutorialAction::Close => {
                self.dialogs.tutorial = None;
                return;
            }
        };
        if let Err(e) = saved {
            self.status
                .error(format!("Couldn't save the Tutorial mode choice: {e}"));
        }
    }

    /// The Recording track named for the voice-over that records `pick`.
    fn voice_over_track(&self, pick: &DevicePick) -> Option<usize> {
        self.tracks.iter().position(|t| {
            let named = t.name.strip_prefix(VOICE_OVER);
            t.kind == TrackKind::Recording
                && named.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                && t.audio_input.as_ref().is_some_and(|b| {
                    b.device_source_id() == Some(&pick.source.id) && b.channels == pick.channels
                })
        })
    }

    /// A muted Recording track on `pick` at the end, as one undo step: muted so the speakers
    /// do not feed the microphone, and it records all the same.
    fn add_voice_over_track(&mut self, pick: &DevicePick) {
        self.as_one_undo_step(|app| {
            let idx = app.add_track(InstrumentKind::Recording);
            // The engine too, at once: a microphone another track holds open sounds before
            // the frame's end would mute it.
            app.tracks[idx].muted = true;
            app.tracks[idx].track.set_muted(true);
            app.bind_track_device(idx, pick.source, &pick.channel_label, pick.channels);
            app.tracks[idx].name = app.unique_name_excluding(VOICE_OVER, Some(idx));
        });
    }

    /// The dialog while it is open; Escape and Close leave the mode as it is.
    pub(crate) fn draw_tutorial_dialog(&mut self, ctx: &egui::Context) {
        let Some(view) = self.tutorial_view() else {
            return;
        };
        if view.level.is_some() {
            crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Live);
        }
        let escape =
            !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut action = escape.then_some(TutorialAction::Close);
        modal_window(ctx, egui::Id::new("tutorial_mode"), "Tutorial mode").show(ctx, |ui| {
            action = draw_tutorial(ui, &view).or(action.take())
        });
        if let Some(action) = action {
            self.apply_tutorial_action(action);
        }
    }
}

fn draw_tutorial(ui: &mut egui::Ui, view: &TutorialView) -> Option<TutorialAction> {
    let mut action = None;
    ui.set_max_width(DIALOG_WIDTH);
    let boxed = |ui: &egui::Ui, text: &str| {
        DropdownOpts::new(text)
            .width(ui.available_width())
            .truncate()
    };
    option_row(ui, "Webcam", |ui| {
        let opts = boxed(ui, &view.camera_text);
        dropdown(ui, "tutorial_webcam", opts, |ui| {
            for camera in &view.cameras {
                let lit = view.camera_id.as_ref() == Some(&camera.id);
                if ui.selectable_label(lit, &camera.name).clicked() {
                    action = Some(TutorialAction::PickCamera(camera.clone()));
                }
            }
        });
    });
    option_row(ui, "Microphone", |ui| {
        let size = egui::vec2(LEVEL_WIDTH, ui.spacing().interact_size.y);
        let colour = BarColour::Solid(crate::theme::palette().daw_accent);
        level_bar(ui, size, (-60.0, 0.0), view.level, None, colour);
        let opts = boxed(ui, &view.mic_text);
        dropdown(ui, "tutorial_mic", opts, |ui| {
            for (i, label) in view.mics.iter().enumerate() {
                if ui.selectable_label(view.mic == Some(i), label).clicked() {
                    action = Some(TutorialAction::PickMic(i));
                }
            }
        });
    });
    ui.horizontal(|ui| {
        let can_add = view.mic.is_some() && !view.has_voice_over;
        let reason = if view.has_voice_over {
            "tutorial.has_voice_over"
        } else {
            "tutorial.no_mic"
        };
        let add = pill_button_enabled(ui, "Add voice-over track", can_add);
        if add.on_disabled_hover_text(texts::text(reason)).clicked() {
            action = Some(TutorialAction::AddVoiceOver);
        }
        let accent = crate::theme::palette().daw_accent;
        let mut switch = pill(ui, "Tutorial mode", None, view.on, accent, view.can_switch);
        if !view.can_switch {
            switch = switch.on_hover_text(texts::text("tutorial.no_webcam"));
        }
        if switch.clicked() {
            action = Some(TutorialAction::SetOn(!view.on));
        }
    });
    ui.weak(texts::text("tutorial.record_hint"));
    ui.weak(texts::text("tutorial.muted_hint"));
    if pill_button(ui, "Close").clicked() {
        action = Some(TutorialAction::Close);
    }
    action
}

#[cfg(test)]
mod tests;
