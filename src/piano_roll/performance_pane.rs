//! The performance panel: a DAW window frame (its shadow dropped to the left and below) laid
//! over the right of the piano roll's note grid where a clip's performance
//! (`midi_performance.rs`) is set, and its MIDI effects choice made; it slides in while the
//! toolbar's Performance toggle is on. A read-only view in, one edit out: `draw_panel` applies
//! the edit and opens the clip-history step, so the pane never touches the clip.

use crate::edit_history::{GestureEdge, WorkingCopy};
use crate::midi_performance::{
    Performance, StrumDirection, ARP_RANGE, CHANCE, CHANCE_DEFAULT, CHANCE_SKEW, FLAM_ABOVE,
    FLAM_LEVEL, FLAM_LEVEL_DEFAULT, FLAM_TIME, FLAM_TIME_DEFAULT, HUMANIZE_LENGTH, HUMANIZE_PAN,
    HUMANIZE_RELEASE_VELOCITY, HUMANIZE_TIMING, HUMANIZE_TUNING, HUMANIZE_VELOCITY, QUARTER_STEP,
    STRUM_SPEED, STRUM_SPEED_DEFAULT, VELOCITY_OFFSET, VELOCITY_RANGE, VELOCITY_RANGE_DEFAULT,
};
use crate::ui::widgets::{
    checkbox_ui, division_knob, dropdown, pill, pill_button, pill_toggle, value_gesture_edge,
    widget_state_scope_why, DropdownOpts, IntKnob, KnobFace, KnobFormat, KnobSize, ValueKnob,
    WidgetState, KNOB_SPACING,
};
use eframe::egui;
use std::ops::RangeInclusive;

/// The pane's width, its frame included: a section row of three knobs is 152 px (three
/// cells, 4 px gaps) inside the window frame's margins, measured with the app's fonts
/// (`a_section_row_of_three_knobs_fits_the_pane`).
pub(super) const PANE_WIDTH: f32 = 166.0;
/// One control's cell: its knob, with its caption under it; fits a caption as wide as
/// "Velocity" or "Release" in the small font (45.8 px).
pub(super) const CELL_WIDTH: f32 = 48.0;
pub(super) const KNOB_SIZE: KnobSize = KnobSize::M;
/// The Arp Rate knob's default step: the default rate's place in `GRID_OPTIONS` (1/4).
const ARP_RATE_INDEX: usize = 3;

/// The pane's frame: the DAW's window frame with its shadow mirrored to fall left and below,
/// away from the window's edge the pane sits against.
pub(super) fn pane_frame(style: &egui::Style) -> egui::Frame {
    let frame = egui::Frame::window(style);
    let shadow = frame.shadow;
    frame.shadow(egui::Shadow {
        offset: [-shadow.offset[0], shadow.offset[1]],
        ..shadow
    })
}

/// What the pane shows: the clip's settings, read-only.
#[derive(Clone, Copy)]
pub(super) struct PaneView<'a> {
    pub(super) performance: &'a Performance,
    pub(super) skips_midi_effects: bool,
    /// The song's tempo: the Timing knob's hover says its amount in milliseconds at it.
    pub(super) tempo_bpm: f32,
}

/// What the pane hands back: an edit of the clip's settings and whether Print was clicked
/// (the app writes the printed clip; the pane changes nothing for it).
pub(super) struct PaneOutput {
    pub(super) edit: Option<PaneEdit>,
    pub(super) print: bool,
}

/// The settings after this frame's edits, and how they were reached: `Begin` or `Instant`
/// opens one undo step, `Continue` extends the open one.
pub(super) struct PaneEdit {
    pub(super) performance: Performance,
    pub(super) skips_midi_effects: bool,
    pub(super) edge: GestureEdge,
}

/// What the pane edits: the performance and whether the clip skips the track's MIDI effects.
#[derive(Clone, PartialEq)]
struct Settings {
    performance: Performance,
    skips_midi_effects: bool,
}

/// The working copy of this frame's edits, changed through the two-argument closures the
/// rows are written with.
struct Editor(WorkingCopy<Settings>);

impl Editor {
    fn change(&mut self, edge: GestureEdge, change: impl FnOnce(&mut Performance, &mut bool)) {
        self.0.change(edge, |s| {
            change(&mut s.performance, &mut s.skips_midi_effects)
        });
    }
}

