//! The welcome screen: getting ready, how to start, and one of three topics at a time: the
//! window in six steps, a knob and notes to practise on, and the computer keyboard as a piano.
//! Shown at start (`new_with`) until switched off, and by Settings > Welcome screen…. A read-only
//! view in, an action out.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chaos_osc::analog::{AnalogOsc, AnalogSettings};
use chaos_osc::basic::BasicWave;
use eframe::egui::{self, emath::GuiRounding};

use super::icons;
use super::pace::{keep_moving, repaint_delay_for, Pace};
use super::top_bar::AUDIO_SETTINGS_POPUP;
use super::widgets::{
    checkbox_ui, dropdown, dropdown_width_for, glyph_pill, key_colours, knob_popup_open, knob_ui,
    modal_window, piano_strip_hinted, pill, pill_width, widget_state_scope, DropdownOpts,
    KeyLabels, KnobFormat, KnobSize, WidgetState, CLICK_PLAYS, DIALOG_ORDER,
};
use crate::app_follow::ease_out;
use crate::app_inputs::{connect_error, silence_text, CONNECTION_LOST};
use crate::app_project_io::shipped_songs;
use crate::audio::AudioBuffer;
use crate::audio_input::{AudioInputBackend, InputCapture, InputChannels, InputPick, InputSource};
use crate::computer_keyboard::{
    note_for_physical_key, played_keys, HeldKeys, KeyPress, KeyboardFeed, KeyboardLayout,
};
use crate::controls::{capitalized, Intention};
use crate::midi_clip::{pitch_class_name_in_key, MidiClip, MidiNote, DEFAULT_RELEASE_VELOCITY};
use crate::piano_roll::{draw_practice_grid, PRACTICE_BEATS};
use crate::starter_pack::{megabytes, Ended, StarterPackView};
use crate::theme::palette;
use crate::time::beat_at_seconds;
use crate::{settings, texts, SlimphonicApp};

/// The content's width, and the window map's.
const WIDTH: f32 = 788.0;
const MAP_WIDTH: f32 = 276.0;
const GAP: f32 = 16.0;
/// The line height of the screen's texts, not its title or buttons, as a factor of the font's own.
const LINE_SPACING: f32 = 1.0;
/// What the title, the foot and the margins take from the screen's height.
const CHROME: f32 = 160.0;
const PILL_HEIGHT: f32 = 28.0;
const MAP_HEIGHT: f32 = 150.0;
const PIANO_HEIGHT: f32 = 110.0;
/// The practice notes' five rows, from the F down, and the air above and below them.
const PRACTICE_HEIGHT: f32 = 70.0;
const PRACTICE_TOP: u8 = 65;
const PRACTICE_AIR: f32 = 16.0;
/// The topics under the two boxes, one shown at a time, and how long a change slides.
const TOPICS: [&str; 3] = [
    "welcome.topics.around",
    "welcome.topics.create",
    "welcome.topics.notes",
];
const AROUND: usize = 0;
const CREATE: usize = 1;
const NOTES: usize = 2;
const SLIDE_SECONDS: f64 = 0.2;
/// The idle time before the first topic nudges aside, how long that takes and how far it goes.
const IDLE_SECONDS: f64 = 10.0;
const NUDGE_SECONDS: f64 = 0.5;
const NUDGE: f32 = 14.0;
/// Every button's text but the dropdown's: the widest sets the width of all.
const BUTTONS: [&str; 9] = [
    "welcome.test",
    "welcome.testing_input",
    "welcome.download",
    "welcome.go_on",
    "starter_pack.cancel",
    "welcome.find",
    "welcome.open_demo",
    "welcome.start_empty",
    "welcome.close",
];
/// Between the two columns of steps, between their rows, and the number's circle with its gap.
const STEP_GAP: f32 = 24.0;
const STEP_ROW_GAP: f32 = 12.0;
const NUMBER_ROOM: f32 = 30.0;
const STEPS: [&str; 6] = [
    "welcome.steps.find",
    "welcome.steps.drag",
    "welcome.steps.clips",
    "welcome.steps.effects",
    "welcome.steps.mix",
    "welcome.steps.finish",
];

/// What the dialog read when it opened (and after a Test), so no frame reads a disk or a device,
/// and the recording test that closes with it.
pub(crate) struct WelcomeDialog {
    pub show_at_start: bool,
    pub demo: Option<PathBuf>,
    pub templates: Vec<PathBuf>,
    /// Where the sound goes; `None` when nothing plays.
    pub sound: Option<String>,
    /// The system's default input, `None` without one.
    pub input: Option<InputSource>,
    pub recording: Option<InputTest>,
    /// The starter pack finished downloading while this was open: Close shows it.
    pub pack_arrived: bool,
    /// The letter keys held down.
    pub keys: HeldKeys,
    pub practice: Practice,
    /// The topic shown, an index into `TOPICS`.
    topic: usize,
    /// While a change slides: the topic left, and when it began (egui's clock).
    slide: Option<(usize, f64)>,
    /// The tallest topic drawn (the first one, drawn first), so nothing under them moves.
    topic_height: f32,
    /// Since when nothing has happened, for the nudge; `None` once the topic was changed.
    quiet_since: Option<f64>,
}

