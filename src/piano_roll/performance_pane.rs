//! The performance panel: the pane laid over the right of the piano roll's note grid where a
//! clip's performance (`midi_performance.rs`) is set, and its MIDI effects choice made; it
//! slides in while the toolbar's Performance toggle is on. A read-only view in, one edit out: `draw_panel` applies the edit and opens
//! the clip-history step, so the pane never touches the clip.

use crate::edit_history::GestureEdge;
use crate::midi_performance::{
    MidiEffects, Performance, PrintKind, StrumDirection, ARP_RANGE, CHANCE, CHANCE_DEFAULT,
    CHANCE_SKEW, FLAM_ABOVE, FLAM_LEVEL, FLAM_LEVEL_DEFAULT, FLAM_TIME, FLAM_TIME_DEFAULT,
    HUMANIZE_LENGTH, HUMANIZE_PAN, HUMANIZE_RELEASE_VELOCITY, HUMANIZE_TIMING, HUMANIZE_TUNING,
    HUMANIZE_VELOCITY, QUARTER_STEP, STRUM_SPEED, STRUM_SPEED_DEFAULT, VELOCITY_OFFSET,
    VELOCITY_RANGE, VELOCITY_RANGE_DEFAULT,
};
use crate::ui::widgets::{
    checkbox_ui, dropdown, knob_gesture_edge, knob_ui_face, pill_button, pill_toggle, power_toggle,
    styled_pane, widget_state_scope, widget_state_scope_why, DropdownOpts, IntKnob, KnobFace,
    KnobFormat, KnobSize, WidgetState, PANE_LEFT_MARGIN,
};
use eframe::egui;
use std::ops::RangeInclusive;

/// The pane's width, its frame included: a section row of three knobs is 238 px (title,
/// switch 18, three cells, 4 px gaps) inside the frame's 14 + 10 px margins, measured with
/// the app's fonts (`a_section_row_of_three_knobs_fits_the_pane`).
pub(super) const PANE_WIDTH: f32 = 264.0;
/// The line on the pane's left edge, over the note grid.
pub(super) const SEPARATOR_WIDTH: f32 = 1.0;
/// A section's title column: fits the widest of the plan's titles, "Humanize" (58.8 px).
pub(super) const TITLE_WIDTH: f32 = 60.0;
/// One control's cell: its knob, with its caption under it; fits a caption as wide as
/// "Velocity" or "Release" in the small font (45.8 px).
pub(super) const CELL_WIDTH: f32 = 48.0;
pub(super) const KNOB_SIZE: KnobSize = KnobSize::L;

/// What the pane shows: the clip's settings, read-only.
#[derive(Clone, Copy)]
pub(super) struct PaneView<'a> {
    pub(super) performance: &'a Performance,
    pub(super) midi_effects: MidiEffects,
    /// The song's tempo: the Timing knob's hover says its amount in milliseconds at it.
    pub(super) tempo_bpm: f32,
    /// The "Played view" toggle: the clip's view state, not one of its settings.
    pub(super) played_view: bool,
}

/// What the pane hands back: an edit of the clip's settings, the Played view toggle's
/// state after this frame (view state: no undo step, no edit) and a Print entry picked (the
/// app writes the printed clip; the pane changes nothing for it).
pub(super) struct PaneOutput {
    pub(super) edit: Option<PaneEdit>,
    pub(super) played_view: bool,
    pub(super) print: Option<PrintKind>,
}

/// The settings after this frame's edits, and how they were reached: `Begin` or `Instant`
/// opens one undo step, `Continue` extends the open one.
pub(super) struct PaneEdit {
    pub(super) performance: Performance,
    pub(super) midi_effects: MidiEffects,
    pub(super) edge: GestureEdge,
}

/// The working copy and the edge of this frame's edits.
struct Editor {
    performance: Performance,
    midi_effects: MidiEffects,
    edge: Option<GestureEdge>,
}

