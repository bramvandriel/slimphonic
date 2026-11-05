//! The Slim Groovebox's panel (`plans/20261025.SlimGroovebox.md`, section 4.5): the Drum
//! Kit's preset bar and kit browser on top, then one compact row per pad, each a
//! Schrittmacher row high, in three blocks on one grid. The sound block (the pad, its
//! Volume, Pan, Tune and Choke knobs and its Mode pills) is the plugin's parameters and ends
//! under the bar's Save; the timing block (step, note length, offset, velocity) stands
//! under "Browse"; the steps block and the row's tool menu end the row, under
//! Length and the slot buttons. The pattern is host-side (`Track::groovebox`): the panel
//! edits a working copy and hands it back as one edit with its gesture, so a drag is one
//! undo step (`SlimphonicApp::apply_groovebox_edit`).

use std::sync::Arc;

use eframe::egui;

use super::drumkit_ui::{
    browse_dialog, draw_kit_browser_dialog, draw_pad, envelope_indices, plain_pill_button,
    start_pad_rename, DragState, MODE_BASE_ID, MODE_ENVELOPE, MODE_HELP, MODE_NAMES, PARAM_COUNT,
    SLOTS_PER_PAD, SLOT_CHOKE_GROUP, SLOT_PAN, SLOT_TUNE, SLOT_VOLUME_DB,
};
use super::effects_ui::AppDrag;
use super::preset_ui::{BAR_CELL, BAR_GAP};
use super::widgets::{
    button_pill, db_format, knob_control_ui, pan_knob_control_ui, pill_width_for, pill_width_tight,
    step_cell_left, step_row, step_row_size, step_tools_menu, text_width, widget_state_scope,
    IntKnob, KnobFormat, KnobSize, StepLanes, StepRowStyle, StepTool, WidgetState, PILL_SPACING,
};
use crate::edit_history::GestureEdge;
use crate::midi_clip::NoteExpressionKind;
use crate::midi_generator::groovebox::{
    length_choices, GrooveRow, Groovebox, MAX_ROWS, MAX_STEPS, SLOT_NAMES,
};
use crate::midi_generator::steps::{self, PAN_STEPS};
use crate::time_signature::TimeSignature;
use crate::InstrumentHandle;

/// Between items in a row, and the preset bar's gap, so the blocks stand on its grid.
const GAP: f32 = BAR_GAP;
/// One row: the Schrittmacher's (`step_row_size`'s height).
const ROW_HEIGHT: f32 = 24.0;
/// One step, in beats.
const SIXTEENTH_BEATS: f32 = 0.25;
/// The pad and the pills inside a row: the note pill's height.
const ITEM_HEIGHT: f32 = 20.0;
/// The column header's line.
const HEADER_HEIGHT: f32 = 16.0;
const HEADER_FONT_SIZE: f32 = 11.0;
/// The preset bar's Init, Load, the arrows and Save: "Browse" follows it.
const PRESET_BAR_WIDTH: f32 = 4.0 * BAR_CELL + 3.0 * BAR_GAP;
// Each knob column is as wide as its header label (at least the knob).
const CONTROL_LABELS: [&str; 8] = ["Vol", "Pan", "Tune", "Choke", "Mode", "Len", "Offs", "Vel"];
/// A Choke knob's positions: none, then the groups' letters.
const CHOKE_LABELS: [&str; 17] = [
    "none", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P",
];
const LEN_HELP: &str = "Note length, in steps of the row. A note stops at the row's next hit, \
and a pad in Run plays its sample to the end whatever this says.";
const OFF_HELP: &str = "Timing offset: shifts every step of the row by a share of one step. \
A negative offset on step 1 lands at the end of the pattern.";
const VEL_HELP: &str = "The row's velocity: a normal step plays at it, louder and softer steps in \
proportion, so turning it down makes the whole row quieter. Drag a step to set its own level.";

/// What the panel did this frame, applied by the editor window after its loop.
#[derive(Default)]
pub(crate) struct GrooveboxOutput {
    /// The pattern as edited this frame, and the gesture it belongs to.
    pub(crate) edit: Option<(Groovebox, GestureEdge)>,
    pub(crate) add_row: bool,
    pub(crate) remove_row: bool,
    /// Init was pressed: the pattern goes back to one empty row (`init_groovebox`).
    pub(crate) init: bool,
    /// "Bake MIDI": the selected slot becomes a library clip.
    pub(crate) bake: bool,
    /// The app's own sample drag ended over this window (`drumkit_ui::draw_panel`).
    pub(crate) drag_resolved: bool,
    /// The panel's whole size, for the window to fit.
    pub(crate) size: egui::Vec2,
    /// The header's undo or redo button was clicked: the window takes the step as its
    /// Ctrl+Z / Ctrl+Y do.
    pub(crate) history_step: Option<crate::edit_history::UndoStep>,
}

/// What the panel reads besides the plugin and the pattern.
pub(crate) struct GrooveboxCtx<'a> {
    pub(crate) meter: TimeSignature,
    pub(crate) tempo_bpm: f32,
    /// The song is playing: a step click then sounds nothing, the song does.
    pub(crate) transport_playing: bool,
    /// A running Groovebox Play: where it is in the pattern (beats from step 1) and the
    /// slot sounding.
    pub(crate) play: Option<(f32, usize)>,
    pub(crate) app_drag: Option<AppDrag<'a>>,
    pub(crate) preset_host: Option<&'a dyn super::preset_ui::PresetHost>,
    /// The track's name: what the header's Name field shows while the pattern has none.
    pub(crate) track_name: &'a str,
    /// What the window's undo and redo (both histories) can do now.
    pub(crate) can_undo: bool,
    pub(crate) can_redo: bool,
}

/// The working copy and the edits made to it this frame.
struct Editor {
    working: Groovebox,
    gesture: Option<GestureEdge>,
    /// "Bake MIDI" was clicked.
    bake: bool,
}

impl Editor {
    /// Applies `change`; a change that alters nothing makes no edit. A frame's edits fold
    /// into one, which opens an undo step if any of them did.
    fn change(&mut self, gesture: GestureEdge, change: impl FnOnce(&mut Groovebox)) {
        let before = self.working.clone();
        change(&mut self.working);
        if self.working == before {
            return;
        }
        self.gesture = Some(match self.gesture {
            Some(GestureEdge::Continue) | None => gesture,
            Some(opened) => opened,
        });
    }

    fn change_row(
        &mut self,
        row: usize,
        gesture: GestureEdge,
        change: impl FnOnce(&mut GrooveRow),
    ) {
        self.change(gesture, |g| change(&mut g.pattern_mut().rows[row]));
    }
}

// ------------------------------------------------------------------ measuring

/// Every column's width, measured in the window's own fonts (StyleGuide section 2), from
/// which every row, the header and the top bar take their x positions.
struct Columns {
    pad: f32,
    /// One knob's column: the knob itself, so the gaps between elements are even.
    knob: f32,
    /// The Mode dropdown's width.
    mode: f32,
    /// The gap between neighbouring elements of the pad-to-steps run.
    gap: f32,
    /// The gap between the pad and the first element, and the last and the steps.
    outer: f32,
    group: usize,
    steps: f32,
    /// The steps block: the steps, or the top bar's Length and right-hand group if wider.
    steps_block: f32,
    tool: f32,
    length_combo: f32,
    clear_pill: f32,
    top_pill: f32,
    slot_pill: f32,
}