impl WelcomeDialog {
    /// Shows topic `to`; leaving one stops its loop and lets its keys go.
    fn show_topic(&mut self, to: usize, time: f64) {
        if to == self.topic || to >= TOPICS.len() {
            return;
        }
        self.slide = Some((self.topic, time));
        self.topic = to;
        self.quiet_since = None;
        self.practice.playing = None;
        self.keys.release_all();
    }
}

/// The practice area's knob and notes, connected to nothing.
pub(crate) struct Practice {
    knob: f32,
    clip: MidiClip,
    /// While the notes loop: when that began (egui's clock), and the last frame's beat, counted
    /// on past the loop's end.
    playing: Option<(f64, f64)>,
}

/// The pitches of the notes that start from beat `from` up to `to` of the loop, each once.
fn notes_started(notes: &[MidiNote], from: f64, to: f64) -> Vec<u8> {
    let length = f64::from(PRACTICE_BEATS);
    let starts = |n: &&MidiNote| {
        let start = f64::from(n.start_beat);
        start + ((from - start) / length).ceil() * length < to
    };
    notes.iter().filter(starts).map(|n| n.note).collect()
}

impl Default for Practice {
    fn default() -> Self {
        let mut clip = MidiClip::new(0, String::new());
        for (note, start_beat) in [(62, 0.0), (64, 4.0)] {
            clip.notes.push(MidiNote {
                id: clip.next_note_id,
                note,
                start_beat,
                length_beats: 1.0,
                velocity: clip.default_velocity,
                release_velocity: DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
            clip.next_note_id += 1;
        }
        Self {
            knob: 50.0,
            clip,
            playing: None,
        }
    }
}

/// How long the input's Test records.
const TEST_SECONDS: u64 = 3;

/// The input's Test while it records. Dropping it closes the capture.
pub(crate) struct InputTest {
    capture: Arc<dyn InputCapture>,
    device: String,
    channels: usize,
    begun: bool,
}

impl InputTest {
    fn start(
        backend: &dyn AudioInputBackend,
        input: &InputSource,
        rate: u32,
    ) -> Result<Self, String> {
        let channels = match input.channels {
            1 => InputChannels::Mono(0),
            _ => InputChannels::Stereo(0, 1),
        };
        let pick = InputPick {
            source_id: input.id.clone(),
            source_channels: input.channels,
            channels,
        };
        Ok(Self {
            capture: backend.open(&pick, rate)?,
            device: input.display_name.clone(),
            channels: usize::from(channels.count()),
            begun: false,
        })
    }

    /// Whether the whole recording is in. It begins once the device has given a block: only
    /// then is its frame count known (JACK's first block carries the engine's running count).
    fn poll(&mut self) -> bool {
        let start = self.capture.clock().frames_captured;
        if !self.begun && start > 0 {
            let frames = TEST_SECONDS * u64::from(self.capture.sample_rate());
            self.capture.begin_take(start);
            self.capture.end_take(start + frames);
            self.begun = true;
        }
        self.capture.take_complete()
    }

    /// What it recorded, in stereo. By value: the capture is closed before anything can play,
    /// so the speakers never feed the microphone.
    fn finish(self) -> AudioBuffer {
        let frames = TEST_SECONDS as usize * self.capture.sample_rate() as usize;
        let mut take = vec![0.0; frames * self.channels];
        let popped = self.capture.pop_take(&mut take);
        take.truncate(popped);
        if self.channels == 1 {
            take = take.into_iter().flat_map(|s| [s; 2]).collect();
        }
        AudioBuffer {
            frames: take.len() / 2,
            samples: take,
        }
    }
}

/// What changes while it is open.
struct Now {
    pack: Option<StarterPackView>,
    ended: Option<Ended>,
    catalogue: bool,
    /// An install question or the audio settings lie over it: Escape and clicks are theirs.
    asking: bool,
    layout: KeyboardLayout,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum WelcomeAction {
    Close,
    ShowAtStart(bool),
    /// Download the starter pack, or cancel it.
    Pack,
    FindPlugins,
    OpenSong(PathBuf),
    StartEmpty,
    Test,
    TestInput,
    AudioSettings,
    Play(u8),
}

/// The window's id, and the one the link to the audio settings leaves its place under, for the
/// settings to open there.
const WINDOW: &str = "welcome";
const AUDIO_LINK: &str = "welcome_audio_link";
const PRACTICE_KNOB: &str = "welcome_practice_knob";

fn draw(ctx: &egui::Context, dialog: &mut WelcomeDialog, now: &Now) -> Option<WelcomeAction> {
    // An open dropdown, the practice knob's value box and a drag take Escape themselves; egui
    // has already ended the drag here.
    let quiet = !now.asking
        && !egui::Popup::is_any_open(ctx)
        && !knob_popup_open(ctx, egui::Id::new(PRACTICE_KNOB));
    let pressed = |key| quiet && ctx.input(|i| i.key_pressed(key));
    let escape = ctx.drag_stopped_id().is_none() && pressed(egui::Key::Escape);
    let mut action = escape.then_some(WelcomeAction::Close);
    // Left and Right: the topic before or after. A focused text field moves its cursor.
    let typing = ctx.egui_wants_keyboard_input();
    let arrow = |key| isize::from(!typing && pressed(key));
    let step = arrow(egui::Key::ArrowRight) - arrow(egui::Key::ArrowLeft);
    let margin = egui::Margin {
        left: 26,
        right: 26,
        top: 22,
        bottom: 16,
    };
    modal_window(ctx, egui::Id::new(WINDOW), texts::text("welcome.title"))
        .title_bar(false)
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(margin))
        .show(ctx, |ui| {
            if now.asking {
                // The click beside the settings that closes them does nothing here; no greying.
                ui.visuals_mut().disabled_alpha = 1.0;
                ui.disable();
            }
            ui.set_width(WIDTH);
            ui.spacing_mut().interact_size.y = PILL_HEIGHT;
            ui.spacing_mut().button_padding = egui::vec2(12.0, 4.0);
            // The mock-up's greys, brighter than the DAW chrome's.
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(180);
            ui.visuals_mut().weak_text_color = Some(egui::Color32::from_gray(140));
            let title = heading(ui, texts::text("welcome.title"));
            ui.label(title.size(20.0).line_height(None));
            ui.label(words(ui, texts::text("welcome.intro")));
            ui.add_space(18.0);
            let height = ctx.content_rect().height() - CHROME;
            egui::ScrollArea::vertical()
                .max_height(height)
                // At once, not growing over the window's first frames.
                .min_scrolled_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    panes(ui, dialog, now, &mut action);
                    ui.add_space(8.0);
                    ui.separator();
                    let to = tabs(ui, dialog.topic);
                    let to = to.unwrap_or(dialog.topic.saturating_add_signed(step));
                    dialog.show_topic(to, ui.input(|i| i.time));
                    ui.add_space(8.0);
                    action = topics(ui, dialog, now).or(action.take());
                });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(4.0);
            foot(ui, dialog, &mut action);
        });
    action
}

