//! The welcome screen: where to get sounds, how to start, and the window in four steps.
//! Shown at start (`new_with`) until switched off, and by Settings > Welcome screen…. A read-only
//! view in, an action out.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    checkbox_ui, dropdown, modal_window, pill_button, pill_button_enabled, pill_toggle,
    widget_state_scope, DropdownOpts, WidgetState,
};
use crate::app_project_io::shipped_songs;
use crate::audio::AudioBuffer;
use crate::starter_pack::{megabytes, Ended, StarterPackView};
use crate::theme::palette;
use crate::{settings, texts, SlimphonicApp};

/// The content's width, and the left column's (Get sounds, the window map).
const WIDTH: f32 = 788.0;
const LEFT: f32 = 276.0;
const GAP: f32 = 16.0;
/// What the title, the foot and the margins take from the screen's height.
const CHROME: f32 = 160.0;
const PILL_HEIGHT: f32 = 28.0;
const MAP_HEIGHT: f32 = 150.0;
/// Between the two columns of steps, and the number's circle with its gap.
const STEP_GAP: f32 = 24.0;
const NUMBER_ROOM: f32 = 30.0;
const STEPS: [&str; 4] = [
    "welcome.steps.find",
    "welcome.steps.drag",
    "welcome.steps.mix",
    "welcome.steps.finish",
];

/// What the dialog read when it opened (and after Test), so no frame reads a disk or a device.
pub(crate) struct WelcomeDialog {
    pub show_at_start: bool,
    pub demo: Option<PathBuf>,
    pub templates: Vec<PathBuf>,
    /// Where the sound goes; `None` when nothing plays.
    pub sound: Option<String>,
}

/// What changes while it is open.
struct Now {
    pack: Option<StarterPackView>,
    ended: Option<Ended>,
    catalogue: bool,
    /// An install question is open: Escape is the question's.
    asking: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum WelcomeAction {
    Close,
    ShowAtStart(bool),
    /// Download the starter pack, or cancel it.
    Pack,
    ShowPack,
    FindPlugins,
    OpenSong(PathBuf),
    StartEmpty,
    Test,
    AudioSettings,
}

fn draw(ctx: &egui::Context, dialog: &WelcomeDialog, now: &Now) -> Option<WelcomeAction> {
    // An open dropdown takes Escape itself.
    let escape = !now.asking
        && !egui::Popup::is_any_open(ctx)
        && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut action = escape.then_some(WelcomeAction::Close);
    let margin = egui::Margin {
        left: 26,
        right: 26,
        top: 22,
        bottom: 16,
    };
    let id = egui::Id::new("welcome");
    modal_window(ctx, id, texts::text("welcome.title"))
        .title_bar(false)
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(margin))
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.spacing_mut().interact_size.y = PILL_HEIGHT;
            ui.spacing_mut().button_padding = egui::vec2(12.0, 4.0);
            // The mock-up's greys, brighter than the DAW chrome's.
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(180);
            ui.visuals_mut().weak_text_color = Some(egui::Color32::from_gray(140));
            ui.label(heading(ui, texts::text("welcome.title"), 20.0));
            ui.label(texts::text("welcome.intro"));
            ui.add_space(18.0);
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() - CHROME)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    panes(ui, dialog, now, &mut action);
                    ui.add_space(GAP);
                    how(ui);
                });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(4.0);
            foot(ui, dialog, &mut action);
        });
    action
}

fn heading(ui: &egui::Ui, text: &str, size: f32) -> egui::RichText {
    egui::RichText::new(text)
        .size(size)
        .color(ui.visuals().strong_text_color())
}