impl Editor {
    /// Applies `change`; a change that alters nothing is no edit. A frame's edits fold into
    /// one, which opens an undo step if any of them did.
    fn change(
        &mut self,
        edge: GestureEdge,
        change: impl FnOnce(&mut Performance, &mut MidiEffects),
    ) {
        let before = (self.performance.clone(), self.midi_effects);
        change(&mut self.performance, &mut self.midi_effects);
        if (&self.performance, self.midi_effects) == (&before.0, before.1) {
            return;
        }
        self.edge = Some(match self.edge {
            Some(GestureEdge::Continue) | None => edge,
            Some(opened) => opened,
        });
    }
}

/// How long the pane takes to slide in from the window's right edge, or back out.
pub(super) const SLIDE_SECONDS: f32 = 0.15;

/// Lays the pane over the right [`PANE_WIDTH`] of what is left of `ui` below the toolbar, on
/// a layer above the grid (`Order::Middle`, the layer rule's place for an overlay inside a
/// window): opaque, behind a 1 px line on its left, so it hides the notes, the playhead and
/// the lower lanes under it and takes every pointer event over it (egui's hit test and
/// `layer_id_at` stop at the top layer). It slides in when `shown` turns on and out when it
/// turns off; its edit is returned only while `shown`. The grid and its lanes keep the whole
/// width: the returned `Ui` spans it, and notes under the pane are reached by scrolling.
pub(super) fn overlay(
    ui: &mut egui::Ui,
    view: PaneView<'_>,
    shown: bool,
) -> (egui::Ui, Option<PaneOutput>) {
    let area = ui.available_rect_before_wrap();
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "grid_area", area);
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
        let pane_rect = egui::Rect::from_min_size(
            egui::pos2(left, area.top()),
            egui::vec2(PANE_WIDTH, area.height()),
        );
        let cover = pane_rect.with_min_x(left - SEPARATOR_WIDTH);
        // Clipped to the window by the area's own clip rect while it slides.
        let drawn = egui::Area::new(ui.id().with("performance_pane"))
            .order(egui::Order::Middle)
            .fixed_pos(cover.min)
            .default_size(cover.size())
            .constrain(false)
            .fade_in(false)
            .show(&ctx, |ui| {
                ui.set_min_size(cover.size());
                ui.painter()
                    .rect_filled(cover, 0.0, ui.visuals().panel_fill);
                ui.painter().vline(
                    left - SEPARATOR_WIDTH / 2.0,
                    cover.y_range(),
                    egui::Stroke::new(
                        SEPARATOR_WIDTH,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ),
                );
                let mut pane_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("performance_pane")
                        .max_rect(pane_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                #[cfg(test)]
                test_geometry::note(ui.ctx(), "pane", pane_rect);
                draw(&mut pane_ui, view)
            })
            .inner;
        output = shown.then_some(drawn);
    } else {
        #[cfg(test)]
        test_geometry::forget(ui.ctx(), "pane");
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
/// short), the foot (Vary per pass, the dice and Played view) pinned at the pane's bottom, then
/// the MIDI effects checkbox. It shows only while the performance is on: the toolbar's
/// Performance toggle is its switch.
fn draw(ui: &mut egui::Ui, view: PaneView<'_>) -> PaneOutput {
    let mut editor = Editor {
        performance: view.performance.clone(),
        midi_effects: view.midi_effects,
        edge: None,
    };
    let checkbox_room = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let pane_height = (ui.available_height() - checkbox_room).max(0.0);
    let mut played_view = view.played_view;
    let mut print = None;
    styled_pane(ui, pane_height, Some(PANE_WIDTH), |ui| {
        ui.vertical(|ui| {
            // So the rows span the fixed-width pane.
            ui.set_min_width(ui.available_width());
            // The foot first, pinned at the pane's bottom; the rows take the room above it.
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                foot(ui, &mut editor, &mut played_view, &mut print);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    section_rows(ui, &mut editor, view.tempo_bpm);
                });
            });
        });
    });

    let mut follow = view.midi_effects == MidiEffects::Follow;
    // Indented to the pane's content above it.
    let checkbox = ui
        .horizontal(|ui| {
            ui.add_space(PANE_LEFT_MARGIN - ui.spacing().item_spacing.x);
            checkbox_ui(ui, &mut follow, "MIDI effects")
        })
        .inner
        .on_hover_text(
            "Unchecked: this clip's notes skip the track's MIDI effects. Takes effect once \
             MIDI effects exist.",
        );
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "midi_effects", checkbox.rect);
    if checkbox.changed() {
        editor.change(GestureEdge::Instant, |_, m| {
            *m = if follow {
                MidiEffects::Follow
            } else {
                MidiEffects::Bypass
            }
        });
    }

    let Editor {
        performance,
        midi_effects,
        edge,
    } = editor;
    PaneOutput {
        edit: edge.map(|edge| PaneEdit {
            performance,
            midi_effects,
            edge,
        }),
        played_view,
        print,
    }
}