/// "New here?", the topics' tabs and the arrows to the one before and after, over a line with
/// the accent standing on it under the chosen tab: the topic asked for.
fn tabs(ui: &mut egui::Ui, chosen: usize) -> Option<usize> {
    let mut to = None;
    let mut under = egui::Rangef::NOTHING;
    ui.horizontal(|ui| {
        ui.label(heading(ui, texts::text("welcome.new_here")));
        ui.add_space(24.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        for (i, key) in TOPICS.into_iter().enumerate() {
            let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
            let text = texts::text(key).to_string();
            let galley = ui
                .painter()
                .layout_no_wrap(text, font, egui::Color32::PLACEHOLDER);
            let size = egui::vec2(galley.size().x + 28.0, PILL_HEIGHT);
            let (rect, tab) = ui.allocate_exact_size(size, egui::Sense::click());
            let color = if i == chosen || tab.hovered() {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            let at = rect.center() - galley.size() / 2.0;
            ui.painter().galley(at, galley, color);
            if tab.clicked() {
                to = Some(i);
            }
            if i == chosen {
                under = rect.x_range();
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let before = chosen.wrapping_sub(1);
            for (glyph, i) in [(icons::NEXT, chosen + 1), (icons::PREVIOUS, before)] {
                if glyph_pill(ui, glyph, i < TOPICS.len()).clicked() {
                    to = Some(i);
                }
            }
        });
    });
    let line = ui.separator().rect.center().y;
    let accent = egui::Rect::from_x_y_ranges(under, line - 2.0..=line);
    ui.painter().rect_filled(accent, 0.0, palette().daw_accent);
    to
}

/// The two topics that may be on screen and how far each stands aside: a change slides the one
/// left out as this one slides in; after `IDLE_SECONDS` without input, and then as often, the
/// first goes left and back once, unless a topic was changed or something is asked or recorded.
fn offsets(ui: &egui::Ui, dialog: &mut WelcomeDialog, asking: bool) -> [(usize, f32); 2] {
    let (time, frame, active) = ui.input(|i| (i.time, i.predicted_dt, !i.events.is_empty()));
    dialog
        .slide
        .take_if(|(_, since)| time - *since >= SLIDE_SECONDS);
    if let Some((from, since)) = dialog.slide {
        keep_moving(ui.ctx(), Pace::Motion);
        let done = ease_out(time - since, SLIDE_SECONDS);
        let side = if dialog.topic > from { WIDTH } else { -WIDTH };
        return [(from, -side * done), (dialog.topic, side * (1.0 - done))];
    }
    let mut aside = 0.0;
    if let Some(quiet_since) = dialog.quiet_since {
        let busy = asking || dialog.recording.is_some() || egui::Popup::is_any_open(ui.ctx());
        let reset = active || busy || quiet_since > time; // the latter on the first frame
        let mut since = if reset { time } else { quiet_since };
        let into = time - since - IDLE_SECONDS;
        if (0.0..NUDGE_SECONDS).contains(&into) {
            keep_moving(ui.ctx(), Pace::Motion);
            aside = -NUDGE * ease_out(into.min(NUDGE_SECONDS - into), NUDGE_SECONDS / 2.0);
        } else {
            if into > 0.0 {
                since = time;
            }
            let wait = std::time::Duration::from_secs_f64(since + IDLE_SECONDS - time);
            let wait = repaint_delay_for(wait, frame);
            ui.ctx().request_repaint_after(wait);
        }
        dialog.quiet_since = Some(since);
    }
    [(dialog.topic, aside), (dialog.topic + 1, WIDTH + aside)]
}

/// The chosen topic, in an area as high as the tallest drawn; only a topic at rest takes input.
fn topics(ui: &mut egui::Ui, dialog: &mut WelcomeDialog, now: &Now) -> Option<WelcomeAction> {
    let size = egui::vec2(WIDTH, ui.ctx().content_rect().height());
    let area = egui::Rect::from_min_size(ui.cursor().min, size);
    let clip = area.intersect(ui.clip_rect());
    let mut played = None;
    for (topic, dx) in offsets(ui, dialog, now.asking) {
        if dx.abs() >= WIDTH {
            continue;
        }
        let builder = egui::UiBuilder::new().id_salt(("welcome_topic", topic));
        let mut child = ui.new_child(builder.max_rect(area.translate(egui::vec2(dx, 0.0))));
        child.set_clip_rect(clip);
        if dialog.slide.is_some() || topic != dialog.topic {
            child.visuals_mut().disabled_alpha = 1.0;
            child.disable();
        }
        match topic {
            AROUND => how(&mut child),
            CREATE => practice(&mut child, &mut dialog.practice),
            _ => played = keyboard(&mut child, dialog.keys.sounding(), now.layout),
        }
        dialog.topic_height = dialog.topic_height.max(child.min_rect().height());
    }
    ui.allocate_space(egui::vec2(WIDTH, dialog.topic_height));
    played
}

fn line_height(ui: &egui::Ui) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    ui.fonts_mut(|f| f.row_height(&font)) * LINE_SPACING
}

/// A text for a label, at the screen's line spacing.
fn words(ui: &egui::Ui, text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).line_height(Some(line_height(ui)))
}

