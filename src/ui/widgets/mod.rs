//! Cross-panel widgets: the hand-drawn knob primitives (all funneling
//! into `knob_at_rect`), `KnobSize`/`KnobFormat`, the AHDSR knob cluster,
//! panes and pill buttons, waveform plots, and the dynamics graph.

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::metering;
use crate::name_color;
use crate::parameters;
use crate::taper::Taper;
use crate::theme;
use crate::ClapInstrumentHandle;
use dynamics_core::{GainComputer, GainMode};

mod inline_rename;
pub(crate) use inline_rename::{
    rename_popup_rect, rename_shortcut_pressed, select_all_text, InlineRename, RenameEvent,
};

mod buttons;
mod control_widgets;
mod dynamics;
mod knob;
mod mini_curve;
mod note_selector;
mod panes;
mod param_curve;
mod popups;
mod step_row;
mod tabs;
mod waveform;

pub(crate) use buttons::*;
pub(crate) use control_widgets::*;
pub(crate) use dynamics::*;
pub(crate) use knob::*;
pub(crate) use mini_curve::*;
pub(crate) use note_selector::*;
pub(crate) use panes::*;
pub(crate) use param_curve::*;
pub(crate) use popups::*;
pub(crate) use step_row::*;
pub(crate) use tabs::*;
pub(crate) use waveform::*;