/// Every section's row, top to bottom, in a vertical scroll area as the Browser's lists are:
/// at the window's default size they all fit and no bar shows; a shorter window scrolls them
/// under the pinned foot.
fn section_rows(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let _scroll = egui::ScrollArea::vertical()
        .id_salt("performance_rows")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            chance_row(ui, editor);
            arp_row(ui, editor);
            strum_row(ui, editor, tempo_bpm);
            flam_row(ui, editor, tempo_bpm);
            humanize_row(ui, editor, tempo_bpm);
            velocity_row(ui, editor);
        });
    #[cfg(test)]
    {
        test_geometry::note(ui.ctx(), "rows_viewport", _scroll.inner_rect);
        let content = egui::Rect::from_min_size(_scroll.inner_rect.min, _scroll.content_size);
        test_geometry::note(ui.ctx(), "rows_content", content);
    }
}

/// Humanize: six amounts on two lines of three, Timing, Length and Velocity over Release,
/// Pan and Tuning.
fn humanize_row(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let section = editor.performance.humanize;
    let timing_hover = timing_hover(section.timing, tempo_bpm);
    let first: [Amount; 3] = [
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
            key: "humanize_velocity",
            caption: "Velocity",
            range: HUMANIZE_VELOCITY,
            suffix: "",
            hover: "Velocity: how far each note's velocity may move up or down",
            default: 0,
            field: |p| &mut p.humanize.velocity,
        },
    ];
    let second: [Amount; 3] = [
        Amount {
            key: "humanize_release",
            caption: "Release",
            range: HUMANIZE_RELEASE_VELOCITY,
            suffix: "",
            hover: "Release: how far each note's release velocity may move up or down",
            default: 0,
            field: |p| &mut p.humanize.release_velocity,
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
    let switch = section_row(ui, "Humanize", section.enabled, |ui| {
        for amount in &first {
            amount.show(ui, editor);
        }
    });
    continuation_line(ui, section.enabled, |ui| {
        for amount in &second {
            amount.show(ui, editor);
        }
    });
    if switch
        .on_hover_text(
            "Humanize: small random changes to each note, the same on every playback; the \
             dice below rolls new ones",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| {
            p.humanize.enabled = !section.enabled
        });
    }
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
    let switch = section_row(ui, "Chance", section.enabled, |ui| {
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
            value_in_centre: true,
        };
        let (changed, _rect) = knob_cell(ui, "Skew", |ui| skew.show(ui, i32::from(section.skew)));
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "chance_skew", _rect);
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
        test_geometry::note(ui.ctx(), "chance_protect_root", toggle.rect);
        if toggle.changed() {
            editor.change(GestureEdge::Instant, |p, _| p.chance.protect_root = protect);
        }
    });
    if switch
        .on_hover_text(
            "Chance: each note plays only with the chance set here, the same on every playback; \
             the dice below rolls new ones",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| {
            p.chance.enabled = !section.enabled
        });
    }
}