/// The same for a text laid out by hand.
fn format(ui: &egui::Ui, color: egui::Color32) -> egui::TextFormat {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    egui::TextFormat {
        line_height: Some(line_height(ui)),
        ..egui::TextFormat::simple(font, color)
    }
}

fn heading(ui: &egui::Ui, text: &str) -> egui::RichText {
    words(ui, text).color(ui.visuals().strong_text_color())
}

/// The two boxes, Get ready and Start, equal in width and height.
fn panes(ui: &mut egui::Ui, dialog: &WelcomeDialog, now: &Now, action: &mut Option<WelcomeAction>) {
    let slots = [(); 2].map(|()| ui.painter().add(egui::Shape::Noop));
    let rects = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let width = (WIDTH - GAP) / 2.0;
            let left = pane(ui, width, texts::text("welcome.get_ready"), |ui| {
                get_ready(ui, dialog, now, action);
            });
            let right = pane(ui, width, texts::text("welcome.start"), |ui| {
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
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(heading(ui, title));
            ui.add_space(2.0);
            add(ui);
        });
        shown.response.rect
    })
    .inner
}

fn button_width(ui: &egui::Ui) -> f32 {
    let choose = dropdown_width_for(ui, [texts::text("welcome.choose")]);
    let widths = BUTTONS.map(|key| pill_width(ui, texts::text(key)));
    widths.into_iter().fold(choose, f32::max)
}

/// A button of the screen's one width, blue when `lit`: whether it was clicked.
fn press(ui: &mut egui::Ui, key: &str, lit: bool, enabled: bool) -> bool {
    let width = Some(button_width(ui));
    let accent = palette().daw_accent;
    pill(ui, texts::text(key), width, lit, accent, enabled).clicked()
}

/// Get ready: playback, recording, the starter pack once published, the plugin catalogue.
fn get_ready(
    ui: &mut egui::Ui,
    dialog: &WelcomeDialog,
    now: &Now,
    action: &mut Option<WelcomeAction>,
) {
    let line = match &dialog.sound {
        Some(device) => texts::fill("welcome.sound_goes_to", &[("device", device)]),
        None => texts::text("welcome.no_sound").to_string(),
    };
    let bottom = row(ui, texts::text("welcome.playback"), &line, |ui| {
        if dialog.sound.is_some() && press(ui, "welcome.test", false, true) {
            *action = Some(WelcomeAction::Test);
        }
    });
    // Up into the row's spare height, right under its line.
    ui.add_space(bottom - ui.cursor().top());
    if audio_link(ui) {
        *action = Some(WelcomeAction::AudioSettings);
    }
    ui.separator();
    let line = match &dialog.input {
        Some(input) => texts::fill("welcome.records_from", &[("device", &input.display_name)]),
        None => texts::text("welcome.no_input").to_string(),
    };
    row(ui, texts::text("welcome.recording"), &line, |ui| {
        let test = match dialog.recording {
            Some(_) => "welcome.testing_input",
            None => "welcome.test",
        };
        if dialog.input.is_some() && press(ui, test, false, true) {
            *action = Some(WelcomeAction::TestInput);
        }
    });
    if let Some(pack) = now.pack {
        samples(ui, pack, now.ended.as_ref(), action);
    }
    if now.catalogue {
        ui.separator();
        let (name, about) = ("welcome.plugins", "welcome.plugins_about");
        row(ui, texts::text(name), texts::text(about), |ui| {
            if press(ui, "welcome.find", false, true) {
                *action = Some(WelcomeAction::FindPlugins);
            }
        });
    }
}