impl std::ops::Deref for Editor {
    type Target = Settings;
    fn deref(&self) -> &Settings {
        &self.0
    }
}

/// How long the pane takes to slide in from the window's right edge, or back out.
pub(super) const SLIDE_SECONDS: f32 = 0.15;

/// Lays the pane over the right [`PANE_WIDTH`] of what is left of `ui` below the toolbar, on
/// a layer above the grid (`Order::Middle`, the layer rule's place for an overlay inside a
/// window): a window frame as tall as its contents (scrolling when the window is shorter),
/// so it hides the notes, the playhead and the lower lanes under it and takes every pointer
/// event over it (egui's hit test and `layer_id_at` stop at the top layer). It slides in when
/// `shown` turns on and out when it turns off; its edit is returned only while `shown`. The
/// grid and its lanes keep the whole width: the returned `Ui` spans it, and notes under the
/// pane are reached by scrolling.
pub(super) fn overlay(
    ui: &mut egui::Ui,
    view: PaneView<'_>,
    shown: bool,
) -> (egui::Ui, Option<PaneOutput>) {
    let area = ui.available_rect_before_wrap();
    #[cfg(test)]
    GEOMETRY.note(ui.ctx(), "grid_area", area);
    let ctx = ui.ctx().clone();
    // egui repaints while this moves, and only then; the first frame is already in place.
    let slid_in =
        ctx.animate_bool_with_time(ui.id().with("performance_pane_slide"), shown, SLIDE_SECONDS);
    let mut output = None;
    if slid_in > 0.0 {
        let left = egui::lerp(
            ctx.content_rect().right()..=area.right() - PANE_WIDTH,
            slid_in,
        );
        // Clipped to the window by the area's own clip rect while it slides.
        let drawn = egui::Area::new(ui.id().with("performance_pane"))
            .order(egui::Order::Middle)
            .fixed_pos(egui::pos2(left, area.top()))
            .constrain(false)
            .fade_in(false)
            .show(&ctx, |ui| {
                let frame = pane_frame(ui.style());
                let margin = frame.total_margin().sum();
                let framed = frame.show(ui, |ui| {
                    ui.set_width(PANE_WIDTH - margin.x);
                    draw(ui, view, area.height() - margin.y)
                });
                #[cfg(test)]
                GEOMETRY.note(ui.ctx(), "pane", framed.response.rect);
                framed.inner
            })
            .inner;
        output = shown.then_some(drawn);
    } else {
        #[cfg(test)]
        GEOMETRY.forget(ui.ctx(), "pane");
    }
    ui.advance_cursor_after_rect(area);
    // The parent's own id, so every id the grid and its lanes derive stays what it was.
    let body = ui.new_child(
        egui::UiBuilder::new()
            .id(ui.id())
            .max_rect(area)
            .layout(*ui.layout()),
    );
    (body, output)
}

/// The pane's contents, top to bottom: one row per section (scrolling when the pane is too
/// short for them, `max_height` being all it may take), the foot (Rand and each pass, Print
/// and Init), then the checkbox for the track's MIDI effects. It shows only while the
/// performance is on: the toolbar's Performance toggle is its switch.
fn draw(ui: &mut egui::Ui, view: PaneView<'_>, max_height: f32) -> PaneOutput {
    let mut editor = Editor(WorkingCopy::new(Settings {
        performance: view.performance.clone(),
        skips_midi_effects: view.skips_midi_effects,
    }));
    let mut print = false;
    ui.spacing_mut().item_spacing = egui::vec2(KNOB_SPACING, 2.0);
    // The foot's and the checkbox's room, as the last frame drew them: the rows scroll in
    // what is left. The area's first frame is unseen, so the guess of 0 is never shown.
    let below_id = ui.id().with("below_the_rows");
    let below: f32 = ui.data(|d| d.get_temp(below_id)).unwrap_or(0.0);
    let rows_bottom = section_rows(ui, &mut editor, view.tempo_bpm, max_height - below);
    foot(ui, &mut editor, &mut print);

    let mut skips = view.skips_midi_effects;
    let checkbox = checkbox_ui(ui, &mut skips, "Ignore other MIDI effects").on_hover_text(
        "This clip's notes go straight to the instrument, around the track's MIDI effects, \
             while Performance is on.",
    );
    #[cfg(test)]
    GEOMETRY.note(ui.ctx(), "midi_effects", checkbox.rect);
    if checkbox.changed() {
        editor.change(GestureEdge::Instant, |_, m| *m = skips);
    }
    let below = ui.min_rect().bottom() - rows_bottom;
    ui.data_mut(|d| d.insert_temp(below_id, below));

    PaneOutput {
        edit: editor.0.take().map(|(s, edge)| PaneEdit {
            performance: s.performance,
            skips_midi_effects: s.skips_midi_effects,
            edge,
        }),
        print,
    }
}