/// The eight elements between the pad and the steps: Vol, Pan, Tune, Choke, Mode, Len,
/// Offs, Vel. Both the row and the header place them from `Columns::controls`.
const CONTROLS: usize = CONTROL_LABELS.len();
const MODE_AT: usize = 4;
/// The Mode dropdown's inner horizontal padding: narrow, so "Gate" fits the column.
const MODE_PADDING: f32 = 2.0;
/// The light grey of the row tool's icon.
const LIGHT_TEXT: egui::Color32 = egui::Color32::from_gray(205);

impl Columns {
    fn new(ui: &egui::Ui, length: usize, meter: TimeSignature) -> Self {
        let body = egui::TextStyle::Body;
        let width = |text: &str| text_width(ui, text, body.clone());
        let header = |text: &str| {
            super::widgets::text_width_in_font(
                ui,
                text,
                &egui::FontId::proportional(HEADER_FONT_SIZE),
            )
        };
        let padding = ui.spacing().button_padding.x;
        let knob = KnobSize::M.px();
        // A combo box's outer width for its widest entry, as egui lays the button out: the
        // text in the Button style, the icon and its spacing, the button's padding. Given as
        // the box's width, every entry draws the box at exactly this width.
        let combo_padded = |labels: &[&str], padding: f32| {
            let button = egui::TextStyle::Button;
            (labels
                .iter()
                .map(|t| text_width(ui, t, button.clone()))
                .fold(0.0, f32::max)
                + ui.spacing().icon_spacing
                + ui.spacing().icon_width
                + 2.0 * padding)
                .ceil()
        };
        let combo = |labels: &[&str]| combo_padded(labels, padding);
        let mode = combo_padded(&MODE_NAMES, MODE_PADDING);
        // The pad stands under Init and Load, as wide, room for a long pad name.
        let pad = 2.0 * BAR_CELL + BAR_GAP;
        // Neighbours are an even gap apart; a header wider than its element overhangs
        // into the gap, so the gap grows until two overhangs never meet.
        let widths: [f32; CONTROLS] =
            std::array::from_fn(|k| if k == MODE_AT { mode } else { knob });
        let overhang: [f32; CONTROLS] =
            std::array::from_fn(|k| ((header(CONTROL_LABELS[k]) - widths[k]) / 2.0).max(0.0));
        let gap = (1..CONTROLS)
            .map(|k| overhang[k - 1] + overhang[k] + 2.0)
            .fold(GAP, f32::max)
            .ceil();
        let outer = 2.0 * GAP;
        let group = step_group(meter);
        let steps = step_row_size(length, group).x;
        let tool = (width(super::icons::ROW_MENU) + 2.0 * padding).ceil();
        let length_combo = combo(&["32"]);
        // Clear is as wide as Init, Load and Save.
        let clear_pill = BAR_CELL.max(pill_width_for(ui, &["Clear"]));
        let top_pill = pill_width_for(ui, &["Bake MIDI"]);
        let slot_pill = pill_width_tight(ui, &SLOT_NAMES);
        let top_bar = width("Length").ceil()
            + GAP
            + length_combo
            + GAP
            + clear_pill
            + GAP
            + 4.0 * slot_pill
            + 3.0 * PILL_SPACING
            + GAP
            + top_pill;
        let steps_block = steps.max(top_bar - GAP - tool);
        Columns {
            pad,
            knob,
            mode,
            gap,
            outer,
            group,
            steps,
            steps_block,
            tool,
            length_combo,
            clear_pill,
            top_pill,
            slot_pill,
        }
    }

    /// Each element's (x, width) from the row's left edge.
    fn controls(&self) -> [(f32, f32); CONTROLS] {
        let mut x = self.pad + self.outer;
        std::array::from_fn(|k| {
            let width = if k == MODE_AT { self.mode } else { self.knob };
            let at = (x, width);
            x += width + self.gap;
            at
        })
    }

    /// Where the steps start: after the elements and the outer gap, and never before the
    /// bar's own buttons (with Browse) and a gap have ended.
    fn steps_left(&self) -> f32 {
        let (x, w) = self.controls()[CONTROLS - 1];
        let bar = PRESET_BAR_WIDTH + BAR_GAP + BAR_CELL + GAP;
        (x + w + self.outer).max(bar)
    }

    /// Clear, the slots and Bake MIDI, the top bar's right-hand group.
    fn group_width(&self) -> f32 {
        self.clear_pill + GAP + 4.0 * self.slot_pill + 3.0 * PILL_SPACING + GAP + self.top_pill
    }

    fn width(&self) -> f32 {
        self.steps_left() + self.steps_block + GAP + self.tool
    }
}

/// Which rows' pads are in Run (play the sample to the end), for `Groovebox::render`.
pub(crate) fn run_rows(handle: &InstrumentHandle) -> [bool; MAX_ROWS] {
    std::array::from_fn(|pad| {
        handle
            .controls
            .get(MODE_BASE_ID + pad)
            .is_some_and(|mode| mode.value.get().round() == 0.0)
    })
}

/// The kit's pad names keyed by panel pad, whatever key each pad sits on.
pub(crate) use super::drumkit_ui::pad_names;

/// The key each row's pad sits on: the kit's own (an SFZ kit keeps its keys), 36 + row on a
/// fresh one. What a row plays, in the pattern and on a step click.
pub(crate) fn pad_keys(track: &crate::audio::TrackHandle) -> [u8; MAX_ROWS] {
    std::array::from_fn(|pad| super::drumkit_ui::pad_note(track, pad))
}

/// Steps sit in groups of a beat: four sixteenths, or six in a meter of dotted quarters
/// (6/8, 9/8, 12/8).
pub(crate) fn step_group(meter: TimeSignature) -> usize {
    if meter.den == 8 && meter.num.is_multiple_of(3) {
        6
    } else {
        4
    }
}

// --------------------------------------------------------------------- the panel

