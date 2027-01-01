//! Cross-panel widgets: the hand-drawn knob primitives (all funneling
//! into `knob_at_rect`), `KnobSize`/`KnobFormat`, the AHDSR knob cluster,
//! panes and pill buttons, waveform plots, the dynamics graph, the
//! param-bound pill scrollbar, the XY scope screen, and the active/
//! inactive state every standard widget has (`widget_state`).

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::metering;
use crate::name_color;
use crate::parameters;
use crate::taper::Taper;
use crate::theme;
use dynamics_core::{amount_to_ratio, ratio_to_amount, GainComputer, GainMode};

mod inline_rename;
mod value_knob;
pub(crate) use inline_rename::{
    rename_shortcut_pressed, select_all_text, InlineRename, RenameEvent,
};
pub(crate) use value_knob::{drag_gesture_edge, IntKnob, ValueKnob};

mod buttons;
mod callout;
#[cfg(test)]
mod callout_tests;
mod control_widgets;
mod correlation;
mod crop_edge;
mod cut_line;
#[cfg(test)]
mod cut_line_tests;
mod drag_field;
#[cfg(test)]
mod drag_field_tests;
mod dynamics;
mod edit_tool;
mod envelope_edit;
mod file_drop;
mod filter_field;
#[cfg(test)]
mod filter_field_tests;
mod form_row;
#[cfg(test)]
mod glow_tests;
mod icon_label;
mod knob;
#[cfg(test)]
mod knob_link_tests;
mod level_bar;
#[cfg(test)]
mod level_bar_tests;
pub(crate) mod look;
mod loudness_chart;
mod mini_curve;
#[cfg(test)]
pub(crate) mod modal_tests;
mod name_field;
#[cfg(test)]
mod name_field_tests;
mod name_tag;
#[cfg(test)]
mod name_tag_tests;
mod note_selector;
mod note_strip;
mod panes;
#[cfg(test)]
mod panes_fold_tests;
mod param_curve;
mod param_widget;
#[cfg(test)]
pub(crate) mod param_widget_tests;
mod piano_keys;
mod pill_scrollbar;
mod popups;
mod rate_control;
mod response_graph;
#[cfg(test)]
mod response_graph_tests;
mod sample_display;
#[cfg(test)]
mod sample_display_tests;
mod select_box;
mod shortcuts;
#[cfg(test)]
mod shortcuts_tests;
mod smooth_curve;
#[cfg(test)]
mod smooth_curve_tests;
mod step_audition;
mod step_row;
mod tabs;
mod waveform;
mod widget_state;
mod xy_scope;

pub(crate) use buttons::*;
pub(crate) use callout::*;
pub(crate) use control_widgets::*;
pub(crate) use correlation::*;
pub(crate) use crop_edge::paint_crop_edge;
pub(crate) use cut_line::CutLine;
pub(crate) use drag_field::{drag_amount, fine_scale, DragField};
pub(crate) use dynamics::*;
pub(crate) use edit_tool::*;
pub(crate) use envelope_edit::*;
pub(crate) use file_drop::*;
pub(crate) use filter_field::{filter_field, FilterFieldResponse};
pub(crate) use form_row::*;
pub(crate) use icon_label::*;
pub(crate) use knob::*;
pub(crate) use level_bar::{level_bar, BarColour};
pub(crate) use loudness_chart::*;
pub(crate) use mini_curve::*;
pub(crate) use name_field::*;
pub(crate) use name_tag::{name_tag, paint_name_tag, with_name_tag};
pub(crate) use note_selector::*;
pub(crate) use note_strip::{paint_note_strip, NoteStrip, NARROWEST, NOTE_STRIP_HEIGHT};
pub(crate) use panes::*;
pub(crate) use param_curve::*;
pub(crate) use param_widget::*;
pub(crate) use piano_keys::*;
pub(crate) use pill_scrollbar::*;
pub(crate) use popups::*;
pub(crate) use rate_control::*;
#[cfg(test)]
pub(crate) use response_graph::response_columns;
pub(crate) use response_graph::{blend, response_graph, sampled, GraphEdit, Spread};
pub(crate) use sample_display::*;
pub(crate) use select_box::*;
pub(crate) use shortcuts::*;
pub(crate) use smooth_curve::smooth_through;
pub(crate) use step_audition::*;
pub(crate) use step_row::*;
pub(crate) use tabs::*;
pub(crate) use waveform::*;
pub(crate) use widget_state::*;
pub(crate) use xy_scope::*;