/// The two boxes, Get sounds and Start, as tall as each other.
fn panes(ui: &mut egui::Ui, dialog: &WelcomeDialog, now: &Now, action: &mut Option<WelcomeAction>) {
    let slots = [(); 2].map(|()| ui.painter().add(egui::Shape::Noop));
    let rects = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let left = pane(ui, LEFT, texts::text("welcome.sounds"), |ui| {
                sounds(ui, now, action);
            });
            let right = WIDTH - LEFT - GAP;
            let right = pane(ui, right, texts::text("welcome.start"), |ui| {
                start(ui, dialog, action);
            });
            [left, right]
        })
        .inner;
    let bottom = rects[0].bottom().max(rects[1].bottom());
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    for (slot, mut rect) in slots.into_iter().zip(rects) {
        rect.max.y = bottom;
        let shape = egui::epaint::RectShape::new(
            rect,
            4.0,
            palette().pane_fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        ui.painter().set(slot, shape);
    }
}

fn pane(ui: &mut egui::Ui, width: f32, title: &str, add: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    let margin = egui::Margin::symmetric(16, 14);
    let top_down = egui::Layout::top_down(egui::Align::Min);
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), top_down, |ui| {
        let frame = egui::Frame::new().inner_margin(margin);
        let shown = frame.show(ui, |ui| {
            ui.set_width(width - 32.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(heading(ui, title, crate::UI_FONT_SIZE));
            ui.add_space(2.0);
            add(ui);
        });
        shown.response.rect
    })
    .inner
}

/// The blue button: the DAW pill, lit.
fn go(ui: &mut egui::Ui, text: &str) -> bool {
    pill_toggle(ui, text, true).clicked()
}

/// Get sounds: the starter pack, once published, then the plugin catalogue.
fn sounds(ui: &mut egui::Ui, now: &Now, action: &mut Option<WelcomeAction>) {
    let bar = |ui: &mut egui::Ui, part: f32| {
        ui.add(egui::ProgressBar::new(part).desired_height(6.0));
    };
    match now.pack {
        None => {}
        Some(StarterPackView::Idle { size }) => {
            let size = megabytes(size);
            let mut button = "starter_pack.download";
            ui.label(match &now.ended {
                None => texts::fill("starter_pack.about", &[("size", &size)]),
                Some(Ended::Failed(why)) => texts::fill("starter_pack.failed", &[("reason", why)]),
                Some(Ended::Stopped(done)) => {
                    button = "welcome.go_on";
                    let done = megabytes(*done);
                    texts::fill("welcome.stopped", &[("done", &done), ("size", &size)])
                }
            });
            if go(ui, texts::text(button)) {
                *action = Some(WelcomeAction::Pack);
            }
        }
        Some(StarterPackView::Downloading { done, size }) => {
            let part = done as f32 / size.max(1) as f32;
            let (done, size) = (megabytes(done), megabytes(size));
            ui.label(texts::fill(
                "welcome.downloading",
                &[("done", &done), ("size", &size)],
            ));
            bar(ui, part);
            if pill_button(ui, texts::text("starter_pack.cancel")).clicked() {
                *action = Some(WelcomeAction::Pack);
            }
        }
        Some(StarterPackView::Unpacking) => {
            ui.label(texts::text("starter_pack.unpacking"));
            bar(ui, 1.0);
        }
        Some(StarterPackView::Listed) => {
            ui.label(texts::text("starter_pack.done"));
            if pill_button(ui, texts::text("welcome.show_pack")).clicked() {
                *action = Some(WelcomeAction::ShowPack);
            }
        }
    }
    if !now.catalogue {
        return;
    }
    if now.pack.is_some() {
        ui.add_space(3.0);
        ui.separator();
        ui.add_space(3.0);
    }
    ui.label(texts::text("welcome.plugins"));
    if pill_button(ui, texts::text("welcome.find_plugins")).clicked() {
        *action = Some(WelcomeAction::FindPlugins);
    }
}