/// "No sound? Check audio settings first.", the middle a link: whether it was clicked.
fn audio_link(ui: &mut egui::Ui) -> bool {
    let sentence = texts::text("welcome.check_audio");
    let (before, after) = sentence.split_once("{link}").unwrap_or((sentence, ""));
    // Not `horizontal`: that is as tall as a pill.
    let line = egui::Layout::left_to_right(egui::Align::Min);
    let size = egui::vec2(ui.available_width(), 0.0);
    let shown = ui.allocate_ui_with_layout(size, line, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(words(ui, before).weak());
        let link = ui.link(words(ui, texts::text("welcome.audio_settings")));
        ui.label(words(ui, after).weak());
        link
    });
    let link = shown.inner;
    ui.data_mut(|d| d.insert_temp(egui::Id::new(AUDIO_LINK), link.rect));
    link.clicked()
}

/// The starter pack's row: its line and one button follow the download. None once it is there.
fn samples(
    ui: &mut egui::Ui,
    pack: StarterPackView,
    ended: Option<&Ended>,
    action: &mut Option<WelcomeAction>,
) {
    let download = Some("welcome.download");
    let (about, button) = match pack {
        StarterPackView::Idle { size } => {
            let size = megabytes(size);
            match ended {
                None => (
                    texts::fill("welcome.samples_about", &[("size", &size)]),
                    download,
                ),
                Some(Ended::Failed(why)) => (why.clone(), download),
                Some(Ended::Stopped(done)) => (
                    texts::fill(
                        "welcome.stopped",
                        &[("done", &megabytes(*done)), ("size", &size)],
                    ),
                    Some("welcome.go_on"),
                ),
            }
        }
        StarterPackView::Downloading { done, size } => (
            texts::fill(
                "welcome.downloading",
                &[("done", &megabytes(done)), ("size", &megabytes(size))],
            ),
            Some("starter_pack.cancel"),
        ),
        StarterPackView::Unpacking => (texts::text("starter_pack.unpacking").into(), None),
        StarterPackView::Listed => return,
    };
    ui.separator();
    row(ui, texts::text("welcome.samples"), &about, |ui| {
        let Some(key) = button else {
            return;
        };
        // Getting the pack is the blue one; Cancel is not.
        let lit = matches!(key, "welcome.download" | "welcome.go_on");
        if press(ui, key, lit, true) {
            *action = Some(WelcomeAction::Pack);
        }
    });
}

/// Start: the demo song, the templates, an empty song. A button with no file is inactive.
fn start(ui: &mut egui::Ui, dialog: &WelcomeDialog, action: &mut Option<WelcomeAction>) {
    let (name, about) = ("welcome.demo", "welcome.demo_about");
    row(ui, texts::text(name), texts::text(about), |ui| {
        let there = dialog.demo.is_some();
        if press(ui, "welcome.open_demo", there, there) {
            *action = dialog.demo.clone().map(WelcomeAction::OpenSong);
        }
    });
    ui.separator();
    let (name, about) = ("welcome.template", "welcome.template_about");
    row(ui, texts::text(name), texts::text(about), |ui| {
        let empty = dialog.templates.is_empty();
        let state = WidgetState::active_if(!empty);
        widget_state_scope(ui, state, |ui| {
            // The dropdown's label does not take the scope's colour by itself.
            let grey = empty.then(|| ui.visuals().weak_text_color());
            let choose = DropdownOpts::new(texts::text("welcome.choose"))
                .color(grey)
                .width(button_width(ui));
            dropdown(ui, "welcome_template", choose, |ui| {
                for song in &dialog.templates {
                    if ui.selectable_label(false, song_name(song)).clicked() {
                        *action = Some(WelcomeAction::OpenSong(song.clone()));
                    }
                }
            });
        });
    });
    ui.separator();
    let (name, about) = ("welcome.empty", "welcome.empty_about");
    row(ui, texts::text(name), texts::text(about), |ui| {
        if press(ui, "welcome.start_empty", false, true) {
            *action = Some(WelcomeAction::StartEmpty);
        }
    });
}

