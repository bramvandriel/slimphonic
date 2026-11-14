//! The performance panel: the fixed pane at the right of the piano roll's note grid where a
//! clip's performance (`midi_performance.rs`) is switched on and set, and its MIDI effects
//! choice made. A read-only view in, one edit out: `draw_panel` applies the edit and opens
//! the clip-history step, so the pane never touches the clip.

use crate::edit_history::GestureEdge;
use crate::midi_performance::{
    MidiEffects, Performance, VELOCITY_OFFSET, VELOCITY_RANGE, VELOCITY_RANGE_DEFAULT,
};
use crate::ui::widgets::{
    checkbox_ui, knob_gesture_edge, knob_ui_face, power_toggle, titled_pane_with_switch,
    widget_state_scope, IntKnob, KnobFace, KnobFormat, KnobSize, WidgetState, PANE_LEFT_MARGIN,
};
use eframe::egui;

/// The pane's width, its frame included: a section row of three knobs is 238 px (title,
/// switch 18, three cells, 4 px gaps) inside the frame's 14 + 10 px margins, measured with
/// the app's fonts (`a_section_row_of_three_knobs_fits_the_pane`).
pub(super) const PANE_WIDTH: f32 = 264.0;
/// The line between the note grid and the pane.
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

/// Splits what is left of `ui` below the toolbar: with a `view`, the pane at the right
/// (full height, behind a 1 px line) and its edit; the rest, returned as the `Ui` the grid
/// and its lanes draw into. Without one (a generator clip) the grid keeps the whole width.
pub(super) fn split(ui: &mut egui::Ui, view: Option<PaneView<'_>>) -> (egui::Ui, Option<PaneEdit>) {
    let area = ui.available_rect_before_wrap();
    let mut body_rect = area;
    let mut edit = None;
    if let Some(view) = view {
        let pane_rect =
            egui::Rect::from_min_max(egui::pos2(area.right() - PANE_WIDTH, area.top()), area.max);
        body_rect.max.x = pane_rect.left() - SEPARATOR_WIDTH;
        let line_x = body_rect.right() + SEPARATOR_WIDTH / 2.0;
        ui.painter().vline(
            line_x,
            area.y_range(),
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
        edit = draw(&mut pane_ui, view);
    }
    ui.advance_cursor_after_rect(area);
    // The parent's own id, so every id the grid and its lanes derive stays what it was.
    let body = ui.new_child(
        egui::UiBuilder::new()
            .id(ui.id())
            .max_rect(body_rect)
            .layout(*ui.layout()),
    );
    (body, edit)
}

/// The pane's contents, top to bottom: the master switch in the heading, one row per
/// section, then the MIDI effects checkbox.
fn draw(ui: &mut egui::Ui, view: PaneView<'_>) -> Option<PaneEdit> {
    let mut editor = Editor {
        performance: view.performance.clone(),
        midi_effects: view.midi_effects,
        edge: None,
    };
    let checkbox_room = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let pane_height = (ui.available_height() - checkbox_room).max(0.0);
    let master_on = view.performance.enabled;
    let (_, master, ()) = titled_pane_with_switch(
        ui,
        "Performance",
        master_on,
        pane_height,
        Some(PANE_WIDTH),
        |ui| velocity_row(ui, &mut editor),
    );
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "master", master.rect);
    if master
        .on_hover_text(
            "Play this clip's notes through the sections below; off plays them as written",
        )
        .clicked()
    {
        editor.change(GestureEdge::Instant, |p, _| p.enabled = !master_on);
    }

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
    edge.map(|edge| PaneEdit {
        performance,
        midi_effects,
        edge,
    })
}

/// Velocity: Range around the clip's average velocity, then Offset.
fn velocity_row(ui: &mut egui::Ui, editor: &mut Editor) {
    let section = editor.performance.velocity;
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
            .on_hover_text(
                "Range: how far each velocity moves from the clip's average (0% makes them \
                 all equal, 200% doubles their spread)",
            )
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
/// controls inactive while the switch is off (the whole pane is while the master is). The
/// switch's response, for the caller to apply.
fn section_row(
    ui: &mut egui::Ui,
    title: &str,
    on: bool,
    controls: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let line_height = KNOB_SIZE.px();
    let caption_height = ui.text_style_height(&egui::TextStyle::Small);
    let width = ui.available_width();
    let line = ui.allocate_ui_with_layout(
        egui::vec2(width, line_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(line_height);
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
            test_geometry::note(ui.ctx(), "row_title", _title);
            let switch = power_toggle(ui, on);
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "row_switch", switch.rect);
            widget_state_scope(ui, WidgetState::active_if(on), controls);
            switch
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
    let line_height = KNOB_SIZE.px();
    let (cell, _) =
        ui.allocate_exact_size(egui::vec2(CELL_WIDTH, line_height), egui::Sense::hover());
    let knob_rect = egui::Rect::from_center_size(cell.center(), egui::Vec2::splat(KNOB_SIZE.px()));
    let mut knob_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(caption)
            .max_rect(knob_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ret = knob(&mut knob_ui);
    ui.painter().text(
        egui::pos2(cell.center().x, cell.bottom()),
        egui::Align2::CENTER_TOP,
        caption,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    );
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

    pub(in crate::piano_roll) fn get(ctx: &egui::Context, key: &str) -> egui::Rect {
        ctx.data(|d| d.get_temp::<HashMap<String, egui::Rect>>(id()))
            .and_then(|m| m.get(key).copied())
            .unwrap_or_else(|| panic!("no rect noted for {key}"))
    }
}