/// Arp: the Pattern dropdown across the row's three cells (as wide as "Octave bass" needs),
/// then the Rate dropdown and the Range knob on a second line under it. Switching it on also
/// sets the clip's notes to bypass the track's MIDI effects, in the same step.
fn arp_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.arp;
    let gap = ui.spacing().item_spacing.x;
    let switch = section_row(ui, "Arp", section.enabled, |ui| {
        let width = 3.0 * CELL_WIDTH + 2.0 * gap;
        let mut pattern = section.pattern;
        let _rect = cell(ui, width, width, "Pattern", |ui| {
            dropdown(
                ui,
                "arp_pattern",
                DropdownOpts::new(section.pattern.name()).width(width),
                |ui| {
                    for p in arp_patterns::Pattern::ALL {
                        let _entry = ui.selectable_value(&mut pattern, p, p.name());
                        #[cfg(test)]
                        test_geometry::note(ui.ctx(), &format!("arp_{}", p.id()), _entry.rect);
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
        test_geometry::note(ui.ctx(), "arp_pattern", _rect);
        if pattern != section.pattern {
            editor.change(GestureEdge::Instant, |p, _| p.arp.pattern = pattern);
        }
    });
    continuation_line(ui, section.enabled, |ui| {
        // Two knob cells wide, as Strum's Direction, so Range sits under the third column.
        let width = 2.0 * CELL_WIDTH + gap;
        let mut rate = section.rate;
        let _rect = cell(ui, width, width, "Rate", |ui| {
            dropdown(
                ui,
                "arp_rate",
                DropdownOpts::new(crate::grid_option_label(section.rate)).width(width),
                |ui| {
                    for r in crate::GRID_OPTIONS {
                        let _entry = ui.selectable_value(&mut rate, r, crate::grid_option_label(r));
                        #[cfg(test)]
                        test_geometry::note(ui.ctx(), &format!("arp_rate_{r}"), _entry.rect);
                    }
                },
            )
            .response
            .on_hover_text("Rate: how often a step plays, as the grid's division of a beat")
            .rect
        });
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "arp_rate", _rect);
        if rate != section.rate {
            editor.change(GestureEdge::Instant, |p, _| p.arp.rate = rate);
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
            value_in_centre: true,
        };
        let (changed, _rect) =
            knob_cell(ui, "Range", |ui| range.show(ui, i32::from(section.range)));
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "arp_range", _rect);
        if let Some((value, edge)) = changed {
            // `IntKnob` keeps the value within the range, which fits a `u8`.
            editor.change(edge, |p, _| p.arp.range = value as u8);
        }
    });
    if switch
        .on_hover_text(
            "Arp: each chord is played as a pattern of steps while its tones are held; \
             switching it on also unchecks MIDI effects below",
        )
        .clicked()
    {
        let on = !section.enabled;
        editor.change(GestureEdge::Instant, |p, m| {
            p.arp.enabled = on;
            if on {
                *m = MidiEffects::Bypass;
            }
        });
    }
}

/// Strum: the Direction dropdown and the Speed knob, one line.
fn strum_row(ui: &mut egui::Ui, editor: &mut Editor, tempo_bpm: f32) {
    let section = editor.performance.strum;
    let switch = section_row(ui, "Strum", section.enabled, |ui| {
        // Two knob cells wide, so "Alternate" fits and Speed sits under Humanize's third knob.
        let width = 2.0 * CELL_WIDTH + ui.spacing().item_spacing.x;
        let mut direction = section.direction;
        let _rect = cell(ui, width, width, "Direction", |ui| {
            dropdown(
                ui,
                "strum_direction",
                DropdownOpts::new(section.direction.name()).width(width),
                |ui| {
                    for d in StrumDirection::ALL {
                        let _entry = ui.selectable_value(&mut direction, d, d.name());
                        #[cfg(test)]
                        test_geometry::note(ui.ctx(), &format!("strum_{}", d.id()), _entry.rect);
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
        test_geometry::note(ui.ctx(), "strum_direction", _rect);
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
            value_in_centre: true,
        };
        let (changed, _rect) =
            knob_cell(ui, "Speed", |ui| speed.show(ui, i32::from(section.speed)));
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "strum_speed", _rect);
        if let Some((value, edge)) = changed {
            // `IntKnob` keeps the value within the range, which fits a `u8`.
            editor.change(edge, |p, _| p.strum.speed = value as u8);
        }
    });
    if switch
        .on_hover_text(
            "Strum: the tones of each chord start one after the other, like a strummed guitar",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| {
            p.strum.enabled = !section.enabled
        });
    }
}

/// Flam: Time, Grace level and Above, one line.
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
    let switch = section_row(ui, "Flam", section.enabled, |ui| {
        for knob in &knobs {
            knob.show(ui, editor);
        }
    });
    if switch
        .on_hover_text(
            "Flam: a short, softer grace note just before each note, as a drummer plays a flam",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| {
            p.flam.enabled = !section.enabled
        });
    }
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
        let value = *(self.field)(&mut editor.performance);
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
            value_in_centre: true,
        };
        let (changed, _rect) = knob_cell(ui, self.caption, |ui| knob.show(ui, i32::from(value)));
        #[cfg(test)]
        test_geometry::note(ui.ctx(), self.key, _rect);
        if let Some((value, edge)) = changed {
            let field = self.field;
            // `IntKnob` keeps the value within the range, which fits a `u8`.
            editor.change(edge, |p, _| *field(p) = value as u8);
        }
    }
}