/// Start: the demo song, the templates, an empty song. A button with no file is inactive.
fn start(ui: &mut egui::Ui, dialog: &WelcomeDialog, action: &mut Option<WelcomeAction>) {
    ui.horizontal_top(|ui| {
        // The picture is centred on the text, so it is painted after it.
        let left = ui.cursor().left();
        ui.add_space(150.0 + GAP);
        let text = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(heading(ui, texts::text("welcome.demo"), 15.0));
            ui.label(texts::text("welcome.demo_about"));
            ui.add_space(4.0);
            let open = texts::text("welcome.open_demo");
            match &dialog.demo {
                Some(demo) if go(ui, open) => {
                    *action = Some(WelcomeAction::OpenSong(demo.clone()));
                }
                Some(_) => {}
                None => {
                    pill_button_enabled(ui, open, false);
                }
            }
        });
        let at = egui::pos2(left, (text.response.rect.center().y - 44.0).round());
        demo_picture(ui.painter(), at);
    });
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);
    let (name, about) = ("welcome.template", "welcome.template_about");
    row(ui, texts::text(name), texts::text(about), |ui| {
        let empty = dialog.templates.is_empty();
        let state = WidgetState::active_if(!empty);
        widget_state_scope(ui, state, |ui| {
            // The dropdown's label does not take the scope's colour by itself.
            let grey = empty.then(|| ui.visuals().weak_text_color());
            let choose = DropdownOpts::new(texts::text("welcome.choose")).color(grey);
            dropdown(ui, "welcome_template", choose, |ui| {
                for song in &dialog.templates {
                    if ui.selectable_label(false, song_name(song)).clicked() {
                        *action = Some(WelcomeAction::OpenSong(song.clone()));
                    }
                }
            });
        });
    });
    ui.add_space(2.0);
    let (name, about) = ("welcome.empty", "welcome.empty_about");
    row(ui, texts::text(name), texts::text(about), |ui| {
        if pill_button(ui, texts::text("welcome.start_empty")).clicked() {
            *action = Some(WelcomeAction::StartEmpty);
        }
    });
}

/// A shipped song is shown by its file name.
fn song_name(song: &Path) -> String {
    let stem = song.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

fn row(ui: &mut egui::Ui, name: &str, about: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(heading(ui, name, crate::UI_FONT_SIZE));
            ui.label(egui::RichText::new(about).size(12.0).weak());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
}

/// A small song: clips on four tracks and the playhead.
fn demo_picture(painter: &egui::Painter, at: egui::Pos2) {
    let rect = egui::Rect::from_min_size(at, egui::vec2(150.0, 88.0));
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(13));
    let red = egui::Color32::from_rgb(168, 28, 60);
    let pink = egui::Color32::from_rgb(220, 85, 112);
    let green = egui::Color32::from_rgb(53, 167, 64);
    let teal = egui::Color32::from_rgb(6, 168, 120);
    for (x, y, width, color) in [
        (8.0, 10.0, 46.0, red),
        (60.0, 10.0, 82.0, red),
        (40.0, 29.0, 60.0, pink),
        (8.0, 48.0, 74.0, green),
        (88.0, 48.0, 54.0, green),
        (24.0, 67.0, 118.0, teal),
    ] {
        let clip = egui::Rect::from_min_size(rect.min + egui::vec2(x, y), egui::vec2(width, 14.0));
        painter.rect_filled(clip, 2.0, color);
    }
    let playhead = palette().playhead;
    painter.vline(
        rect.left() + 62.0,
        (rect.top() + 4.0)..=(rect.top() + 84.0),
        // line, not a border: the picture's playhead
        egui::Stroke::new(1.5_f32, playhead),
    );
}

