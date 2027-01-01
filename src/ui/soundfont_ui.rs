//! The Slim SoundFont Player's panel: the preset bar with a picker over the SoundFonts on disk,
//! the file's own knobs beside the five the player adds, its key switches and a keyboard.
//! What it shows comes from the plugin's parameters and `com.slimphonic.soundfont`; a pick
//! loads through `soundfont::load` as one undo step of the window.
//!
//! A read-only view in: `soundfont_view` reads it, `draw_view` paints it and returns the key
//! its switches or strip hold.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::file_browser::{queue_sample_library_edits, read_sound_font, FileTest};
use super::library_dialog::LibraryEdit;
use super::panel_probe::{probe_controls_from, PerScale};
use super::preset_picker::{BarStatus, Details, Libraries, More, PickerSource, Place};
use super::preset_ui::{
    library_places, own_places, popup_size, preset_bar, sample_libraries, show_loaded,
    sound_font_test, BarSnapshot, PresetHost, PresetTarget, BAR_WIDTH,
};
use super::widgets::{
    button_pill, knob_column, knob_control_ui, playable_strip, text_width, titled_pane,
    top_row_gap, CalloutKind, KnobFormat, KnobSize, KNOB_SPACING, PANEL_ROW_GAP, PANE_LEFT_MARGIN,
    PANE_RIGHT_MARGIN, PILL_HEIGHT, POPUP_GAP, TOP_ROW_GAP,
};
use crate::app_online_libraries::format_size;
use crate::effects::{self, find_control};
use crate::file_kind::{is_sound_font, sf2_preset, sound_font_file};
use crate::soundfont::{self, SoundfontInfo, CC_IDS};
use crate::texts;
use crate::InstrumentHandle;

/// The knobs the player adds to every file, by the plugin's parameter names, with their hovers.
const SHAPE: [(&str, &str); 5] = [
    ("Attack", "soundfont.attack"),
    ("Release", "soundfont.release"),
    ("Tone", "soundfont.tone"),
    ("Tune", "soundfont.tune"),
    ("Level", "soundfont.level"),
];
/// Knobs on the face before the fold.
const FACE_KNOBS: usize = 8;
const KNOB_ROW: usize = 4;
/// Key switch pills in view; more scroll.
const SWITCHES_SHOWN: usize = 8;
const SWITCH_CHARS: usize = 9;
const SCROLLBAR_HEIGHT: f32 = 8.0;
/// Missing sounds the (i) mark names.
const MISSING_SHOWN: usize = 10;

/// What the panel shows.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct SoundfontView {
    /// The instrument's name; `None` with no SoundFont.
    pub(crate) title: Option<String>,
    /// The file's own knobs: the control's place, its name in the file and its controller.
    pub(crate) knobs: Vec<(usize, String, u32)>,
    pub(crate) switches: Vec<(u8, String)>,
    pub(crate) switch: Option<u8>,
    /// The keys that sound.
    pub(crate) keys: u128,
    pub(crate) sounding: u128,
}

fn file_name(path: &Path) -> Option<String> {
    let name = path.file_stem()?;
    Some(name.to_string_lossy().into_owned())
}

pub(crate) fn soundfont_view(
    controls: &[effects::EffectControl],
    info: &SoundfontInfo,
) -> SoundfontView {
    let knobs = controls.iter().enumerate().filter_map(|(at, control)| {
        let cc = control.stable_id.filter(|id| CC_IDS.contains(id))? - CC_IDS.start;
        if control.flags().hidden() {
            return None;
        }
        let name = control.name();
        let label = name.rsplit_once(" (CC ").map_or(&*name, |(label, _)| label);
        Some((at, label.to_string(), cc))
    });
    SoundfontView {
        title: file_name(&info.path),
        knobs: knobs.collect(),
        switches: info.switches.clone(),
        switch: info.switch,
        keys: u128::from(info.keys[0]) | u128::from(info.keys[1]) << 64,
        sounding: 0,
    }
}