/// The pane's foot, two lines at its bottom: Vary per pass and the dice, which rolls a new
/// seed, then the Played view toggle (how the grid draws, not a setting) and the Print
/// dropdown, both inactive while the panel leaves the notes as written.
fn foot(
    ui: &mut egui::Ui,
    editor: &mut Editor,
    played_view: &mut bool,
    print: &mut Option<PrintKind>,
) {
    let vary = editor.performance.vary_per_pass;
    let neutral = editor.performance.is_neutral();
    // Laid out from the bottom up, under the rows' scroll area.
    let _foot = ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        let view_line = ui.horizontal(|ui| {
            let shown = *played_view;
            let toggle = widget_state_scope_why(
                ui,
                WidgetState::active_if(!neutral),
                "The panel changes no note: they play as written",
                |ui| {
                    pill_toggle(ui, "Played view", shown).on_hover_text(
                        "On: each note's fill shows where and how it plays, its outline where \
                         it is written",
                    )
                },
            );
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "played_view", toggle.rect);
            if toggle.clicked() {
                *played_view = !shown;
            }
            print_dropdown(ui, &editor.performance, print);
        });
        let settings_line = ui.horizontal(|ui| {
            let toggle = pill_toggle(ui, "Vary per pass", vary).on_hover_text(
                "On: each loop pass gets its own random changes. Off: every pass plays \
                 like the first",
            );
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "vary_per_pass", toggle.rect);
            if toggle.clicked() {
                editor.change(GestureEdge::Instant, |p, _| p.vary_per_pass = !vary);
            }
            let dice = pill_button(ui, "Dice").on_hover_text(
                "Roll new random changes for this clip (the old ones come back with undo)",
            );
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "dice", dice.rect);
            if dice.clicked() {
                editor.change(GestureEdge::Instant, |p, _| p.seed = xorshift::mix(p.seed));
            }
        });
        view_line.response.rect.union(settings_line.response.rect)
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "foot", _foot.inner);
}

/// The Print dropdown: "Print" writes the clip as it plays into plain notes, "Print without
/// Arp" only what Chance decided (offered while the Arp is on and Vary per pass off).
fn print_dropdown(ui: &mut egui::Ui, performance: &Performance, print: &mut Option<PrintKind>) {
    let without_arp_why = if !performance.arp.enabled {
        "The Arp is off: Print writes everything the panel plays"
    } else {
        "Vary per pass is on: each pass skips other notes, so no one copy holds them"
    };
    widget_state_scope_why(
        ui,
        WidgetState::active_if(performance.offers_print()),
        "The panel changes no note: there is nothing to print",
        |ui| {
            let _dropdown = dropdown(ui, "print", DropdownOpts::new("Print"), |ui| {
                let flat = ui.selectable_label(false, "Print").on_hover_text(
                    "Write this clip as it plays into a new clip of plain notes, played here \
                     instead (the original stays in the Clips tab)",
                );
                #[cfg(test)]
                test_geometry::note(ui.ctx(), "print_flat", flat.rect);
                if flat.clicked() {
                    *print = Some(PrintKind::Flat);
                }
                let without_arp = widget_state_scope_why(
                    ui,
                    WidgetState::active_if(performance.offers_print_without_arp()),
                    without_arp_why,
                    |ui| {
                        ui.selectable_label(false, "Print without Arp")
                            .on_hover_text(
                            "Write the notes Chance keeps into a new clip, played here instead; \
                             the Arp and the sections after it stay live",
                        )
                    },
                );
                #[cfg(test)]
                test_geometry::note(ui.ctx(), "print_without_arp", without_arp.rect);
                if without_arp.clicked() {
                    *print = Some(PrintKind::WithoutArp);
                }
            })
            .response
            .on_hover_text("Print: turn what the panel plays into notes of a new clip");
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "print", _dropdown.rect);
        },
    );
}