/// The map of the window beside the four steps; the step under the pointer lights its area.
fn how(ui: &mut egui::Ui) {
    let size = egui::vec2(WIDTH, MAP_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let column = (WIDTH - LEFT - GAP - STEP_GAP) / 2.0;
    let visuals = ui.visuals();
    let (strong, normal) = (visuals.strong_text_color(), visuals.text_color());
    let steps = STEPS.map(|key| {
        let text = texts::text(key);
        let (first, rest) = text.split_at(text.find(' ').unwrap_or(text.len()));
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = column - NUMBER_ROOM;
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        for (part, color) in [(first, strong), (rest, normal)] {
            let format = egui::TextFormat::simple(font.clone(), color);
            job.append(part, 0.0, format);
        }
        ui.painter().layout_job(job)
    });
    let rows = [0, 2].map(|i| steps[i].size().y.max(steps[i + 1].size().y));
    let top = rect.center().y - (rows[0] + 12.0 + rows[1]) / 2.0;
    let mut lit = 0;
    for (i, galley) in steps.into_iter().enumerate() {
        let x = rect.left() + LEFT + GAP + (i % 2) as f32 * (column + STEP_GAP);
        let y = top + (i / 2) as f32 * (rows[0] + 12.0);
        let step = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(column, galley.size().y));
        if ui.rect_contains_pointer(step) {
            lit = i + 1;
        }
        number(ui.painter(), step.min + egui::vec2(10.0, 10.0), 10.0, i + 1);
        let at = step.min + egui::vec2(NUMBER_ROOM, 2.0);
        ui.painter().galley(at, galley, normal);
    }
    window_map(ui, rect.min, lit);
}

fn number(painter: &egui::Painter, centre: egui::Pos2, radius: f32, step: usize) {
    painter.circle_filled(centre, radius, palette().daw_accent);
    painter.text(
        centre,
        egui::Align2::CENTER_CENTER,
        step,
        egui::FontId::proportional(radius + 2.0),
        egui::Color32::from_rgb(12, 26, 38),
    );
}

/// The main window in small: its regions, each with the number of its step.
fn window_map(ui: &egui::Ui, origin: egui::Pos2, lit: usize) {
    let painter = ui.painter();
    let visuals = ui.visuals();
    let tile = visuals.widgets.noninteractive;
    let at = |x: f32, y: f32| origin + egui::vec2(x, y);
    let frame = egui::Rect::from_min_size(origin, egui::vec2(LEFT, MAP_HEIGHT));
    let edge = egui::Stroke::new(1.0_f32, egui::Color32::from_gray(74));
    let inside = egui::StrokeKind::Inside;
    painter.rect(frame, 3.0, visuals.extreme_bg_color, edge, inside);
    painter.hline(frame.x_range(), origin.y + 14.0, tile.bg_stroke);
    // (step, x, y, width, height, name, the number's height)
    for (step, x, y, width, height, name, number_y) in [
        (1, 4.0, 18.0, 48.0, 128.0, "welcome.map.browser", 78.0),
        (2, 56.0, 18.0, 172.0, 84.0, "welcome.map.tracks", 56.0),
        (2, 56.0, 106.0, 172.0, 40.0, "welcome.map.effects", 119.0),
        (3, 232.0, 18.0, 40.0, 84.0, "welcome.map.mixer", 56.0),
        (4, 232.0, 106.0, 40.0, 40.0, "welcome.map.master", 121.0),
    ] {
        let area = egui::Rect::from_min_size(at(x, y), egui::vec2(width, height));
        let stroke = if step == lit {
            egui::Stroke::new(1.0_f32, palette().daw_accent)
        } else {
            edge
        };
        painter.rect(area, 0.0, palette().pane_fill, stroke, inside);
        let centre = area.center().x - origin.x;
        number(painter, at(centre, number_y), 9.0, step);
        painter.text(
            at(centre, number_y + 17.0),
            egui::Align2::CENTER_CENTER,
            texts::text(name),
            egui::FontId::proportional(8.0),
            visuals.weak_text_color(),
        );
    }
}