/// One frame of the panel.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    groovebox: &Groovebox,
    ctx: GrooveboxCtx<'_>,
) -> GrooveboxOutput {
    let mut out = GrooveboxOutput::default();
    let mut ed = Editor {
        working: groovebox.clone(),
        gesture: None,
        bake: false,
    };
    #[cfg(test)]
    test_geometry::clear(ui.ctx());
    let salt = Arc::as_ptr(handle) as usize;
    release_due_auditions(ui.ctx(), track, salt);
    shortcuts_help(ui.ctx(), salt);
    let drawn = ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        let length = usize::from(groovebox.length).clamp(1, MAX_STEPS);
        let cols = Columns::new(ui, length, ctx.meter);
        let left = ui.cursor().min.x;
        header_row(ui, &mut out, handle, &cols, &mut ed, &ctx, salt);
        top_bar(ui, &mut out, handle, track, &cols, &mut ed, &ctx, salt);

        let selected_id = egui::Id::new(("groovebox_selected_pad", salt));
        let mut selected = ui
            .memory(|m| m.data.get_temp::<usize>(selected_id))
            .unwrap_or(0);
        let ghost_text = ctx
            .app_drag
            .as_ref()
            .filter(|d| {
                d.local_pos
                    .is_some_and(|p| ui.ctx().input(|i| i.screen_rect()).contains(p))
            })
            .map(|d| {
                format!(
                    "{} {}",
                    super::icons::SAMPLE,
                    d.path.file_name().unwrap_or_default().to_string_lossy()
                )
            });
        let drag = DragState::capture(ui.ctx(), ctx.app_drag);
        if let Some(text) = ghost_text {
            super::widgets::draw_drag_ghost(ui.ctx(), drag.pos(), text);
        }
        let names = super::drumkit_ui::pad_names(track);
        if super::widgets::rename_shortcut_pressed(ui.ctx()) {
            start_pad_rename(ui, handle, selected, &names);
        }

        let top = ui.cursor().min.y;
        header(ui, &cols, length, left);
        let rows = groovebox.row_count();
        let style = StepRowStyle::new(ui, ui.visuals().selection.bg_fill);
        for i in 0..rows {
            let row = RowView {
                handle,
                track,
                cols: &cols,
                index: i,
                last: i + 1 == rows,
                length,
                salt,
                style: &style,
            };
            let action = draw_row(ui, &row, &mut ed, &drag, &names, &mut selected, &ctx);
            match action {
                Some(RowAction::Tool(tool)) => {
                    apply_row_tool(ui.ctx(), &mut ed, i, length, tool, salt)
                }
                Some(RowAction::Remove) => out.remove_row = true,
                None => {}
            }
        }
        let bottom = ui.cursor().min.y - GAP;
        let controls = cols.controls();
        let (mode_x, mode_w) = controls[MODE_AT];
        for x in [
            mode_x + mode_w + cols.gap / 2.0,
            cols.steps_left() - cols.outer / 2.0,
        ] {
            let x = left + x;
            ui.painter().vline(
                x,
                top..=bottom,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
        if rows < MAX_ROWS {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(cols.pad, ROW_HEIGHT), egui::Sense::hover());
            let plus =
                egui::Rect::from_center_size(rect.center(), egui::vec2(cols.pad, ITEM_HEIGHT));
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "plus".to_string(), plus);
            if rows > 1 {
                let arrow = (BAR_CELL - BAR_GAP) / 2.0;
                let at = left + cols.controls()[0].0;
                let minus = egui::Rect::from_min_size(
                    egui::pos2(at, rect.center().y - ITEM_HEIGHT / 2.0),
                    egui::vec2(arrow, ITEM_HEIGHT),
                );
                #[cfg(test)]
                test_geometry::note(ui.ctx(), "minus".to_string(), minus);
                let padding = ui.spacing().button_padding.x;
                ui.spacing_mut().button_padding.x = 0.0;
                let response = ui
                    .put(minus, egui::Button::new("-"))
                    .on_hover_text(format!("Remove the last row (pad {rows})"));
                ui.spacing_mut().button_padding.x = padding;
                if response.clicked() {
                    out.remove_row = true;
                }
            }
            let response = ui.put(plus, egui::Button::new("+")).on_hover_text(format!(
                "Add a row: pad {}. Drop a sample here to load it onto that pad.",
                rows + 1
            ));
            if response.clicked() {
                out.add_row = true;
            }
            // The whole row under the last one takes a sample: it loads onto the next pad,
            // whose row then shows (`grow_groovebox_rows_to_filled_pads`).
            let zone = egui::Rect::from_min_size(
                egui::pos2(left, rect.top()),
                egui::vec2(cols.width(), ROW_HEIGHT),
            );
            if drag.precise() && drag.pos().is_some_and(|p| zone.contains(p)) {
                if drag.hovering() {
                    ui.painter().rect_stroke(
                        plus,
                        4.0,
                        egui::Stroke::new(3.0_f32, egui::Color32::WHITE),
                    );
                }
                if let Some(path) = drag.dropped_path() {
                    super::drumkit_ui::load_pad(track, rows, &path.display().to_string());
                    selected = rows;
                }
            }
        }
        ui.memory_mut(|m| m.data.insert_temp(selected_id, selected));
        out.drag_resolved = drag.app_drag_resolved();
        // The bar may be wider than the rows: the window takes the wider of the two.
        ui.allocate_exact_size(egui::vec2(cols.width(), 0.0), egui::Sense::hover());
    });
    out.size = drawn.response.rect.size();
    out.bake = ed.bake;
    if let Some(gesture) = ed.gesture {
        out.edit = Some((ed.working, gesture));
    }
    out
}

/// The header row, as the automation clip editor's: the baked clip's Name and the undo/redo
/// buttons on the left, the kit bus's Glue, Transients and Warmth knobs (unlabelled) right
/// to the panel's edge, then a separator. One line: every element sits in a cell as tall
/// as the knob and is centred in it (lesson 26).
fn header_row(
    ui: &mut egui::Ui,
    out: &mut GrooveboxOutput,
    handle: &Arc<InstrumentHandle>,
    cols: &Columns,
    ed: &mut Editor,
    ctx: &GrooveboxCtx<'_>,
    salt: usize,
) {
    use super::drumkit_ui::{
        GLUE_PARAM_ID, TRANSIENTS_FORMAT, TRANSIENTS_PARAM_ID, WARMTH_PARAM_ID,
    };
    let width = cols.width();
    let height = KnobSize::M.px().max(ui.spacing().interact_size.y);
    let centred = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, height), centred, |ui| {
        ui.set_min_size(egui::vec2(width, height));
        let _label = ui.label("Name");
        let shown = match ed.working.name.as_str() {
            "" => ctx.track_name,
            named => named,
        };
        let renamed = super::automation_ui::name_field(ui, salt as u64, shown);
        if let Some(name) = renamed {
            // The track's own name is the default: typing it back makes the name empty.
            let name = if name == ctx.track_name {
                String::new()
            } else {
                name
            };
            ed.change(GestureEdge::Instant, |g| g.name = name);
        }
        let keys = false; // the window's Ctrl+Z already answers
        out.history_step = super::widgets::undo_redo_request(ui, ctx.can_undo, ctx.can_redo, keys);
        #[cfg(test)]
        {
            test_geometry::note(ui.ctx(), "header:label".to_string(), _label.rect);
            let name_rect = ui
                .ctx()
                .read_response(super::automation_ui::name_field_id(salt as u64))
                .map_or(egui::Rect::NOTHING, |r| r.rect);
            test_geometry::note(ui.ctx(), "header:name".to_string(), name_rect);
        }
        let knobs = 3.0 * KnobSize::M.px() + 2.0 * GAP;
        let at = ui.max_rect().right() - knobs - ui.cursor().min.x;
        if at > 0.0 {
            ui.add_space(at);
        }
        let controls = &handle.controls;
        let bus_knob = |ui: &mut egui::Ui, what: &str, index: usize, format, help: &str| {
            let _knob = knob_control_ui(
                ui,
                egui::Id::new(("groovebox_bus_knob", what, salt)),
                &controls[index],
                KnobSize::M,
                format,
            )
            .on_hover_text(help);
            #[cfg(test)]
            test_geometry::note(ui.ctx(), format!("header:{what}"), _knob.rect);
        };
        bus_knob(
            ui,
            "glue",
            GLUE_PARAM_ID,
            KnobFormat::Percent {
                hundred_percent_at: controls[GLUE_PARAM_ID].max(),
            },
            "Glue: the kit bus's compressor, which holds the pads together",
        );
        bus_knob(
            ui,
            "transients",
            TRANSIENTS_PARAM_ID,
            TRANSIENTS_FORMAT,
            super::drumkit_ui::TRANSIENTS_HELP,
        );
        bus_knob(
            ui,
            "warmth",
            WARMTH_PARAM_ID,
            super::widgets::percent_of_control(&controls[WARMTH_PARAM_ID]),
            super::widgets::WARMTH_HELP,
        );
    });
    // Held to the panel's width: a separator spans whatever the row offers.
    ui.scope(|ui| {
        ui.set_max_width(width);
        ui.separator();
    });
}