/// Every section's rows, top to bottom, in a vertical scroll area as the Browser's lists are,
/// at most `max_height` high: where they all fit no bar shows. Returns where the rows end.
fn section_rows(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32, max_height: f32) -> f32 {
    let _scroll = egui::ScrollArea::vertical()
        .id_salt("performance_rows")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // Chance acts on the Arp's notes, so the two read as one block.
            arp_row(ui, editor);
            chance_row(ui, editor);
            ruler(ui, "after_chance");
            strum_row(ui, editor, tempo_bpm);
            ruler(ui, "after_strum");
            flam_row(ui, editor, tempo_bpm);
            ruler(ui, "after_flam");
            humanize_row(ui, editor, tempo_bpm);
            ruler(ui, "after_humanize");
            randomize_row(ui, editor);
            ruler(ui, "after_randomize");
            velocity_row(ui, editor);
            ruler(ui, "after_velocity");
        });
    #[cfg(test)]
    {
        GEOMETRY.note(ui.ctx(), "rows_viewport", _scroll.inner_rect);
        let content = egui::Rect::from_min_size(_scroll.inner_rect.min, _scroll.content_size);
        GEOMETRY.note(ui.ctx(), "rows_content", content);
    }
    ui.min_rect().bottom()
}

/// Humanize: Timing, Length and Release on one line.
fn humanize_row(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let section = editor.performance.humanize;
    let timing_hover = timing_hover(section.timing, tempo_bpm);
    let knobs: [Amount; 3] = [
        Amount {
            key: "humanize_timing",
            caption: "Timing",
            range: HUMANIZE_TIMING,
            suffix: "%",
            hover: &timing_hover,
            default: 0,
            field: |p| &mut p.humanize.timing,
        },
        Amount {
            key: "humanize_length",
            caption: "Length",
            range: HUMANIZE_LENGTH,
            suffix: "%",
            hover: "Length: how much longer or shorter each note may play, as a share of \
                    its own length",
            default: 0,
            field: |p| &mut p.humanize.length,
        },
        Amount {
            key: "humanize_release",
            caption: "Release",
            range: HUMANIZE_RELEASE_VELOCITY,
            suffix: "",
            hover: "Release: how far each note's release velocity may move up or down",
            default: 0,
            field: |p| &mut p.humanize.release_velocity,
        },
    ];
    section_row(
        ui,
        "Humanize",
        "Humanize: small random changes to each note, the same on every playback; Rand \
         below rolls new ones",
        |ui| {
            for knob in &knobs {
                knob.show(ui, editor);
            }
        },
    );
}

/// Randomize: Velocity, Pan and Tuning, one line. The model keeps all three in `Humanize`
/// (`humanize.velocity`, `.pan`, `.tuning`); only the pane groups them here.
fn randomize_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let knobs: [Amount; 3] = [
        Amount {
            key: "randomize_velocity",
            caption: "Velocity",
            range: HUMANIZE_VELOCITY,
            suffix: "",
            hover: "Velocity: how far each note's velocity may move up or down",
            default: 0,
            field: |p| &mut p.humanize.velocity,
        },
        Amount {
            key: "humanize_pan",
            caption: "Pan",
            range: HUMANIZE_PAN,
            suffix: "%",
            hover: "Pan: how far each note may move left or right (100% would be a whole side)",
            default: 0,
            field: |p| &mut p.humanize.pan,
        },
        Amount {
            key: "humanize_tuning",
            caption: "Tuning",
            range: HUMANIZE_TUNING,
            suffix: " ct",
            hover: "Tuning: how far each note may go sharp or flat, in cents",
            default: 0,
            field: |p| &mut p.humanize.tuning,
        },
    ];
    section_row(
        ui,
        "Randomize",
        "Randomize: each note's velocity, pan and tuning move by a small random amount, the \
         same on every playback; Rand below rolls new ones",
        |ui| {
            for knob in &knobs {
                knob.show(ui, editor);
            }
        },
    );
}