/// How the five added knobs read, for `panel_knob_formats` and the knobs themselves.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    // Attack and Release are stored as the power of ten of the factor on the file's times.
    let times = KnobFormat::Mapped {
        show: |v| {
            if v == 0.0 {
                "as file".to_string()
            } else {
                format!("x {:.2}", 10f32.powf(v))
            }
        },
        number: |v| format!("{:.2}", 10f32.powf(v)),
        from_number: |factor| factor.max(0.1).log10(),
    };
    Some(match name {
        "Attack" | "Release" => times,
        // The cutoff is 200 Hz at 0 and 20 kHz, open, at 1.
        "Tone" => KnobFormat::Mapped {
            show: |v| {
                if v >= 1.0 {
                    "open".to_string()
                } else {
                    format!("{:.0} Hz", 200.0 * 100f32.powf(v))
                }
            },
            number: |v| format!("{:.0}", 200.0 * 100f32.powf(v)),
            from_number: |hz| (hz.max(200.0) / 200.0).log10() / 2.0,
        },
        "Tune" => KnobFormat::Raw {
            decimals: 0,
            suffix: " ct",
        },
        "Level" => KnobFormat::Raw {
            decimals: 1,
            suffix: " dB",
        },
        _ => return None,
    })
}

fn pane_width(columns: usize, column: f32) -> f32 {
    columns as f32 * (column + KNOB_SPACING) - KNOB_SPACING + PANE_LEFT_MARGIN + PANE_RIGHT_MARGIN
}

/// What a Shape knob needs: its own width, or its name's where that is wider.
fn shape_column(ui: &egui::Ui) -> f32 {
    let names = SHAPE.map(|(name, _)| text_width(ui, name, egui::TextStyle::Body));
    names.into_iter().fold(KnobSize::L.px(), f32::max).ceil()
}

/// The file's knobs get the width Shape leaves: the pane's, and each column's.
fn file_pane(ui: &egui::Ui) -> (f32, f32) {
    let width = BAR_WIDTH - PANEL_ROW_GAP - pane_width(SHAPE.len(), shape_column(ui));
    let gaps = (KNOB_ROW - 1) as f32 * KNOB_SPACING;
    let column = (width - PANE_LEFT_MARGIN - PANE_RIGHT_MARGIN - gaps) / KNOB_ROW as f32;
    (width, column.floor())
}

/// A column of a pane: its label, cut to the column, over the knob.
fn labelled_knob(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    id: egui::Id,
    control: &effects::EffectControl,
    format: KnobFormat,
) -> egui::Response {
    knob_column(ui, "", width, |ui| {
        ui.add(egui::Label::new(label).truncate());
        knob_control_ui(ui, id, control, KnobSize::L, format)
    })
}

fn file_knobs(
    ui: &mut egui::Ui,
    view: &SoundfontView,
    controls: &[effects::EffectControl],
    column: f32,
    salt: usize,
) {
    let fold_id = egui::Id::new((salt, "soundfont_more"));
    let mut open: bool = ui.memory(|m| m.data.get_temp(fold_id)).unwrap_or(false);
    let shown = if open { view.knobs.len() } else { FACE_KNOBS };
    for row in view.knobs[..shown.min(view.knobs.len())].chunks(KNOB_ROW) {
        ui.horizontal(|ui| {
            for (at, label, cc) in row {
                let control = &controls[*at];
                let id = egui::Id::new((salt, "soundfont_cc", cc));
                let format = KnobFormat::Percent {
                    hundred_percent_at: 1.0,
                };
                labelled_knob(ui, label, column, id, control, format)
                    .on_hover_text(&*control.name()); // not a text: the parameter's name
            }
        });
    }
    if view.knobs.len() > FACE_KNOBS {
        let count = view.knobs.len() - FACE_KNOBS;
        let more = texts::fill("soundfont.more", &[("count", &count)]);
        if button_pill(ui, &more, open, ui.available_width()).clicked() {
            open = !open;
            ui.memory_mut(|m| m.data.insert_temp(fold_id, open));
        }
    }
}