/// The bar: the kit presets with "Browse" over the sound and timing blocks,
/// then Length over the steps and, right-aligned to the window, Clear, the slots and
/// Bake MIDI. Under it, the kit browser's status line.
#[allow(clippy::too_many_arguments)]
fn top_bar(
    ui: &mut egui::Ui,
    out: &mut GrooveboxOutput,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    cols: &Columns,
    ed: &mut Editor,
    ctx: &GrooveboxCtx<'_>,
    salt: usize,
) {
    // Kits file under the Drum Kit's id: one library for both.
    let target = super::preset_ui::PresetTarget {
        plugin_id: crate::BUNDLED_DRUMKIT_ID,
        controls: &handle.controls,
        host: ctx.preset_host,
    };
    let kit_dialog = browse_dialog(handle, "drumkit_kit_browser");
    if super::preset_ui::take_init_done(ui, salt) {
        kit_dialog.clear_status(ui);
        out.init = true;
    }
    let left = ui.cursor().min.x;
    let bar = ui.horizontal(|ui| {
        // The bar's own width, so a loaded kit's name never pushes Length along.
        let presets_width = cols.steps_left() - GAP;
        ui.allocate_ui_with_layout(
            egui::vec2(presets_width, ITEM_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                let mut kit_button = |ui: &mut egui::Ui| {
                    let browse = plain_pill_button(ui, "Browse", BAR_CELL);
                    #[cfg(test)]
                    test_geometry::note(ui.ctx(), "browse".to_string(), browse.rect);
                    if browse
                        .on_hover_text("Browse for more kits: an .sfz or .idf imports its kit")
                        .clicked()
                    {
                        kit_dialog.toggle(ui);
                    }
                };
                super::preset_ui::preset_bar(ui, &target, salt, Some(&mut kit_button));
            },
        );
        let at = left + cols.steps_left() - ui.cursor().min.x;
        if at > 0.0 {
            ui.add_space(at);
        }
        let _label = ui.label("Length");
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "length_label".to_string(), _label.rect);
        let choices = length_choices(ctx.meter);
        let mut length = ed.working.length;
        crate::ui::widgets::dropdown(
            ui,
            ("groovebox_length", salt),
            crate::ui::widgets::DropdownOpts::new(length.to_string()).width(cols.length_combo),
            |ui| {
                for choice in choices {
                    ui.selectable_value(&mut length, choice, choice.to_string());
                }
            },
        )
        .response
        .on_hover_text("The pattern's length in sixteenths, for every row and slot");
        if length != ed.working.length {
            ed.change(GestureEdge::Instant, |g| g.length = length);
        }

        let right = left + cols.width();
        let group = cols.group_width();
        let at = right - group - ui.cursor().min.x;
        if at > 0.0 {
            ui.add_space(at);
        }
        let clear = button_pill(ui, "Clear", false, cols.clear_pill);
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "clear".to_string(), clear.rect);
        if clear
            .on_hover_text("Empty every row of this slot")
            .clicked()
        {
            ed.change(GestureEdge::Instant, |g| {
                for row in &mut g.pattern_mut().rows {
                    steps::clear(&mut row.lanes());
                }
            });
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            for (slot, name) in SLOT_NAMES.into_iter().enumerate() {
                // A slot picked while another plays blinks until it takes over.
                let waiting = ctx.play.is_some_and(|(_, playing)| playing != slot)
                    && ed.working.selected == slot;
                let blink = (ui.input(|i| i.time) * 3.0).floor() as i64 % 2 == 0;
                if waiting {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(150));
                }
                let selected = ed.working.selected == slot && (!waiting || blink);
                let hover = if ed.working.slots[slot].is_empty() {
                    format!("Slot {}: empty", name)
                } else {
                    format!("Slot {}", name)
                };
                let response = button_pill(ui, name, selected, cols.slot_pill);
                #[cfg(test)]
                test_geometry::note(ui.ctx(), format!("slot{slot}"), response.rect);
                if response.on_hover_text(hover).clicked() {
                    ed.change(GestureEdge::Instant, |g| g.selected = slot);
                }
            }
        });
        let bake = button_pill(ui, "Bake MIDI", false, cols.top_pill);
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "bake".to_string(), bake.rect);
        if bake
            .on_hover_text(
                "Place this slot's pattern on the track as a MIDI clip where it sits, \
                 and move the playhead to its end; the pattern here stays as it is",
            )
            .clicked()
        {
            ed.bake = true;
        }
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "bar".to_string(), bar.response.rect);
    let _ = bar;
    draw_kit_browser_dialog(ui, track, &kit_dialog);
    if let Some(status) = kit_dialog.status(ui) {
        ui.weak(status);
    }
}

/// One line of small weak labels, each centred over its column, and the step numbers
/// over the first step of each group.
fn header(ui: &mut egui::Ui, cols: &Columns, length: usize, left: f32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(cols.width(), HEADER_HEIGHT),
        egui::Sense::hover(),
    );
    let font = egui::FontId::proportional(HEADER_FONT_SIZE);
    let color = ui.visuals().weak_text_color();
    let painter = ui.painter();
    let at = |x: f32, width: f32, text: &str| {
        painter.text(
            egui::pos2(left + x + width / 2.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            text,
            font.clone(),
            color,
        );
    };
    for (k, ((x, width), label)) in cols.controls().into_iter().zip(CONTROL_LABELS).enumerate() {
        at(x, width, label);
        let _ = k;
        #[cfg(test)]
        test_geometry::note(
            ui.ctx(),
            format!("header{k}"),
            egui::Rect::from_center_size(
                egui::pos2(left + x + width / 2.0, rect.center().y),
                egui::Vec2::ZERO,
            ),
        );
    }
    for step in (0..length).step_by(cols.group) {
        let x = cols.steps_left() + step_cell_left(step, cols.group);
        painter.text(
            egui::pos2(left + x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            (step + 1).to_string(),
            font.clone(),
            color,
        );
    }
}

// --------------------------------------------------------------------- the rows

/// What a row draws from.
struct RowView<'a> {
    handle: &'a Arc<InstrumentHandle>,
    track: &'a Arc<crate::audio::TrackHandle>,
    cols: &'a Columns,
    index: usize,
    last: bool,
    length: usize,
    salt: usize,
    style: &'a StepRowStyle,
}