/// The Timing knob's hover: its amount as a share of the 1/4 step and as a time at the song's
/// tempo.
pub(super) fn timing_hover(percent: u8, tempo_bpm: f32) -> String {
    format!(
        "Timing: how far each note may move earlier or later, {}",
        quarter_step_share(percent, tempo_bpm)
    )
}

/// The Speed knob's hover, as Timing's.
pub(super) fn strum_speed_hover(percent: u8, tempo_bpm: f32) -> String {
    format!(
        "Speed: how long after the one before it each tone starts, {}",
        quarter_step_share(percent, tempo_bpm)
    )
}

/// Flam's Time knob's hover, as Timing's.
pub(super) fn flam_time_hover(percent: u8, tempo_bpm: f32) -> String {
    format!(
        "Time: how long before its note each grace note starts, {}",
        quarter_step_share(percent, tempo_bpm)
    )
}

/// `percent` of the 1/4 step, and that time in milliseconds at `tempo_bpm`.
fn quarter_step_share(percent: u8, tempo_bpm: f32) -> String {
    let beats = f32::from(percent) / 100.0 * QUARTER_STEP;
    let ms = crate::time::seconds_at_beat_f32(beats, tempo_bpm.max(1.0)) * 1000.0;
    format!("{percent}% of a 1/4 step (= {ms:.0} ms at {tempo_bpm:.0} BPM)")
}

/// Chance: the Chance and Skew knobs and the Protect root checkbox (captioned "Root"), one
/// line.
fn chance_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.chance;
    let chance = Amount {
        key: "chance",
        caption: "Chance",
        range: CHANCE,
        default: CHANCE_DEFAULT,
        suffix: "%",
        hover: "Chance: how likely each note is to play (100%: every note plays)",
        field: |p| &mut p.chance.chance,
    };
    section_row(
        ui,
        "Chance",
        "Chance: each note plays only with the chance set here, the same on every playback; \
         Rand below rolls new ones",
        |ui| {
            chance.show(ui, editor);

            let skew = IntKnob {
                id: ui.id().with("chance_skew"),
                min: i32::from(*CHANCE_SKEW.start()),
                max: i32::from(*CHANCE_SKEW.end()),
                default: 0,
                suffix: "",
                signed: true,
                hover: "Skew: which tones of a chord drop out first; above 0 the high ones, below \
                    0 the low ones",
                accent: ui.visuals().selection.bg_fill,
                size: KNOB_SIZE,
                value_in_centre: false,
            };
            let (changed, _rect) =
                knob_cell(ui, "Skew", |ui| skew.show(ui, i32::from(section.skew)));
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "chance_skew", _rect);
            if let Some((value, edge)) = changed {
                // `IntKnob` keeps the value within the constant's bounds, which fit an `i8`.
                editor.change(edge, |p, _| p.chance.skew = value as i8);
            }

            let mut protect = section.protect_root;
            // A checkbox without a label is at least this wide (egui's `Checkbox`).
            let box_width = ui.spacing().interact_size.y;
            // "Protect root" is wider than a cell; the hover names it in full.
            let toggle = cell(ui, CELL_WIDTH, box_width, "Root", |ui| {
                checkbox_ui(ui, &mut protect, "").on_hover_text(
                    "Protect root: never skip the root of a chord (named in the project's key)",
                )
            });
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "chance_protect_root", toggle.rect);
            if toggle.changed() {
                editor.change(GestureEdge::Instant, |p, _| p.chance.protect_root = protect);
            }
        },
    );
}