fn shape_knobs(ui: &mut egui::Ui, controls: &[effects::EffectControl], salt: usize) {
    let column = shape_column(ui);
    ui.horizontal(|ui| {
        for (name, hover) in SHAPE {
            let (Some(control), Some(format)) =
                (find_control(controls, name), tapered_knob_format(name))
            else {
                continue;
            };
            let id = egui::Id::new((salt, "soundfont", name));
            labelled_knob(ui, name, column, id, control, format).on_hover_text(texts::text(hover));
        }
    });
}

/// The row of key switches; the key of the pill the mouse holds.
fn switch_row(ui: &mut egui::Ui, view: &SoundfontView, salt: usize) -> Option<u8> {
    let count = view.switches.len();
    if count == 0 {
        return None;
    }
    let scroll_id = egui::Id::new((salt, "soundfont_switches"));
    let mut scroll: f32 = ui.memory(|m| m.data.get_temp(scroll_id)).unwrap_or(0.0);
    let shown = count.min(SWITCHES_SHOWN);
    let first = (scroll.round() as usize).min(count - shown);
    let width = (BAR_WIDTH - (SWITCHES_SHOWN - 1) as f32 * PANEL_ROW_GAP) / SWITCHES_SHOWN as f32;
    let mut held = None;
    ui.horizontal(|ui| {
        for (key, label) in &view.switches[first..first + shown] {
            let note = crate::midi_clip::note_name_in_key(*key, None);
            let name = if label.is_empty() { &note } else { label };
            let text = crate::truncate_label(name, SWITCH_CHARS);
            let pill = button_pill(ui, &text, view.switch == Some(*key), width);
            if pill.is_pointer_button_down_on() {
                held = Some(*key);
            }
            pill.on_hover_text(format!("{name} ({note})")); // not a text: the switch's name and key
        }
    });
    if count > SWITCHES_SHOWN {
        let size = egui::vec2(BAR_WIDTH, SCROLLBAR_HEIGHT);
        let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
        let (total, visible) = (count as f32, SWITCHES_SHOWN as f32);
        super::timeline::draw_span_scrollbar(ui, scroll_id, rect, total, visible, &mut scroll);
        ui.memory_mut(|m| m.data.insert_temp(scroll_id, scroll));
    }
    held
}

/// Paints `view`; returns the key a switch pill or the strip holds.
pub(crate) fn draw_view(
    ui: &mut egui::Ui,
    view: &SoundfontView,
    controls: &[effects::EffectControl],
    salt: usize,
) -> Option<u8> {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    ui.set_width(BAR_WIDTH);
    let Some(title) = &view.title else {
        ui.label(texts::text("soundfont.empty"));
        return None;
    };
    ui.horizontal_top(|ui| {
        let mut height = 0.0;
        let mut rest = BAR_WIDTH;
        if !view.knobs.is_empty() {
            let (width, column) = file_pane(ui);
            let title = crate::truncate_label(title, 28);
            let (rect, ()) = titled_pane(ui, &title, 0.0, Some(width), |ui| {
                file_knobs(ui, view, controls, column, salt)
            });
            height = rect.height();
            rest -= width + PANEL_ROW_GAP;
        }
        titled_pane(
            ui,
            texts::text("soundfont.shape"),
            height,
            Some(rest),
            |ui| shape_knobs(ui, controls, salt),
        );
    });
    let held = switch_row(ui, view, salt);
    let accent = ui.visuals().selection.bg_fill;
    let tint = |key: u8| {
        if view.switch == Some(key) {
            Some((accent, 1.0))
        } else {
            let switch = view.switches.iter().any(|(of, _)| *of == key);
            switch.then(|| (switch_shade(accent), 1.0))
        }
    };
    let strip = playable_strip(
        ui,
        egui::Id::new((salt, "keys")),
        BAR_WIDTH,
        view.keys,
        view.sounding,
        &tint,
    );
    held.or(strip)
}