enum RowAction {
    Tool(StepTool),
    Remove,
}

/// A fixed-size cell of the row at `x` from its left edge, its content centred vertically.
fn cell<R>(
    ui: &mut egui::Ui,
    row: egui::Rect,
    x: f32,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let rect =
        egui::Rect::from_min_size(row.min + egui::vec2(x, 0.0), egui::vec2(width, ROW_HEIGHT));
    let builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(egui::Layout::left_to_right(egui::Align::Center));
    ui.allocate_new_ui(builder, |ui| {
        ui.set_min_size(rect.size());
        add(ui)
    })
    .inner
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &mut egui::Ui,
    row: &RowView<'_>,
    ed: &mut Editor,
    drag: &DragState,
    names: &[crate::clap_host::ClapNoteNameEntry],
    selected: &mut usize,
    ctx: &GrooveboxCtx<'_>,
) -> Option<RowAction> {
    let RowView {
        handle,
        track,
        cols,
        index: i,
        ..
    } = *row;
    let current = ed.working.pattern().rows[i].clone();
    let control = |slot: usize| &handle.controls[i * SLOTS_PER_PAD + slot];
    let mut action = None;
    #[cfg(test)]
    test_geometry::note(
        ui.ctx(),
        format!("pad{i}"),
        egui::Rect::from_min_size(ui.cursor().min, egui::vec2(cols.pad, ROW_HEIGHT)),
    );
    let (row_rect, _) =
        ui.allocate_exact_size(egui::vec2(cols.width(), ROW_HEIGHT), egui::Sense::hover());
    let controls = cols.controls();
    let builder = egui::UiBuilder::new()
        .max_rect(row_rect)
        .layout(egui::Layout::left_to_right(egui::Align::Center));
    ui.allocate_new_ui(builder, |ui| {
        cell(ui, row_rect, 0.0, cols.pad, |ui| {
            if draw_pad(
                ui,
                handle,
                track,
                i,
                egui::vec2(cols.pad, ITEM_HEIGHT),
                drag,
                names,
                *selected == i,
            ) {
                *selected = i;
            }
        });
        let knob_id = |what: &str| egui::Id::new(("groovebox_pad_knob", what, row.salt, i));
        cell(ui, row_rect, controls[0].0, cols.knob, |ui| {
            let _r = knob_control_ui(
                ui,
                knob_id("vol"),
                control(SLOT_VOLUME_DB),
                KnobSize::M,
                db_format(1),
            )
            .on_hover_text("Volume");
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "ctl0".to_string(), _r.rect);
        });
        cell(ui, row_rect, controls[1].0, cols.knob, |ui| {
            let _r = pan_knob_control_ui(
                ui,
                knob_id("pan"),
                control(SLOT_PAN),
                KnobSize::M,
                crate::ui::BIPOLAR_PAN_FORMAT,
            )
            .on_hover_text("Pan");
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "ctl1".to_string(), _r.rect);
        });
        cell(ui, row_rect, controls[2].0, cols.knob, |ui| {
            let format = KnobFormat::Raw {
                decimals: 0,
                suffix: " st",
            };
            let _r =
                pan_knob_control_ui(ui, knob_id("tune"), control(SLOT_TUNE), KnobSize::M, format)
                    .on_hover_text("Tune");
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "ctl2".to_string(), _r.rect);
        });
        cell(ui, row_rect, controls[3].0, cols.knob, |ui| {
            let format = KnobFormat::StepLabels(&CHOKE_LABELS);
            let _r = knob_control_ui(
                ui,
                knob_id("choke"),
                control(SLOT_CHOKE_GROUP),
                KnobSize::M,
                format,
            )
            .on_hover_text("Choke group: a hit silences the other pads of its group");
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "ctl3".to_string(), _r.rect);
        });
        cell(ui, row_rect, controls[MODE_AT].0, cols.mode, |ui| {
            // A build of the kit from before pads had a Mode has none to show.
            if handle.controls.len() >= PARAM_COUNT {
                mode_dropdown(ui, handle, track, i, cols.mode, row.salt);
            }
        });

        let accent = ui.visuals().selection.bg_fill;
        let knob = |what: &'static str, min, max, default, suffix, hover| IntKnob {
            id: egui::Id::new(("groovebox_row_knob", what, row.salt, i)),
            min,
            max,
            default,
            suffix,
            signed: suffix == "%",
            hover,
            accent,
            size: KnobSize::M,
        };
        let timing = [
            (
                knob("len", 1, MAX_STEPS as i32, 1, "", LEN_HELP),
                i32::from(current.note_length),
            ),
            (
                knob("off", -100, 100, 0, "%", OFF_HELP),
                i32::from(current.offset_pct),
            ),
            (
                knob("vel", 1, 127, 100, "", VEL_HELP),
                i32::from(current.velocity),
            ),
        ];
        for (k, (knob, value)) in timing.iter().enumerate() {
            // A pad in Run plays its sample to the end: its note length does nothing there.
            let active = k != 0 || super::drumkit_ui::pad_mode(handle, i) != 0;
            let (edit, _rect) = cell(ui, row_rect, controls[MODE_AT + 1 + k].0, cols.knob, |ui| {
                widget_state_scope(ui, WidgetState::active_if(active), |ui| {
                    knob.show(ui, *value)
                })
            });
            #[cfg(test)]
            {
                test_geometry::note(ui.ctx(), format!("{:?}", knob.id), _rect);
                test_geometry::note(ui.ctx(), format!("ctl{}", MODE_AT + 1 + k), _rect);
            }
            if let Some((value, edge)) = edit {
                ed.change_row(i, edge, |r| match k {
                    0 => r.note_length = value as u8,
                    1 => r.offset_pct = value as i8,
                    _ => r.velocity = value as u8,
                });
            }
        }
        let block = egui::Rect::from_min_size(
            row_rect.min + egui::vec2(cols.steps_left(), 0.0),
            egui::vec2(cols.steps_block, ROW_HEIGHT),
        );
        let rect = egui::Rect::from_min_size(block.min, egui::vec2(cols.steps, ROW_HEIGHT));
        #[cfg(test)]
        test_geometry::note(ui.ctx(), format!("steps{i}"), rect);
        let length = row.length;
        let (mut steps, mut pitch, mut pan) = (current.steps, current.pitch, current.pan);
        let response = step_row(
            ui,
            rect,
            &mut steps[..length],
            Some(StepLanes {
                pitch: &mut pitch[..length],
                pan: &mut pan[..length],
            }),
            length,
            cols.group,
            current.velocity,
            false,
            playing_step(ctx, ed.working.selected, length),
            row.style,
        );
        if response.changed {
            ed.change_row(i, response.gesture, |r| {
                (r.steps, r.pitch, r.pan) = (steps, pitch, pan);
            });
        }
        if let Some(step) = response.audition.filter(|_| !ctx.transport_playing) {
            audition(
                ui.ctx(),
                track,
                row.salt,
                i,
                &ed.working.pattern().rows[i],
                step,
                ctx,
            );
        }

        let tool_x = cols.steps_left() + cols.steps_block + GAP;
        let menu = cell(ui, row_rect, tool_x, cols.tool, |ui| {
            // The pills' look: the neutral fill, a light icon, the sheen over it.
            ui.scope(|ui| {
                let accent = ui.visuals().selection.bg_fill;
                let neutral = ui.visuals().extreme_bg_color;
                let w = &mut ui.visuals_mut().widgets;
                for (state, fill) in [
                    (&mut w.inactive, neutral),
                    (&mut w.hovered, crate::theme::muted_accent(accent)),
                    (&mut w.active, crate::theme::muted_accent(accent)),
                    (&mut w.open, crate::theme::muted_accent(accent)),
                ] {
                    state.fg_stroke.color = LIGHT_TEXT;
                    state.weak_bg_fill = fill;
                    state.bg_fill = fill;
                    state.bg_stroke = egui::Stroke::NONE;
                }
                let menu = ui.menu_button(super::icons::ROW_MENU, |ui| {
                    let tool =
                        step_tools_menu(ui, clipboard(ui.ctx()).is_some()).map(RowAction::Tool);
                    if row.last && i > 0 {
                        ui.separator();
                        if ui
                            .button("Remove row")
                            .on_hover_text(format!("Remove this row and empty pad {}", i + 1))
                            .clicked()
                        {
                            ui.close_menu();
                            return Some(RowAction::Remove);
                        }
                    }
                    tool
                });
                super::widgets::look::sheen(ui.painter(), menu.response.rect, 2.0);
                menu
            })
            .inner
        });
        menu.response.on_hover_text("Row functions");
        action = menu.inner.flatten();
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("row{i}"), row_rect);
    action
}