/// Arp: the pattern dropdown ("Off" first, no caption) across the row's three cells (as wide
/// as "Octave bass" needs), then the Rate and Range knobs on a second line under it.
fn arp_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.arp;
    section_row(
        ui,
        "Arp",
        "Arp: each chord is played as a pattern of steps while its tones are held",
        |ui| {
            let width = full_width(ui);
            let mut pattern = section.pattern;
            let _rect = cell(ui, width, width, "", |ui| {
                dropdown(
                    ui,
                    "arp_pattern",
                    DropdownOpts::new(section.pattern.map_or("Off", |p| p.name())).width(width),
                    |ui| {
                        let _off = ui.selectable_value(&mut pattern, None, "Off");
                        #[cfg(test)]
                        GEOMETRY.note(ui.ctx(), "arp_off", _off.rect);
                        for p in arp_patterns::Pattern::ALL {
                            let _entry = ui.selectable_value(&mut pattern, Some(p), p.name());
                            #[cfg(test)]
                            GEOMETRY.note(ui.ctx(), format!("arp_{}", p.id()), _entry.rect);
                        }
                    },
                )
                .response
                .on_hover_text(
                    "Pattern: the order each chord's tones are played in, one per step (Waltz \
                 plays the others together)",
                )
                .rect
            });
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "arp_pattern", _rect);
            if pattern != section.pattern {
                editor.change(GestureEdge::Instant, |p, _| p.arp.pattern = pattern);
            }
        },
    );
    row_line(ui, |ui| {
        let index = crate::GRID_OPTIONS
            .iter()
            .position(|&r| r == section.rate)
            .unwrap_or(ARP_RATE_INDEX);
        let id = ui.id().with("arp_rate");
        let face = KnobFace {
            fill: Some(egui::Color32::BLACK),
            ring_accent: Some(ui.visuals().selection.bg_fill),
            ..KnobFace::default()
        };
        // The value reads where the other knobs' name does; the name is in the hover.
        let reading = crate::GRID_LABELS[index];
        let (response, picked) =
            cell_reading(ui, CELL_WIDTH, KNOB_SIZE.px(), "Rate", reading, |ui| {
                let (response, picked) = division_knob(
                    ui,
                    id,
                    index,
                    &crate::GRID_LABELS,
                    ARP_RATE_INDEX,
                    KNOB_SIZE,
                    face,
                );
                let response = response.on_hover_text(
                    "Rate: how often a step plays, as the grid's division of a beat",
                );
                (response, picked)
            });
        #[cfg(test)]
        GEOMETRY.note(ui.ctx(), "arp_rate", response.rect);
        if let Some(edge) = value_gesture_edge(ui, id, &response, picked != index) {
            editor.change(edge, |p, _| p.arp.rate = crate::GRID_OPTIONS[picked]);
        }

        let range = IntKnob {
            id: ui.id().with("arp_range"),
            min: i32::from(*ARP_RANGE.start()),
            max: i32::from(*ARP_RANGE.end()),
            default: i32::from(*ARP_RANGE.start()),
            suffix: "",
            signed: false,
            hover: "Range: how many octaves the pattern climbs through",
            accent: ui.visuals().selection.bg_fill,
            size: KNOB_SIZE,
            value_in_centre: false,
        };
        let (changed, _rect) =
            knob_cell(ui, "Range", |ui| range.show(ui, i32::from(section.range)));
        #[cfg(test)]
        GEOMETRY.note(ui.ctx(), "arp_range", _rect);
        if let Some((value, edge)) = changed {
            // `IntKnob` keeps the value within the range, which fits a `u8`.
            editor.change(edge, |p, _| p.arp.range = value as u8);
        }
    });
}

/// Strum: the Direction dropdown ("Off" first) and the Speed knob, one line.
fn strum_row(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let section = editor.performance.strum;
    section_row(
        ui,
        "Strum",
        "Strum: the tones of each chord start one after the other, like a strummed guitar",
        |ui| {
            // Two knob cells wide, so "Alternate" fits and Speed sits under Humanize's third knob.
            let width = 2.0 * CELL_WIDTH + ui.spacing().item_spacing.x;
            let mut direction = section.direction;
            let _rect = cell(ui, width, width, "Direction", |ui| {
                dropdown(
                    ui,
                    "strum_direction",
                    DropdownOpts::new(section.direction.map_or("Off", |d| d.name())).width(width),
                    |ui| {
                        let _off = ui.selectable_value(&mut direction, None, "Off");
                        #[cfg(test)]
                        GEOMETRY.note(ui.ctx(), "strum_off", _off.rect);
                        for d in StrumDirection::ALL {
                            let _entry = ui.selectable_value(&mut direction, Some(d), d.name());
                            #[cfg(test)]
                            GEOMETRY.note(ui.ctx(), format!("strum_{}", d.id()), _entry.rect);
                        }
                    },
                )
                .response
                .on_hover_text(
                    "Direction: Up strums from the lowest tone, Down from the highest, Alternate \
                 turns between them chord by chord",
                )
                .rect
            });
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "strum_direction", _rect);
            if direction != section.direction {
                editor.change(GestureEdge::Instant, |p, _| p.strum.direction = direction);
            }

            let hover = strum_speed_hover(section.speed, tempo_bpm);
            let speed = IntKnob {
                id: ui.id().with("strum_speed"),
                min: i32::from(*STRUM_SPEED.start()),
                max: i32::from(*STRUM_SPEED.end()),
                default: i32::from(STRUM_SPEED_DEFAULT),
                suffix: "%",
                signed: false,
                hover: &hover,
                accent: ui.visuals().selection.bg_fill,
                size: KNOB_SIZE,
                value_in_centre: false,
            };
            let (changed, _rect) =
                knob_cell(ui, "Speed", |ui| speed.show(ui, i32::from(section.speed)));
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "strum_speed", _rect);
            if let Some((value, edge)) = changed {
                // `IntKnob` keeps the value within the range, which fits a `u8`.
                editor.change(edge, |p, _| p.strum.speed = value as u8);
            }
        },
    );
}