/// What the player's bar hands the picker: its own saved versions and the SoundFonts of the
/// sample libraries and downloads. A picked SoundFont is loaded.
pub(crate) struct SoundfontSource<'a> {
    pub(crate) target: PresetTarget<'a>,
    pub(crate) track: &'a crate::audio::TrackHandle,
    pub(crate) info: Arc<SoundfontInfo>,
}

/// A key switch's shade of the accent: opaque, as it covers a black key too.
fn switch_shade(accent: egui::Color32) -> egui::Color32 {
    egui::Color32::BLACK.lerp_to_gamma(accent, 0.35)
}

/// The last pick, until its load is in: its name, and what the bar showed before it.
#[derive(Clone)]
struct Picked {
    name: String,
    before: Option<BarSnapshot>,
}

fn picked_id(track: &crate::audio::TrackHandle) -> egui::Id {
    egui::Id::new(("soundfont_picked", std::ptr::from_ref(track) as usize))
}

/// The licence and maker the `source.json` beside `path` states.
fn credit(path: &Path) -> [Option<String>; 2] {
    use std::io::Read;
    let file = sound_font_file(path)
        .parent()
        .map(|dir| dir.join("source.json"));
    let mut text = String::new();
    let read = file.and_then(|file| std::fs::File::open(file).ok());
    // Foreign text: only its first part, and only two strings of it.
    if let Some(file) = read {
        let _ = file.take(1 << 16).read_to_string(&mut text);
    }
    let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    ["licence", "maker"].map(|key| json[key].as_str().map(str::to_string))
}

/// "33.0 MB · CC0"; for a preset of an `.sf2` the file's name first.
fn size_line(path: &Path) -> String {
    let file = sf2_preset(path).and_then(|(file, _)| file_name(file));
    let size = read_sound_font(path)
        .ok()
        .map(|font| format_size(font.size));
    let [licence, _] = credit(path);
    let parts: Vec<String> = file.into_iter().chain(size).chain(licence).collect();
    parts.join(" · ")
}

fn missing_line(count: usize) -> String {
    match count {
        1 => texts::text("soundfont.missing_one").to_string(),
        _ => texts::fill("soundfont.missing", &[("count", &count)]),
    }
}

/// The opcodes not played, each with how many regions use it.
pub(crate) fn not_played_line<N: std::fmt::Display>(
    unsupported: impl IntoIterator<Item = (impl std::fmt::Display, N)>,
) -> String {
    let names: Vec<String> = unsupported
        .into_iter()
        .map(|(name, regions)| format!("{name} ({regions})"))
        .collect();
    let names = names.join(", ");
    texts::fill("soundfont.not_played", &[("names", &names)])
}

/// What the (i) mark says of the loaded file.
fn about(info: &SoundfontInfo) -> String {
    let size = format_size(info.memory);
    let mut lines = vec![
        file_name(&info.path).unwrap_or_default(),
        texts::fill("soundfont.memory", &[("size", &size)]),
    ];
    if info.unsupported.is_empty() {
        lines.push(texts::text("soundfont.all_supported").to_string());
    } else {
        let unsupported = info.unsupported.iter().map(|(name, n)| (name, n));
        lines.push(not_played_line(unsupported));
    }
    if !info.missing.is_empty() {
        lines.push(missing_line(info.missing.len()));
        lines.extend(info.missing.iter().take(MISSING_SHOWN).cloned());
        let more = info.missing.len().saturating_sub(MISSING_SHOWN);
        if more > 0 {
            lines.push(texts::fill("soundfont.missing_more", &[("count", &more)]));
        }
    }
    if !info.unnamed.is_empty() {
        let numbers: Vec<String> = info.unnamed.iter().map(|cc| format!("CC {cc}")).collect();
        let numbers = numbers.join(", ");
        lines.push(texts::fill("soundfont.unnamed", &[("numbers", &numbers)]));
    }
    lines.join("\n")
}