/// The step a running Groovebox Play of the slot shown is on.
fn playing_step(ctx: &GrooveboxCtx<'_>, shown_slot: usize, length: usize) -> Option<usize> {
    let (position, _) = ctx.play.filter(|&(_, slot)| slot == shown_slot)?;
    if length == 0 {
        return None;
    }
    Some((position / SIXTEENTH_BEATS).floor() as usize % length)
}

// ------------------------------------------------------------------ F1

/// The window's keys and gestures. The step gestures are fixed, whatever the control
/// scheme: a step has no fine mode, copy or selection for the scheme's modifiers to mean.
const SHORTCUTS: super::ShortcutGroups = &[
    (
        "Steps",
        &[
            (
                "Click",
                "Light a step (off, the row's velocity, accent, off); sounds it while stopped",
            ),
            ("Right-click", "Clear a step"),
            ("Drag up / down", "A step's velocity"),
            (
                "Shift + drag up / down",
                "A step's pitch, a semitone at a time (fixed)",
            ),
            (
                "Shift + drag left / right",
                "A step's pan, 5 % at a time (fixed)",
            ),
            ("Shift + click", "Reset a step's pitch and pan (fixed)"),
        ],
    ),
    (
        "Pattern",
        &[
            (
                "Space",
                "Play the pattern in a loop from the bar under the playhead; stop",
            ),
            ("Ctrl + Space", "Play or stop the song"),
            (
                "Drop a sample under the rows",
                "Load it onto the next pad, which adds its row",
            ),
            ("Ctrl + Z", "Undo the last edit, a knob or a step"),
            ("Ctrl + Shift + Z / Ctrl + Y", "Redo"),
            ("F2 / Ctrl + R", "Rename the selected pad"),
        ],
    ),
    (
        "Help",
        &[
            ("F1", "Show/hide this shortcut list"),
            ("Esc", "Close this shortcut list"),
        ],
    ),
];

/// F1 in the window toggles the shortcut list (`widgets::shortcuts_window`).
fn shortcuts_help(ctx: &egui::Context, salt: usize) {
    let open_id = egui::Id::new(("groovebox_shortcuts_open", salt));
    let mut open: bool = ctx.data(|d| d.get_temp(open_id)).unwrap_or(false);
    if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F1)) {
        open = !open;
    }
    super::shortcuts_window(
        ctx,
        "groovebox",
        "Groovebox Shortcuts",
        &mut open,
        SHORTCUTS,
    );
    ctx.data_mut(|d| d.insert_temp(open_id, open));
}

// ------------------------------------------------------------------ the Env dialog

/// The waveform view's size in the Env dialog (plan 4.5: about 300 x 80).
const ENV_VIEW_SIZE: egui::Vec2 = egui::vec2(300.0, 80.0);
const ENV_PEAK_BUCKETS: usize = 300;

/// A pad's Mode as a dropdown (Run, Gate, Env). Picking Env, also when it already is,
/// opens the envelope dialog under the dropdown.
fn mode_dropdown(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    width: f32,
    salt: usize,
) {
    let mode = &handle.controls[MODE_BASE_ID + pad];
    let current = super::drumkit_ui::pad_mode(handle, pad);
    let mut env_picked = false;
    let combo = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding.x = MODE_PADDING;
            // The narrowed column elides a name that no longer fits instead of growing.
            let opts = crate::ui::widgets::DropdownOpts::new(MODE_NAMES[current])
                .width(width)
                .truncate();
            crate::ui::widgets::dropdown(ui, ("groovebox_mode", salt, pad), opts, |ui| {
                for (value, (&label, hover)) in MODE_NAMES.iter().zip(MODE_HELP).enumerate() {
                    let item = ui
                        .selectable_label(current == value, label)
                        .on_hover_text(hover);
                    #[cfg(test)]
                    test_geometry::note(ui.ctx(), format!("mode{pad}_{value}"), item.rect);
                    if item.clicked() {
                        crate::parameters::apply_user_edit(mode, value as f32);
                        env_picked |= value == MODE_ENVELOPE;
                    }
                }
            })
        })
        .inner;
    let response = combo
        .response
        .on_hover_text("What a note-off does to the pad; Env opens its envelope");
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("mode{pad}"), response.rect);
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("ctl{MODE_AT}"), response.rect);
    envelope_dialog(ui, handle, track, pad, &response, env_picked, salt);
}