/// Flam: Time, Level and Above, one line; no grace notes while Time or Level is 0.
fn flam_row(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let section = editor.performance.flam;
    let time_hover = flam_time_hover(section.time, tempo_bpm);
    let knobs: [Amount; 3] = [
        Amount {
            key: "flam_time",
            caption: "Time",
            range: FLAM_TIME,
            default: FLAM_TIME_DEFAULT,
            suffix: "%",
            hover: &time_hover,
            field: |p| &mut p.flam.time,
        },
        Amount {
            key: "flam_level",
            caption: "Level",
            range: FLAM_LEVEL,
            default: FLAM_LEVEL_DEFAULT,
            suffix: "%",
            hover: "Level: each grace note's velocity, as a share of its note's",
            field: |p| &mut p.flam.level,
        },
        Amount {
            key: "flam_above",
            caption: "Above",
            range: FLAM_ABOVE,
            default: 0,
            suffix: "",
            hover: "Above: only notes with a velocity above this get a grace note (0: every \
                    note)",
            field: |p| &mut p.flam.above,
        },
    ];
    section_row(
        ui,
        "Flam",
        "Flam: a short, softer grace note just before each note, as a drummer plays a flam \
         (a Time or a Level of 0 adds none)",
        |ui| {
            for knob in &knobs {
                knob.show(ui, editor);
            }
        },
    );
}

/// One of a section's whole-number values (Chance's, Flam's, Humanize's): a knob over `field`.
struct Amount<'a> {
    /// Its key in the tests' geometry and its knob's id.
    key: &'static str,
    caption: &'static str,
    range: RangeInclusive<u8>,
    default: u8,
    suffix: &'static str,
    hover: &'a str,
    field: fn(&mut Performance) -> &mut u8,
}

impl Amount<'_> {
    fn show(&self, ui: &mut egui::Ui, editor: &mut Editor) {
        let value = *(self.field)(&mut editor.performance.clone());
        let knob = IntKnob {
            id: ui.id().with(self.key),
            min: i32::from(*self.range.start()),
            max: i32::from(*self.range.end()),
            default: i32::from(self.default),
            suffix: self.suffix,
            signed: false,
            hover: self.hover,
            accent: ui.visuals().selection.bg_fill,
            size: KNOB_SIZE,
            value_in_centre: false,
        };
        let (changed, _rect) = knob_cell(ui, self.caption, |ui| knob.show(ui, i32::from(value)));
        #[cfg(test)]
        GEOMETRY.note(ui.ctx(), self.key, _rect);
        if let Some((value, edge)) = changed {
            let field = self.field;
            // `IntKnob` keeps the value within the range, which fits a `u8`.
            editor.change(edge, |p, _| *field(p) = value as u8);
        }
    }
}