/// Velocity: Range around the clip's average velocity (or its stored centre, with a Reset
/// centre pill on a line of its own), then Offset.
fn velocity_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.velocity;
    let range_hover = match section.centre {
        Some(centre) => format!(
            "Range: how far each velocity moves from the centre, fixed at {centre:.1} (0% makes \
             them all equal, 200% doubles their spread)"
        ),
        None => "Range: how far each velocity moves from the clip's average (0% makes them all \
                 equal, 200% doubles their spread)"
            .to_string(),
    };
    let switch = section_row(ui, "Velocity", section.enabled, |ui| {
        let mut range = section.range;
        let id = ui.id().with("velocity_range");
        let response = knob_cell(ui, "Range", |ui| {
            knob_ui_face(
                ui,
                id,
                &mut range,
                *VELOCITY_RANGE.start(),
                *VELOCITY_RANGE.end(),
                KNOB_SIZE,
                VELOCITY_RANGE_DEFAULT,
                KnobFormat::Percent {
                    hundred_percent_at: 1.0,
                },
                knob_face(ui),
            )
            .on_hover_text(range_hover.as_str())
        });
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "velocity_range", response.rect);
        if let Some(edge) = knob_gesture_edge(ui, id, &response) {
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
            value_in_centre: true,
        };
        let (changed, _rect) = knob_cell(ui, "Offset", |ui| {
            offset.show(ui, i32::from(section.offset))
        });
        #[cfg(test)]
        test_geometry::note(ui.ctx(), "velocity_offset", _rect);
        if let Some((value, edge)) = changed {
            // `IntKnob` keeps the value within the constant's bounds, which fit an `i8`.
            editor.change(edge, |p, _| p.velocity.offset = value as i8);
        }
    });
    if let Some(centre) = section.centre {
        continuation_line(ui, section.enabled, |ui| {
            let reset = pill_button(ui, "Reset centre").on_hover_text(format!(
                "Use the average velocity of this clip's notes again; now fixed at {centre:.1}"
            ));
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "reset_centre", reset.rect);
            if reset.clicked() {
                editor.change(GestureEdge::Instant, |p, _| p.velocity.centre = None);
            }
        });
    }
    if switch
        .on_hover_text(
            "Velocity: spread or squeeze the notes' velocities around their average, then \
             shift them",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| {
            p.velocity.enabled = !section.enabled
        });
    }
}

/// The face every knob of the pane wears: the value in the centre, the DAW accent arc.
fn knob_face(ui: &egui::Ui) -> KnobFace {
    KnobFace {
        fill: Some(egui::Color32::BLACK),
        ring_accent: Some(ui.visuals().selection.bg_fill),
        no_hardware_link: true,
        value_in_centre: true,
        ..KnobFace::default()
    }
}