/// The Env dialog (U7): opened by picking Env, closed by Escape, a click elsewhere or
/// leaving Env. The pad's sample with its envelope drawn over it, and the envelope's knobs
/// at the view's width.
fn envelope_dialog(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    anchor: &egui::Response,
    picked: bool,
    salt: usize,
) {
    let open_id = egui::Id::new(("groovebox_env_open", salt, pad));
    if picked {
        // Shown from the next frame: the click that picked Env lands outside the dialog,
        // which would close it at once.
        ui.memory_mut(|m| m.data.insert_temp(open_id, true));
        return;
    }
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    let in_envelope = super::drumkit_ui::pad_mode(handle, pad) == MODE_ENVELOPE;
    open &= in_envelope;
    super::widgets::dialog_popup_with(
        ui,
        egui::Id::new(("groovebox_env_dialog", salt, pad)),
        &mut open,
        anchor,
        ENV_VIEW_SIZE.x,
        |ui| {
            ui.label(format!("Pad {} envelope", pad + 1));
            let peaks = pad_peaks(ui.ctx(), track, pad);
            let rect = super::widgets::waveform_frame_ui(ui, ENV_VIEW_SIZE.x, ENV_VIEW_SIZE.y).rect;
            #[cfg(test)]
            test_geometry::note(ui.ctx(), format!("env_view{pad}"), rect);
            let params = pad_adsr(handle, pad);
            let envelope_secs =
                params.attack_secs + params.hold_secs + params.decay_secs + params.release_secs;
            let sample_secs = peaks.as_ref().map_or(0.0, |p| p.secs);
            let span = sample_secs.max(envelope_secs).max(0.001);
            if let Some(peaks) = &peaks {
                let width = rect.width() * (sample_secs / span);
                let sample_rect =
                    egui::Rect::from_min_size(rect.min, egui::vec2(width, rect.height()));
                super::widgets::waveform_peaks_ui(
                    ui,
                    sample_rect,
                    &peaks.peaks,
                    ui.visuals().weak_text_color(),
                );
            }
            let release_at = params.attack_secs + params.hold_secs + params.decay_secs;
            let points: Vec<super::widgets::EnvelopePoint> = super::widgets::envelope_curve_points(
                params,
                envelope_secs.max(0.001),
                release_at,
                ENV_PEAK_BUCKETS,
            )
            .into_iter()
            .map(|p| super::widgets::EnvelopePoint {
                x: p.x * envelope_secs.max(0.001) / span,
                level: p.level,
            })
            .collect();
            super::widgets::envelope_curve_overlay_ui(
                ui,
                rect,
                &points,
                ui.visuals().selection.bg_fill,
            );
            ui.allocate_ui(egui::vec2(ENV_VIEW_SIZE.x, 0.0), |ui| {
                super::widgets::draw_adsr_knob_cluster(
                    ui,
                    handle,
                    &envelope_indices(pad),
                    salt ^ (pad << 8),
                    super::widgets::AdsrLabels::Short,
                    1.0,
                );
            });
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
}

/// Pad `pad`'s envelope as the plugin plays it: its eight params, times in ms.
fn pad_adsr(handle: &InstrumentHandle, pad: usize) -> resampling::AdsrParams {
    let [attack, attack_t, hold, decay, decay_t, sustain, release, release_t] =
        envelope_indices(pad).map(|i| handle.controls.get(i).map_or(0.0, |c| c.value.get()));
    resampling::AdsrParams {
        delay_secs: 0.0,
        // The kit plays a pad's own envelope falling exponentially.
        fall: resampling::Fall::Exponential,
        attack_secs: attack / 1000.0,
        attack_tension: attack_t,
        hold_secs: hold / 1000.0,
        decay_secs: decay / 1000.0,
        decay_tension: decay_t,
        sustain_level: sustain.clamp(0.0, 1.0),
        release_secs: release / 1000.0,
        release_tension: release_t,
    }
}

/// A pad's sample as the Env dialog draws it.
#[derive(Clone)]
struct PadPeaks {
    secs: f32,
    peaks: Arc<Vec<(f32, f32)>>,
}

/// Where one file's peaks are: still being computed on a thread of its own, or done
/// (`None` for a file that does not decode, remembered so it is not decoded every frame).
#[derive(Clone)]
enum PeaksSlot {
    Pending(Arc<std::sync::Mutex<Option<Option<PadPeaks>>>>),
    Done(Option<PadPeaks>),
}

#[cfg(test)]
pub(super) static PEAK_JOBS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Decodes `path` and buckets it, off the GUI thread (the Sampler's onset-thread shape: a
/// pad's file is not a library clip, and the panel has no handle on the clip decode
/// worker the app owns).
fn start_pad_peaks(ctx: &egui::Context, path: String) -> PeaksSlot {
    #[cfg(test)]
    PEAK_JOBS.lock().unwrap().push(path.clone());
    let slot = Arc::new(std::sync::Mutex::new(None));
    let out = slot.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let found = audio_decode::decode_mono_or_stereo(std::path::Path::new(&path))
            .ok()
            .map(|decoded| {
                let channels = usize::from(decoded.channels.max(1));
                let frames = decoded.samples.len() / channels;
                let peaks = super::widgets::compute_waveform_peaks_with(
                    frames,
                    decoded.channels,
                    ENV_PEAK_BUCKETS,
                    |ch, frame| decoded.samples[frame as usize * channels + ch],
                );
                PadPeaks {
                    secs: frames as f32 / decoded.sample_rate.max(1) as f32,
                    peaks: Arc::new(peaks),
                }
            });
        *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
        ctx.request_repaint();
    });
    PeaksSlot::Pending(slot)
}

/// The peaks of the sample on `pad`, computed once per file off the GUI thread and kept
/// in egui memory; `None` while pending, for an empty pad, or for a file that does not
/// decode (not retried until the pad's path changes).
fn pad_peaks(
    ctx: &egui::Context,
    track: &crate::audio::TrackHandle,
    pad: usize,
) -> Option<PadPeaks> {
    let path = track
        .with_clap_main_thread(|main| main.drum_pad_path(pad as u32))
        .flatten()?;
    let cache_id = egui::Id::new(("groovebox_pad_peaks", path.as_str()));
    let slot = ctx
        .data(|d| d.get_temp::<PeaksSlot>(cache_id))
        .unwrap_or_else(|| start_pad_peaks(ctx, path));
    let slot = match slot {
        PeaksSlot::Pending(shared) => {
            let landed = shared.lock().unwrap_or_else(|e| e.into_inner()).take();
            match landed {
                Some(found) => PeaksSlot::Done(found),
                None => PeaksSlot::Pending(shared),
            }
        }
        done => done,
    };
    ctx.data_mut(|d| d.insert_temp(cache_id, slot.clone()));
    match slot {
        PeaksSlot::Done(found) => found,
        PeaksSlot::Pending(_) => None,
    }
}

fn apply_row_tool(
    ctx: &egui::Context,
    ed: &mut Editor,
    i: usize,
    length: usize,
    tool: StepTool,
    salt: usize,
) {
    match tool {
        StepTool::Fill(every) => ed.change_row(i, GestureEdge::Instant, |r| {
            steps::fill(&mut r.lanes(), length, every)
        }),
        StepTool::Nudge(dir) => ed.change_row(i, GestureEdge::Instant, |r| {
            steps::nudge(&mut r.lanes(), length, dir)
        }),
        StepTool::Randomize => {
            let counter = egui::Id::new(("groovebox_randomize_count", salt));
            let count: u64 = ctx.data(|d| d.get_temp(counter)).unwrap_or(0);
            ctx.data_mut(|d| d.insert_temp(counter, count + 1));
            let mut rng = super::schrittmacher_ui::rng_for(salt as u64 ^ i as u64, count);
            ed.change_row(i, GestureEdge::Instant, |r| {
                steps::randomize(&mut r.lanes(), length, &mut rng)
            });
        }
        StepTool::Clear => ed.change_row(i, GestureEdge::Instant, |r| steps::clear(&mut r.lanes())),
        StepTool::Copy => {
            let r = &ed.working.pattern().rows[i];
            let copied = CopiedSteps {
                steps: r.steps,
                pitch: r.pitch,
                pan: r.pan,
            };
            ctx.data_mut(|d| d.insert_temp(clipboard_id(), copied));
        }
        StepTool::Paste => {
            if let Some(c) = clipboard(ctx) {
                ed.change_row(i, GestureEdge::Instant, |r| {
                    (r.steps, r.pitch, r.pan) = (c.steps, c.pitch, c.pan);
                });
            }
        }
    }
}

fn clipboard_id() -> egui::Id {
    egui::Id::new("groovebox_steps_clipboard")
}

/// A copied row's steps with their pitch and pan, shared by every Groovebox window.
#[derive(Clone, Copy, PartialEq, Debug)]
struct CopiedSteps {
    steps: [u8; MAX_STEPS],
    pitch: [i8; MAX_STEPS],
    pan: [i8; MAX_STEPS],
}

fn clipboard(ctx: &egui::Context) -> Option<CopiedSteps> {
    ctx.data(|d| d.get_temp(clipboard_id()))
}

// ------------------------------------------------------------------ audition

/// The pads sounding for a step click, each with the time its note-off is due.
fn auditions_id(salt: usize) -> egui::Id {
    egui::Id::new(("groovebox_auditions", salt))
}

/// Sounds `step` of row `i` as the pattern would play it: its velocity, pitch and pan,
/// for the row's note length at the song's tempo.
fn audition(
    ctx: &egui::Context,
    track: &crate::audio::TrackHandle,
    salt: usize,
    i: usize,
    row: &GrooveRow,
    step: usize,
    panel: &GrooveboxCtx<'_>,
) {
    let velocity = steps::played_velocity(row.steps[step], row.velocity);
    if velocity == 0 {
        return;
    }
    let note = super::drumkit_ui::pad_note(track, i);
    track.note_off(note);
    track.note_on(note, velocity);
    let pitch = row.pitch[step];
    if pitch != 0 {
        track.note_expression(note, NoteExpressionKind::Tuning, f32::from(pitch));
    }
    let pan = row.pan[step];
    if pan != 0 {
        track.note_expression(
            note,
            NoteExpressionKind::Pan,
            f32::from(pan) / f32::from(PAN_STEPS),
        );
    }
    let beats = f64::from(SIXTEENTH_BEATS) * f64::from(row.note_length.max(1));
    let seconds =
        crate::time::seconds_at_beat(beats, f64::from(panel.tempo_bpm.max(1.0))).clamp(0.05, 2.0);
    let due = ctx.input(|inp| inp.time) + seconds;
    let id = auditions_id(salt);
    let mut pending: Vec<(u8, f64)> = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    pending.retain(|(n, _)| *n != note);
    pending.push((note, due));
    ctx.data_mut(|d| d.insert_temp(id, pending));
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(seconds));
}