impl SoundfontSource<'_> {
    /// The loaded file's size and licence, read once per file.
    fn cached_size_line(&self, ui: &egui::Ui) -> String {
        let id = egui::Id::new(("soundfont_size", std::ptr::from_ref(self.track) as usize));
        let path = &self.info.path;
        let kept: Option<(PathBuf, String)> = ui.memory(|m| m.data.get_temp(id));
        if let Some((_, line)) = kept.filter(|(of, _)| of == path) {
            return line;
        }
        // An empty answer is asked again: the file may have been on its way.
        let line = size_line(path);
        if !line.is_empty() {
            ui.memory_mut(|m| m.data.insert_temp(id, (path.clone(), line.clone())));
        }
        line
    }

    /// Loads a SoundFont as one undo step, after a look that it has something to play.
    fn load_sound_font(&self, ui: &egui::Ui, path: &Path) {
        let Some(host) = self.target.host else {
            return;
        };
        let path = &super::first_preset(path);
        let name = file_name(path).unwrap_or_default();
        let before = host.bar_snapshot();
        let loaded = read_sound_font(path)
            .and_then(|font| font.sound())
            .and_then(|_| soundfont::pick(host, self.track, path));
        if let Err(why) = loaded {
            host.report(not_loaded(&name, &why));
            return;
        }
        let picked = Picked {
            name,
            before: Some(before),
        };
        ui.memory_mut(|m| m.data.insert_temp(picked_id(self.track), picked));
        show_loaded(&self.target, path);
    }

    /// The (i) mark, or after a failed load a warning mark: the failure above the facts of
    /// what still plays. No mark while a load runs.
    fn mark(&self, ui: &egui::Ui) -> Option<(CalloutKind, String)> {
        let info = &self.info;
        let Some(why) = &info.error else {
            let shown = !info.path.as_os_str().is_empty() && info.loading.is_none();
            return shown.then(|| (CalloutKind::Info, about(info)));
        };
        let picked: Option<Picked> = ui.memory(|m| m.data.get_temp(picked_id(self.track)));
        let mut text = picked.map_or_else(|| why.clone(), |p| not_loaded(&p.name, why));
        if info.memory > 0 {
            text = format!("{text}\n{}", about(info));
        }
        Some((CalloutKind::Warning, text))
    }
}

fn not_loaded(file: &str, reason: &str) -> String {
    texts::fill(
        "soundfont.not_loaded",
        &[("file", &file), ("reason", &reason)],
    )
}

impl PickerSource for SoundfontSource<'_> {
    fn target(&self) -> &PresetTarget<'_> {
        &self.target
    }

    fn places(&self, ui: &egui::Ui) -> Vec<Place> {
        let mut places = own_places(self.target.plugin_id);
        places.extend(library_places(ui));
        places
    }

    fn file_test(&self) -> FileTest {
        sound_font_test(&self.target, is_sound_font)
    }

    /// The User folder, which is always listed.
    fn start_dir(&self) -> PathBuf {
        self.target.start_dir()
    }

    fn load(&self, ui: &egui::Ui, path: &Path) {
        if is_sound_font(path) {
            self.load_sound_font(ui, path);
        } else {
            self.target.load(ui, path);
        }
    }

    /// A pick that failed: the bar goes back to what it showed, as the old sound stays.
    fn settle(&self, ui: &egui::Ui) {
        if self.info.loading.is_some() {
            return;
        }
        let id = picked_id(self.track);
        let Some(mut picked) = ui.memory(|m| m.data.get_temp::<Picked>(id)) else {
            return;
        };
        if self.info.error.is_none() {
            ui.memory_mut(|m| m.data.remove::<Picked>(id));
        } else if let (Some(host), Some(before)) = (self.target.host, picked.before.take()) {
            host.set_bar(&before);
            ui.memory_mut(|m| m.data.insert_temp(id, picked));
        }
    }

    fn status(&self, ui: &egui::Ui) -> BarStatus {
        let info = &self.info;
        let name = file_name(&info.path);
        let line = if name.is_none() || info.loading.is_some() {
            String::new()
        } else if !info.missing.is_empty() {
            missing_line(info.missing.len())
        } else {
            self.cached_size_line(ui)
        };
        BarStatus {
            unloaded_name: Some(name.unwrap_or_else(|| texts::text("soundfont.none").to_string())),
            info: Some(line),
            mark: self.mark(ui),
            loading: info.loading,
        }
    }

    fn details(&self, path: &Path, library: &str) -> Details {
        if !is_sound_font(path) {
            return self.target.details(path, library);
        }
        let font = read_sound_font(path).ok();
        let size = font.as_ref().map(|font| format_size(font.size));
        let sounds = font.as_ref().map(|font| font.sounds.to_string());
        let mut rows = vec![
            ("Name", file_name(path).unwrap_or_default()),
            ("Library", library.to_string()),
            ("Size", size.unwrap_or_default()),
            ("Sounds", sounds.unwrap_or_default()),
        ];
        let [licence, maker] = credit(path);
        rows.extend(licence.map(|licence| ("Licence", licence)));
        rows.extend(maker.map(|maker| ("Maker", maker)));
        let file = sound_font_file(path);
        let folder = file.parent().unwrap_or(file).display().to_string();
        Details {
            rows,
            more: More::RowHover(folder),
        }
    }

    fn icon(&self) -> &'static str {
        super::icons::SOUND_FONT
    }

    fn libraries(&self) -> Libraries {
        sample_libraries()
    }

    fn edit_libraries(&self, ctx: &egui::Context, edits: Vec<LibraryEdit>) {
        queue_sample_library_edits(ctx, edits);
    }
}