/// A shipped song is shown by its file name.
fn song_name(song: &Path) -> String {
    let stem = song.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// One row of a box: a name, a weak line under it (two lines at most, the rest on hover)
/// and a button at the right. Gives the bottom of its text. Every row is as high as its three
/// lines, so one that changes stays put.
fn row(ui: &mut egui::Ui, name: &str, about: &str, button: impl FnOnce(&mut egui::Ui)) -> f32 {
    // A laid-out line is rounded the same way.
    let height = 3.0 * line_height(ui).round_to_pixels(ui.pixels_per_point());
    let size = egui::vec2(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    button(&mut ui);
    ui.add_space(4.0);
    let width = ui.available_width();
    let visuals = ui.visuals();
    let (strong, weak) = (visuals.strong_text_color(), visuals.weak_text_color());
    let galley = |text: &str, color: egui::Color32, rows: usize| {
        let mut job = egui::text::LayoutJob::single_section(text.to_string(), format(&ui, color));
        job.wrap.max_width = width;
        job.wrap.max_rows = rows;
        ui.painter().layout_job(job)
    };
    let name = galley(name, strong, 1);
    let line = galley(about, weak, 2);
    let (name_height, line_height, elided) = (name.size().y, line.size().y, line.elided);
    // The whole height, so the name sits at the top however many lines follow.
    let size = egui::vec2(width, height);
    let (text, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().galley(text.min, name, strong);
    ui.painter()
        .galley(text.min + egui::vec2(0.0, name_height), line, weak);
    if elided {
        response.on_hover_text(about);
    }
    text.top() + name_height + line_height
}

/// The map of the window beside the six steps, three to a column; the step under the pointer
/// lights its area.
fn how(ui: &mut egui::Ui) {
    let column = (WIDTH - MAP_WIDTH - GAP - STEP_GAP) / 2.0;
    let visuals = ui.visuals();
    let (strong, normal) = (visuals.strong_text_color(), visuals.text_color());
    let steps = STEPS.map(|key| {
        let text = texts::text(key);
        let (first, rest) = text.split_at(text.find(' ').unwrap_or(text.len()));
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = column - NUMBER_ROOM;
        for (part, color) in [(first, strong), (rest, normal)] {
            job.append(part, 0.0, format(ui, color));
        }
        ui.painter().layout_job(job)
    });
    let rows = [0, 1, 2].map(|i| steps[i].size().y.max(steps[i + 3].size().y) + STEP_ROW_GAP);
    let height = rows.iter().sum::<f32>() - STEP_ROW_GAP;
    let size = egui::vec2(WIDTH, MAP_HEIGHT.max(height));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let top = rect.center().y - height / 2.0;
    let mut lit = 0;
    for (i, galley) in steps.into_iter().enumerate() {
        let x = rect.left() + MAP_WIDTH + GAP + (i / 3) as f32 * (column + STEP_GAP);
        let y = top + rows[..i % 3].iter().sum::<f32>();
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
    let frame = egui::Rect::from_min_size(origin, egui::vec2(MAP_WIDTH, MAP_HEIGHT));
    let edge = egui::Stroke::new(1.0_f32, egui::Color32::from_gray(74));
    let inside = egui::StrokeKind::Inside;
    painter.rect(frame, 3.0, visuals.extreme_bg_color, edge, inside);
    painter.hline(frame.x_range(), origin.y + 14.0, tile.bg_stroke);
    // (step, x, y, width, height, name, the number's height)
    for (step, x, y, width, height, name, number_y) in [
        (1, 4.0, 18.0, 48.0, 128.0, "welcome.map.browser", 78.0),
        // Tracks: its two parts touch.
        (2, 56.0, 18.0, 48.0, 84.0, "welcome.map.tracks", 56.0),
        (3, 104.0, 18.0, 124.0, 84.0, "welcome.map.clips", 56.0),
        (4, 56.0, 106.0, 172.0, 40.0, "welcome.map.effects", 119.0),
        (5, 232.0, 18.0, 40.0, 84.0, "welcome.map.mixer", 56.0),
        (6, 232.0, 106.0, 40.0, 40.0, "welcome.map.master", 121.0),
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

/// The notes the letter keys play on a piano, beside what they do; a held one lights. A press on
/// a drawn key plays it too.
fn keyboard(ui: &mut egui::Ui, sounding: u128, layout: KeyboardLayout) -> Option<WelcomeAction> {
    let ends = |(low, high): (u8, u8), (_, note)| (low.min(note), high.max(note));
    let (low, high) = played_keys(layout).fold((127, 0), ends);
    // The strip starts and ends on a white key.
    let low = low - u8::from(key_colours(low).black);
    let high = high + u8::from(key_colours(high).black);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.vertical(|ui| {
            ui.set_width(MAP_WIDTH);
            let title = texts::text("welcome.keyboard");
            ui.label(heading(ui, title));
            // "D minor": the picker's names, without the mode's in brackets.
            let root = pitch_class_name_in_key(layout.root, layout.note_key());
            let scale = layout.scale.name().split(" (").next().unwrap_or_default();
            let key = format!("{root} {}", scale.to_lowercase());
            let about = texts::fill("welcome.keyboard_about", &[("key", &key)]);
            ui.label(words(ui, about));
        });
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        let piano = piano_strip_hinted(
            ui,
            egui::Id::new("welcome_piano"),
            WIDTH - MAP_WIDTH - GAP,
            PIANO_HEIGHT,
            low..=high,
            None,
            false,
            &|_| None,
            sounding,
            CLICK_PLAYS,
            // No letters: on another keyboard layout the keycaps differ.
            KeyLabels::Blank,
        );
        piano.held.filter(|_| pressed).map(WelcomeAction::Play)
    })
    .inner
}

/// A knob and a few notes to try the mouse on, each with how it works.
fn practice(ui: &mut egui::Ui, practice: &mut Practice) {
    let scheme = crate::controls::current();
    let delete = capitalized(&scheme.describe(Intention::DeleteItem));
    let left = ui.cursor().min;
    // The notes first: the knob is then laid level with their grid.
    let row = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(MAP_WIDTH + GAP);
        let notes = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = PRACTICE_AIR;
            let size = egui::vec2(WIDTH - MAP_WIDTH - GAP, PRACTICE_HEIGHT);
            ui.set_width(size.x);
            let text = texts::fill(
                "welcome.practice_notes_and_clips",
                &[
                    ("copy", &scheme.copy().label()),
                    ("grid", &scheme.grid().label()),
                    ("delete", &delete),
                ],
            );
            ui.label(words(ui, text));
            let playhead = practice
                .playing
                .map(|(_, beat)| beat as f32 % PRACTICE_BEATS);
            let top = ui.cursor().top();
            draw_practice_grid(ui, &mut practice.clip, PRACTICE_TOP, size, playhead);
            ui.label(words(ui, texts::text("welcome.practice_space")));
            top
        });
        notes.inner
    });
    let rect = egui::Rect::from_min_size(left, egui::vec2(MAP_WIDTH, row.response.rect.height()));
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let fine = scheme.fine_key().label();
    let text = texts::fill("welcome.practice_knob", &[("fine", &fine)]);
    column.label(words(&column, text));
    let level = row.inner + (PRACTICE_HEIGHT - KnobSize::L.px()) / 2.0;
    column.add_space(level - column.cursor().top());
    let percent = KnobFormat::Percent {
        hundred_percent_at: 100.0,
    };
    knob_ui(
        &mut column,
        egui::Id::new(PRACTICE_KNOB),
        &mut practice.knob,
        0.0,
        100.0,
        KnobSize::L,
        50.0,
        percent,
        None,
        Some(palette().daw_accent),
    );
}