/// The pane's foot: Rand (a new seed) and each pass on one line, a ruler, then Print and Init
/// as wide as the Arp dropdown, one under the other.
fn foot(ui: &mut egui::Ui, editor: &mut Editor, print: &mut bool) {
    let vary = editor.performance.vary_per_pass;
    let _top = ui.cursor().top();
    ui.horizontal(|ui| {
        let rand = pill_button(ui, "Rand")
            .on_hover_text("New random seed. The old changes come back with undo.");
        #[cfg(test)]
        GEOMETRY.note(ui.ctx(), "rand", rand.rect);
        if rand.clicked() {
            editor.change(GestureEdge::Instant, |p, _| p.seed = xorshift::mix(p.seed));
        }
        let each_pass = pill_toggle(ui, "each pass", vary).on_hover_text(
            "A different random result on every loop pass. Off: every pass plays like the \
             first.",
        );
        #[cfg(test)]
        GEOMETRY.note(ui.ctx(), "each_pass", each_pass.rect);
        if each_pass.clicked() {
            editor.change(GestureEdge::Instant, |p, _| p.vary_per_pass = !vary);
        }
    });
    ruler(ui, "after_foot_line");
    print_button(ui, &editor.performance, print);
    init_button(ui, editor);
    #[cfg(test)]
    GEOMETRY.note(
        ui.ctx(),
        "foot",
        egui::Rect::from_min_max(
            egui::pos2(ui.min_rect().left(), _top),
            egui::pos2(ui.min_rect().right(), ui.min_rect().bottom()),
        ),
    );
    ruler(ui, "after_init");
}

/// A thin line across the content width between two blocks (`ui.separator()`, the one the
/// DAW's dialogs use). `_name` keys it in the tests' geometry.
fn ruler(ui: &mut egui::Ui, _name: &str) {
    let _line = ui.separator();
    #[cfg(test)]
    GEOMETRY.note(ui.ctx(), format!("ruler {_name}"), _line.rect);
}

/// The width of a section's three cells and the gaps between: the Arp dropdown's, and the
/// Print and Init pills'.
fn full_width(ui: &egui::Ui) -> f32 {
    3.0 * CELL_WIDTH + 2.0 * ui.spacing().item_spacing.x
}

/// A DAW button as wide as the Arp dropdown.
fn wide_pill(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let width = full_width(ui);
    pill(
        ui,
        text,
        Some(width),
        false,
        crate::theme::palette().daw_accent,
        true,
    )
}

/// The Print pill: writes the clip as it plays into plain notes, inactive while the panel
/// leaves the notes as written.
fn print_button(ui: &mut egui::Ui, performance: &Performance, print: &mut bool) {
    widget_state_scope_why(
        ui,
        WidgetState::active_if(performance.offers_print()),
        "The panel changes no note: there is nothing to print",
        |ui| {
            let _print = wide_pill(ui, "Print").on_hover_text(
                "Write this clip as it plays into a new clip of plain notes, played here \
                 instead (the original stays in the Clips tab)",
            );
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "print", _print.rect);
            *print |= _print.clicked();
        },
    );
}

/// The Init pill: every section back to its default in one undo step; the seed, each pass
/// and the checkbox stay. Inactive while every section already is.
fn init_button(ui: &mut egui::Ui, editor: &mut Editor) {
    let mut reset = editor.performance.clone();
    reset.reset_sections();
    let changes_something = reset != editor.performance;
    widget_state_scope_why(
        ui,
        WidgetState::active_if(changes_something),
        "Every section is already off",
        |ui| {
            let _init = wide_pill(ui, "Init").on_hover_text("Sets every section back to off.");
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "init", _init.rect);
            if _init.clicked() {
                editor.change(GestureEdge::Instant, |p, _| p.reset_sections());
            }
        },
    );
}

/// Velocity: Range around the clip's average velocity, then Offset.
fn velocity_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.velocity;
    section_row(
        ui,
        "Velocity",
        "Velocity: spread or squeeze the notes' velocities around their average, then shift \
         them",
        |ui| {
            let range_knob = ValueKnob {
                id: ui.id().with("velocity_range"),
                range: (*VELOCITY_RANGE.start(), *VELOCITY_RANGE.end()),
                default: VELOCITY_RANGE_DEFAULT,
                format: KnobFormat::Percent {
                    hundred_percent_at: 1.0,
                },
                hover:
                    "Range: how far each velocity moves from the clip's average (0% makes them all \
                        equal, 200% doubles their spread)",
                accent: ui.visuals().selection.bg_fill,
                size: KNOB_SIZE,
                value_in_centre: false,
                label: None,
            };
            let (changed, _rect) = knob_cell(ui, "Range", |ui| range_knob.show(ui, section.range));
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "velocity_range", _rect);
            if let Some((range, edge)) = changed {
                editor.change(edge, |p, _| p.velocity.range = range);
            }

            let offset = IntKnob {
                id: ui.id().with("velocity_offset"),
                min: i32::from(*VELOCITY_OFFSET.start()),
                max: i32::from(*VELOCITY_OFFSET.end()),
                default: 0,
                suffix: "",
                signed: true,
                hover: "Offset: added to every velocity after the Range",
                accent: ui.visuals().selection.bg_fill,
                size: KNOB_SIZE,
                value_in_centre: false,
            };
            let (changed, _rect) = knob_cell(ui, "Offset", |ui| {
                offset.show(ui, i32::from(section.offset))
            });
            #[cfg(test)]
            GEOMETRY.note(ui.ctx(), "velocity_offset", _rect);
            if let Some((value, edge)) = changed {
                // `IntKnob` keeps the value within the constant's bounds, which fit an `i8`.
                editor.change(edge, |p, _| p.velocity.offset = value as i8);
            }
        },
    );
}