/// One section's row: its title, its power switch and its `controls` on one line, the
/// controls inactive while the switch is off. The switch's response, for the caller to apply.
fn section_row(
    ui: &mut egui::Ui,
    title: &str,
    on: bool,
    controls: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    row_line(
        ui,
        on,
        |ui| {
            let line_height = KNOB_SIZE.px();
            let _title = ui
                .allocate_ui_with_layout(
                    egui::vec2(TITLE_WIDTH, line_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_size(egui::vec2(TITLE_WIDTH, line_height));
                        ui.label(title).rect
                    },
                )
                .inner;
            #[cfg(test)]
            {
                test_geometry::note(ui.ctx(), "row_title", _title);
                test_geometry::note(ui.ctx(), &format!("{title} title"), _title);
            }
            let switch = power_toggle(ui, on);
            #[cfg(test)]
            {
                test_geometry::note(ui.ctx(), "row_switch", switch.rect);
                test_geometry::note(ui.ctx(), &format!("{title} switch"), switch.rect);
            }
            switch
        },
        controls,
    )
}

/// A further line of the section row above it: its `controls` under that row's, indented
/// past the title and the switch, inactive while the section is off.
fn continuation_line(ui: &mut egui::Ui, on: bool, controls: impl FnOnce(&mut egui::Ui)) {
    row_line(
        ui,
        on,
        |ui| {
            // The title's and the switch's room, allocated as they are so the gaps match.
            ui.allocate_exact_size(
                egui::vec2(TITLE_WIDTH, KNOB_SIZE.px()),
                egui::Sense::hover(),
            );
            let switch = ui.spacing().interact_size.y;
            ui.allocate_exact_size(egui::Vec2::splat(switch), egui::Sense::hover());
        },
        controls,
    );
}

/// One line of a section: `lead` (a title and switch, or the room they take), then
/// `controls` inactive unless `on`, with room below for the knobs' captions.
fn row_line<R>(
    ui: &mut egui::Ui,
    on: bool,
    lead: impl FnOnce(&mut egui::Ui) -> R,
    controls: impl FnOnce(&mut egui::Ui),
) -> R {
    let line_height = KNOB_SIZE.px();
    let caption_height = ui.text_style_height(&egui::TextStyle::Small);
    let width = ui.available_width();
    let line = ui.allocate_ui_with_layout(
        egui::vec2(width, line_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(line_height);
            let lead = lead(ui);
            widget_state_scope(ui, WidgetState::active_if(on), controls);
            lead
        },
    );
    // The knobs' captions hang below the line (`knob_cell`).
    ui.add_space(caption_height);
    #[cfg(test)]
    test_geometry::note(
        ui.ctx(),
        "row",
        line.response
            .rect
            .with_max_y(line.response.rect.bottom() + caption_height),
    );
    line.inner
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
        caption,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    );
    #[cfg(test)]
    test_geometry::note(ui.ctx(), &format!("{caption} caption"), _caption);
    ret
}

#[cfg(test)]
pub(super) mod test_geometry {
    //! Where the pane drew its parts this frame, for the tests' pointer input.
    use eframe::egui;
    use std::collections::HashMap;

    fn id() -> egui::Id {
        egui::Id::new("performance_pane_test_geometry")
    }

    pub(in crate::piano_roll) fn note(ctx: &egui::Context, key: &str, rect: egui::Rect) {
        ctx.data_mut(|d| {
            let mut map: HashMap<String, egui::Rect> = d.get_temp(id()).unwrap_or_default();
            map.insert(key.to_string(), rect);
            d.insert_temp(id(), map);
        });
    }

    /// The rect noted for `key`, if any part was ever noted under it.
    pub(in crate::piano_roll) fn try_get(ctx: &egui::Context, key: &str) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp::<HashMap<String, egui::Rect>>(id()))
            .and_then(|m| m.get(key).copied())
    }

    /// Drops what was noted for `key`: a part not drawn this frame.
    pub(in crate::piano_roll) fn forget(ctx: &egui::Context, key: &str) {
        ctx.data_mut(|d| {
            let mut map: HashMap<String, egui::Rect> = d.get_temp(id()).unwrap_or_default();
            map.remove(key);
            d.insert_temp(id(), map);
        });
    }

    pub(in crate::piano_roll) fn get(ctx: &egui::Context, key: &str) -> egui::Rect {
        ctx.data(|d| d.get_temp::<HashMap<String, egui::Rect>>(id()))
            .and_then(|m| m.get(key).copied())
            .unwrap_or_else(|| panic!("no rect noted for {key}"))
    }
}