/// "Show this when Slimphonic starts" left; where the sound goes and Close right.
fn foot(ui: &mut egui::Ui, dialog: &WelcomeDialog, action: &mut Option<WelcomeAction>) {
    ui.horizontal(|ui| {
        let mut show = dialog.show_at_start;
        ui.scope(|ui| {
            // The house checkbox, its tick in the accent; its label keeps its own colour.
            let widgets = &mut ui.visuals_mut().widgets;
            for v in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
            ] {
                v.fg_stroke.color = palette().daw_accent;
            }
            if checkbox_ui(ui, &mut show, texts::text("welcome.show_at_start")).changed() {
                *action = Some(WelcomeAction::ShowAtStart(show));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pill_button(ui, texts::text("welcome.close")).clicked() {
                *action = Some(WelcomeAction::Close);
            }
            let (line, key, asked) = match &dialog.sound {
                Some(device) => (
                    texts::fill("welcome.sound_goes_to", &[("device", device)]),
                    "welcome.test",
                    WelcomeAction::Test,
                ),
                None => (
                    texts::text("welcome.no_sound").to_string(),
                    "welcome.audio",
                    WelcomeAction::AudioSettings,
                ),
            };
            if pill_button(ui, texts::text(key)).clicked() {
                *action = Some(asked);
            }
            ui.add(egui::Label::new(line).truncate());
        });
    });
}

/// Half a second of a soft 440 Hz sine, faded in and out.
fn test_tone(rate: u32) -> AudioBuffer {
    let frames = rate as usize / 2;
    let fade = rate as f32 * 0.02;
    let samples = (0..frames)
        .flat_map(|i| {
            let gain = (i.min(frames - 1 - i) as f32 / fade).min(1.0);
            let turns = i as f32 * 440.0 / rate as f32;
            [0.2 * gain * (std::f32::consts::TAU * turns).sin(); 2]
        })
        .collect();
    AudioBuffer { samples, frames }
}

impl SlimphonicApp {
    pub(crate) fn open_welcome(&mut self) {
        self.dialogs.welcome = Some(WelcomeDialog {
            show_at_start: settings::load_show_welcome(),
            demo: shipped_songs("demo").into_iter().next(),
            templates: shipped_songs("templates"),
            sound: self.sound_name(),
        });
    }

    fn sound_name(&self) -> Option<String> {
        let audio = self.audio.as_ref().filter(|a| a.has_stream())?;
        audio.output_sound_name()
    }

    /// Once a frame, before the install question: that one reads Escape without taking it.
    pub(crate) fn draw_welcome(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.dialogs.welcome else {
            return;
        };
        let now = Now {
            pack: self.starter_pack_view(),
            ended: self.starter_pack.ended.clone(),
            catalogue: crate::web_catalog::available_here(),
            asking: self.web_tab.pending_download.is_some(),
        };
        if let Some(action) = draw(ctx, dialog, &now) {
            self.apply_welcome(action);
        }
    }

    fn apply_welcome(&mut self, action: WelcomeAction) {
        // These three leave the dialog open; anything else closes it first, so it never
        // stacks with a dialog it causes.
        match action {
            WelcomeAction::ShowAtStart(on) => {
                if let Err(e) = settings::save_show_welcome(on) {
                    self.status.error(e);
                }
                if let Some(dialog) = &mut self.dialogs.welcome {
                    dialog.show_at_start = on;
                }
                return;
            }
            WelcomeAction::Pack => return self.press_starter_pack(),
            WelcomeAction::Test => {
                self.stop_sample_preview();
                if let Some(audio) = &self.audio {
                    audio.preview_play(Arc::new(test_tone(audio.sample_rate)));
                }
                let sound = self.sound_name();
                if let Some(dialog) = &mut self.dialogs.welcome {
                    dialog.sound = sound;
                }
                return;
            }
            _ => self.dialogs.welcome = None,
        }
        match action {
            WelcomeAction::ShowPack => self.press_starter_pack(),
            WelcomeAction::FindPlugins => self.open_plugin_manager(),
            WelcomeAction::OpenSong(song) => self.request_open_project(song),
            WelcomeAction::StartEmpty => self.file_new(),
            WelcomeAction::AudioSettings => {
                self.dialogs.audio_settings_popup_open = true;
                self.dialogs.audio_output_text = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