/// "Show this when Slimphonic starts" left, Close right.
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
            if press(ui, "welcome.close", false, true) {
                *action = Some(WelcomeAction::Close);
            }
        });
    });
}

/// The Test button's pitch, 440 Hz.
const A4: u8 = 69;

/// Half a second of the Triadic Synth's Saw at full Chaos at `hz`, soft, faded in and out.
fn test_tone(rate: u32, hz: f32) -> AudioBuffer {
    let frames = rate as usize / 2;
    let fade = rate as f32 * 0.02;
    let settings = AnalogSettings::new(1.0, f64::from(rate));
    // One fixed copy: a note sounds the same each time.
    let mut saw = AnalogOsc::start(0);
    let step = f64::from(hz) / f64::from(rate);
    let mut phase = 0.0;
    let samples = (0..frames)
        .flat_map(|i| {
            // The Saw reaches about 1.2: a peak of 0.2.
            let gain = 0.165 * (i.min(frames - 1 - i) as f32 / fade).min(1.0);
            let (left, right) = saw.sample(BasicWave::Saw, phase, step, &settings, 0.0);
            phase += step * saw.rate();
            [gain * left, gain * right]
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
            input: self.input_backend().default_source(),
            recording: None,
            pack_arrived: false,
            keys: HeldKeys::default(),
            practice: Practice::default(),
            topic: AROUND,
            slide: None,
            topic_height: 0.0,
            quiet_since: Some(f64::MAX),
        });
    }

    /// Silent while the input's Test records: the speakers would feed the microphone.
    fn play_test_tone(&mut self, note: u8) {
        let dialog = self.dialogs.welcome.as_ref();
        if dialog.is_some_and(|d| d.recording.is_some()) {
            return;
        }
        // One still decoding would replace the tone.
        self.stop_sample_preview();
        if let Some(audio) = &self.audio {
            let hz = pitch_detect::note_hz(i32::from(note));
            audio.preview_play(Arc::new(test_tone(audio.sample_rate, hz)));
        }
    }

    fn refresh_sound(&mut self) {
        let sound = self.sound_name();
        if let Some(dialog) = &mut self.dialogs.welcome {
            dialog.sound = sound;
        }
    }

    /// Once a frame while the screen is open: the letter keys play the piano, Space starts and
    /// stops the practice notes, each only on the topic that shows it. The main window's own
    /// keys rest under a modal, so no track hears them.
    fn play_welcome_keys(&mut self, ctx: &egui::Context, asking: bool) {
        let layout = self.keyboard_layout();
        let Some(dialog) = &mut self.dialogs.welcome else {
            return;
        };
        let mut feed = KeyboardFeed::default();
        feed.feed(ctx, true, ctx.input(|i| i.focused));
        if !feed.eligible {
            dialog.keys.release_all();
        }
        let mut play = None;
        let topic = dialog.slide.is_none().then_some(dialog.topic);
        for fed in &feed.events {
            if !fed.pressed {
                dialog.keys.release(fed.key, feed.time);
            } else if !fed.repeat && !fed.chord {
                if fed.key == egui::Key::Space && !asking && topic == Some(CREATE) {
                    let playing = &mut dialog.practice.playing;
                    *playing = playing.is_none().then_some((feed.time, 0.0));
                }
                if topic == Some(NOTES) {
                    let note = note_for_physical_key(fed.key, layout);
                    if let KeyPress::Start(note) = dialog.keys.press(fed.key, note) {
                        play = Some(note);
                    }
                }
            }
        }
        dialog.keys.due_offs(feed.time);
        play.into_iter().for_each(|note| self.play_test_tone(note));
    }

    /// Once a frame: the practice notes the playhead reached, at the song's tempo, sound.
    fn play_practice(&mut self, ctx: &egui::Context) {
        let practice = self.dialogs.welcome.as_mut().map(|d| &mut d.practice);
        let Some((practice, (since, from))) = practice.and_then(|p| p.playing.map(|at| (p, at)))
        else {
            return;
        };
        let passed = ctx.input(|i| i.time) - since;
        let beat = beat_at_seconds(passed, f64::from(self.tempo_bpm));
        practice.playing = Some((since, beat));
        let started = notes_started(&practice.clip.notes, from, beat);
        keep_moving(ctx, Pace::Motion);
        started.into_iter().for_each(|n| self.play_test_tone(n));
    }

    /// Either Test: it ends a running recording, or else starts its own test. The open blocks
    /// this one frame.
    fn press_welcome_test(&mut self, input: bool) {
        self.stop_sample_preview();
        let running = |dialog: &mut WelcomeDialog| dialog.recording.take().is_some();
        if self.dialogs.welcome.as_mut().is_some_and(running) {
            return;
        }
        if !input {
            self.play_test_tone(A4);
            return self.refresh_sound();
        }
        let backend = self.input_backend();
        let Some(dialog) = &mut self.dialogs.welcome else {
            return;
        };
        if let Some(source) = &dialog.input {
            let rate = self.audio.as_ref().map_or(48_000, |a| a.sample_rate);
            match InputTest::start(&*backend, source, rate) {
                Ok(test) => dialog.recording = Some(test),
                Err(e) => {
                    self.status.error(connect_error(&source.display_name, &e));
                    dialog.input = backend.default_source();
                }
            }
        }
    }

    /// Once a frame while the screen is open: a full recording plays back once.
    fn poll_input_test(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialogs.welcome else {
            return;
        };
        let Some(mut test) = dialog.recording.take() else {
            return;
        };
        let complete = test.poll();
        if !complete && test.capture.is_alive() {
            dialog.recording = Some(test);
            keep_moving(ctx, Pace::Live);
            return;
        }
        let device = test.device.clone();
        let heard = test.finish();
        if !complete {
            self.status.error(connect_error(&device, CONNECTION_LOST));
        } else if heard.samples.iter().all(|&s| s == 0.0) {
            self.status.warn(silence_text(&device));
        } else if let Some(audio) = &self.audio {
            audio.preview_play(Arc::new(heard));
        }
        let input = self.input_backend().default_source();
        if let Some(dialog) = &mut self.dialogs.welcome {
            dialog.input = input;
        }
    }

    fn sound_name(&self) -> Option<String> {
        let audio = self.audio.as_ref().filter(|a| a.has_stream())?;
        audio.output_sound_name()
    }

    /// Once a frame, before the install question: that one reads Escape without taking it.
    pub(crate) fn draw_welcome(&mut self, ctx: &egui::Context) {
        self.poll_input_test(ctx);
        let now = Now {
            pack: self.starter_pack_view(),
            ended: self.starter_pack.ended.clone(),
            catalogue: crate::web_catalog::available_here(),
            asking: self.web_tab.pending_download.is_some()
                || self.dialogs.audio_settings_popup_open,
            layout: self.keyboard_layout(),
        };
        self.play_welcome_keys(ctx, now.asking);
        self.play_practice(ctx);
        let Some(dialog) = &mut self.dialogs.welcome else {
            return;
        };
        let action = draw(ctx, dialog, &now);
        // Any button ends the loop.
        if !matches!(action, None | Some(WelcomeAction::ShowAtStart(_))) {
            dialog.practice.playing = None;
        }
        // Before the action, so a click outside the settings closes them whatever it does.
        self.draw_audio_over_welcome(ctx);
        if let Some(action) = action {
            self.apply_welcome(action);
        }
    }

    /// The Audio settings, opened by the link, under it and over the screen.
    fn draw_audio_over_welcome(&mut self, ctx: &egui::Context) {
        if !self.dialogs.audio_settings_popup_open {
            return;
        }
        let id = egui::Id::new(AUDIO_LINK);
        let link = ctx.data(|d| d.get_temp(id)).unwrap_or(egui::Rect::ZERO);
        let mut ui = egui::Ui::new(ctx.clone(), id, egui::UiBuilder::new());
        let anchor = ui.interact(link, id.with("anchor"), egui::Sense::hover());
        self.draw_audio_settings_dialog(&mut ui, &anchor);
        // A press on the screen raises its window; the settings stay above it.
        let layer = |name: &str| egui::LayerId::new(DIALOG_ORDER, egui::Id::new(name));
        ctx.set_sublayer(layer(WINDOW), layer(AUDIO_SETTINGS_POPUP));
        if !self.dialogs.audio_settings_popup_open {
            // Another output, or a first one: the line and its Test follow.
            self.refresh_sound();
        }
    }

    fn apply_welcome(&mut self, action: WelcomeAction) {
        // These leave the dialog open (Manage plugins is a window of its own, over it);
        // anything else closes it first, so it never stacks with a dialog it causes.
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
            WelcomeAction::FindPlugins => return self.open_plugin_manager(),
            WelcomeAction::Test => return self.press_welcome_test(false),
            WelcomeAction::TestInput => return self.press_welcome_test(true),
            WelcomeAction::Play(note) => return self.play_test_tone(note),
            WelcomeAction::AudioSettings => {
                self.dialogs.audio_settings_popup_open = true;
                self.dialogs.audio_output_text = None;
                return;
            }
            _ => {}
        }
        let closed = self.dialogs.welcome.take();
        match action {
            WelcomeAction::Close if closed.is_some_and(|d| d.pack_arrived) => {
                self.press_starter_pack();
            }
            WelcomeAction::OpenSong(song) => self.request_open_project(song),
            WelcomeAction::StartEmpty => self.file_new(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