/// Ends each audition whose time is up, and asks for a frame at the next one.
fn release_due_auditions(ctx: &egui::Context, track: &crate::audio::TrackHandle, salt: usize) {
    let id = auditions_id(salt);
    let Some(mut pending) = ctx.data(|d| d.get_temp::<Vec<(u8, f64)>>(id)) else {
        return;
    };
    let now = ctx.input(|inp| inp.time);
    pending.retain(|&(note, due)| {
        if due <= now {
            track.note_off(note);
            false
        } else {
            true
        }
    });
    if let Some(next) = pending.iter().map(|&(_, due)| due).reduce(f64::min) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.0)));
    }
    ctx.data_mut(|d| d.insert_temp(id, pending));
}

// ------------------------------------------------------------------ measuring

/// The fewest rows the window is sized for: room for the row menu and the dropdowns to
/// open below a one-row pattern.
const MIN_WINDOW_ROWS: u8 = 6;

/// The window's content size: the panel's, never shorter than `MIN_WINDOW_ROWS` rows.
pub(crate) fn window_content_size(groovebox: &Groovebox, meter: TimeSignature) -> egui::Vec2 {
    let size = measure_panel_size(groovebox, meter);
    if groovebox.rows >= MIN_WINDOW_ROWS {
        return size;
    }
    let mut tall = groovebox.clone();
    tall.rows = MIN_WINDOW_ROWS;
    egui::vec2(size.x, measure_panel_size(&tall, meter).y)
}

/// The panel's size for `groovebox`'s rows and Length in `meter`, laid out headless on the
/// Drum Kit's probe controls (`StyleGuideAndTips.md` section 5), plus the safety margin;
/// cached per shape, since the window refits whenever a row or the Length changes.
pub(crate) fn measure_panel_size(groovebox: &Groovebox, meter: TimeSignature) -> egui::Vec2 {
    type Shape = (u8, u8, u32, u32);
    thread_local! {
        static MEASURED: std::cell::RefCell<std::collections::HashMap<Shape, egui::Vec2>> =
            Default::default();
    }
    let shape = (groovebox.rows, groovebox.length, meter.num, meter.den);
    if let Some(size) = MEASURED.with(|m| m.borrow().get(&shape).copied()) {
        return size;
    }
    let handle = super::drumkit_ui::probe_handle();
    let track = crate::audio::TrackHandle::new(1);
    let mut size = egui::Vec2::ZERO;
    // Two passes: combo boxes and the bar settle their widths on the second.
    let fonts = crate::fonts::context();
    for _ in 0..2 {
        let _ = fonts.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let panel = GrooveboxCtx {
                    meter,
                    tempo_bpm: 120.0,
                    transport_playing: false,
                    play: None,
                    app_drag: None,
                    preset_host: None,
                    track_name: "",
                    can_undo: false,
                    can_redo: false,
                };
                size = draw_panel(ui, &handle, &track, groovebox, panel).size;
            });
        });
    }
    let size = size + egui::Vec2::splat(super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN);
    MEASURED.with(|m| m.borrow_mut().insert(shape, size));
    size
}

#[cfg(test)]
pub(super) mod test_geometry {
    //! Where the panel drew its parts this frame, for the tests' pointer input.
    use eframe::egui;
    use std::collections::HashMap;

    fn id() -> egui::Id {
        egui::Id::new("groovebox_test_geometry")
    }

    pub(in crate::ui) fn clear(ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(id(), HashMap::<String, egui::Rect>::new()));
    }

    pub(in crate::ui) fn note(ctx: &egui::Context, key: String, rect: egui::Rect) {
        ctx.data_mut(|d| {
            let mut map: HashMap<String, egui::Rect> = d.get_temp(id()).unwrap_or_default();
            map.insert(key, rect);
            d.insert_temp(id(), map);
        });
    }

    pub(in crate::ui) fn get(ctx: &egui::Context, key: &str) -> egui::Rect {
        ctx.data(|d| d.get_temp::<HashMap<String, egui::Rect>>(id()))
            .and_then(|m| m.get(key).copied())
            .unwrap_or_else(|| panic!("no rect noted for {key}"))
    }
}

#[cfg(test)]
mod tests;