/// One section: its title above (hovering says what the section does), then its `controls`
/// on one line.
fn section_row(ui: &mut egui::Ui, title: &str, hover: &str, controls: impl FnOnce(&mut egui::Ui)) {
    let _title = ui.label(title).on_hover_text(hover).rect;
    #[cfg(test)]
    {
        GEOMETRY.note(ui.ctx(), "row_title", _title);
        GEOMETRY.note(ui.ctx(), format!("{title} title"), _title);
    }
    row_line(ui, controls);
}

/// One line of a section: its `controls` side by side on one centre line, with room below
/// for the knobs' captions.
fn row_line(ui: &mut egui::Ui, controls: impl FnOnce(&mut egui::Ui)) {
    let line_height = KNOB_SIZE.px();
    let caption_height = ui.text_style_height(&egui::TextStyle::Small);
    let width = ui.available_width();
    let _line = ui.allocate_ui_with_layout(
        egui::vec2(width, line_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(line_height);
            controls(ui);
        },
    );
    // The knobs' captions hang below the line (`knob_cell`).
    ui.add_space(caption_height);
    #[cfg(test)]
    GEOMETRY.note(
        ui.ctx(),
        "row",
        _line
            .response
            .rect
            .with_max_y(_line.response.rect.bottom() + caption_height),
    );
}

/// A control's cell on a section's line: `knob` centred on the line, `caption` under it in
/// the small font. The caption sits below the line on purpose (lesson 26's stated
/// exception, a knob with its label beside it vertically), so the line's centre is the
/// knob's.
fn knob_cell<R>(ui: &mut egui::Ui, caption: &str, knob: impl FnOnce(&mut egui::Ui) -> R) -> R {
    cell(ui, CELL_WIDTH, KNOB_SIZE.px(), caption, knob)
}

/// A cell `width` wide on a section's line: `control`, `control_width` wide, centred in it on
/// the line, `caption` under it as [`knob_cell`]'s.
fn cell<R>(
    ui: &mut egui::Ui,
    width: f32,
    control_width: f32,
    caption: &str,
    control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    cell_reading(ui, width, control_width, caption, caption, control)
}

/// [`cell`] whose caption line reads `text` while `caption` names the cell (its id and its
/// test geometry): a knob that shows its value at rest in place of its name.
fn cell_reading<R>(
    ui: &mut egui::Ui,
    width: f32,
    control_width: f32,
    caption: &str,
    text: &str,
    control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let line_height = KNOB_SIZE.px();
    let (cell, _) = ui.allocate_exact_size(egui::vec2(width, line_height), egui::Sense::hover());
    let control_rect =
        egui::Rect::from_center_size(cell.center(), egui::vec2(control_width, line_height));
    let mut control_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(caption)
            .max_rect(control_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ret = control(&mut control_ui);
    let _caption = ui.painter().text(
        egui::pos2(cell.center().x, cell.bottom()),
        egui::Align2::CENTER_TOP,
        text,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    );
    #[cfg(test)]
    GEOMETRY.note(ui.ctx(), format!("{caption} caption"), _caption);
    ret
}

/// Where the pane drew its parts this frame, for the tests' pointer input.
#[cfg(test)]
pub(super) const GEOMETRY: crate::ui::test_geometry::Geometry =
    crate::ui::test_geometry::Geometry::new("performance_pane");