/// The bar's source for the player on `track`, as it is now.
fn source_of<'a>(
    handle: &'a InstrumentHandle,
    track: &'a crate::audio::TrackHandle,
    host: &'a dyn PresetHost,
) -> SoundfontSource<'a> {
    SoundfontSource {
        target: PresetTarget {
            plugin_id: crate::BUNDLED_SOUNDFONT_ID,
            controls: &handle.controls,
            host: Some(host),
        },
        track,
        info: soundfont::info(track).unwrap_or_default(),
    }
}

/// Loads a SoundFont let go on the player's window, on whichever tab.
pub(crate) fn load_dropped(
    ui: &egui::Ui,
    handle: &InstrumentHandle,
    track: &crate::audio::TrackHandle,
    host: &dyn PresetHost,
    path: &Path,
) {
    match super::fragment_reason(path) {
        Some(why) => host.report(why),
        None => source_of(handle, track, host).load(ui, path),
    }
}

/// Draws the bar and panel for `handle`; the key held.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &crate::audio::TrackHandle,
    host: &dyn PresetHost,
) -> Option<u8> {
    let salt = Arc::as_ptr(handle) as usize;
    let source = source_of(handle, track, host);
    preset_bar(ui, &source, salt, None);
    top_row_gap(ui);
    let mut view = soundfont_view(&handle.controls, &source.info);
    view.sounding = track.instrument_readouts().held_keys();
    let held = draw_view(ui, &view, &handle.controls, salt);
    // The picker is taller and wider than a small panel: the window grows while it is open.
    if let Some(popup) = popup_size(ui, salt) {
        let below_bar = PILL_HEIGHT + POPUP_GAP;
        ui.set_min_size(popup + egui::vec2(0.0, below_bar));
    }
    held
}

/// The size the window opens at, for a file with two rows of knobs and key switches; the
/// window then follows what is drawn.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let controls = probe_controls_from(SHAPE.map(|(name, _)| (name, -1.0, 1.0, 0.0)));
        let view = SoundfontView {
            title: Some("SoundFont".to_string()),
            knobs: (0..FACE_KNOBS)
                .map(|cc| (0, "Vibrato".to_string(), cc as u32))
                .collect(),
            switches: vec![(24, "Long".to_string())],
            ..Default::default()
        };
        let drawn = ui
            .scope(|ui| draw_view(ui, &view, &controls, 0))
            .response
            .rect
            .size();
        egui::vec2(BAR_WIDTH, PILL_HEIGHT + TOP_ROW_GAP + drawn.y)
    })
}

#[cfg(test)]
mod tests;
