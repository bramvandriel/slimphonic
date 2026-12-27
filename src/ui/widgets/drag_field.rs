//! The one numeric drag field: a typed-or-dragged number whose slow drag follows the control
//! scheme's fine key, not egui's built-in Shift rule. `egui::DragValue::new` is built here
//! and nowhere else (`drag_value_is_built_only_by_the_shared_drag_field`).

use std::ops::RangeInclusive;

use eframe::egui;
use egui::emath::Numeric;

/// How much slower a drag runs while the scheme's fine key is held (egui's own Shift
/// factor, which this replaces).
pub(crate) const FINE_DRAG_DIVISOR: f64 = 10.0;

/// The factor every drag site multiplies its travel by: [`FINE_DRAG_DIVISOR`] slower while the
/// scheme's fine key is held, else 1. Read outside any egui closure.
pub(crate) fn fine_scale(ui: &egui::Ui) -> f32 {
    let modifiers = ui.input(|i| i.modifiers);
    if crate::controls::current().fine(&modifiers) {
        1.0 / FINE_DRAG_DIVISOR as f32
    } else {
        1.0
    }
}

/// Points a knob-like drag turned the value this frame: right and up raise it, added, as
/// egui's own number fields do, so a control at the screen's edge has room one way.
pub(crate) fn drag_amount(response: &egui::Response) -> f32 {
    let delta = response.drag_delta();
    delta.x - delta.y
}

type Formatter<'a> = Box<dyn Fn(f64, RangeInclusive<usize>) -> String + 'a>;
type Parser<'a> = Box<dyn Fn(&str) -> Option<f64> + 'a>;

/// The speed to hand egui's `DragValue` so the drag runs at `speed`, or `speed` over
/// [`FINE_DRAG_DIVISOR`] when the scheme's fine key is held. `egui_slows` is egui's own
/// rule (Shift alone, while dragging): it divides by the same factor again, so the speed is
/// multiplied back up first; the result is the wanted speed whichever key is the fine key.
pub(crate) fn egui_speed(speed: f64, fine: bool, egui_slows: bool) -> f64 {
    let wanted = if fine {
        speed / FINE_DRAG_DIVISOR
    } else {
        speed
    };
    if egui_slows {
        wanted * FINE_DRAG_DIVISOR
    } else {
        wanted
    }
}

/// A numeric field: build it, then `ui.add` it inside `flat_field` (an audit checks).
pub(crate) struct DragField<'a, Num: Numeric> {
    value: &'a mut Num,
    speed: Option<f64>,
    range: Option<RangeInclusive<f64>>,
    fixed_decimals: Option<usize>,
    suffix: Option<String>,
    formatter: Option<Formatter<'a>>,
    parser: Option<Parser<'a>>,
    update_while_editing: bool,
    reset: Option<Num>,
}

impl<'a, Num: Numeric> DragField<'a, Num> {
    pub(crate) fn new(value: &'a mut Num) -> Self {
        Self {
            value,
            speed: None,
            range: None,
            fixed_decimals: None,
            suffix: None,
            formatter: None,
            parser: None,
            update_while_editing: true,
            reset: None,
        }
    }

    /// Value change per pixel of drag.
    pub(crate) fn speed(mut self, speed: impl Into<f64>) -> Self {
        self.speed = Some(speed.into());
        self
    }

    /// The range in any number type, as egui's own `range` takes it.
    pub(crate) fn range<R: Numeric>(mut self, range: RangeInclusive<R>) -> Self {
        self.range = Some(range.start().to_f64()..=range.end().to_f64());
        self
    }

    pub(crate) fn fixed_decimals(mut self, decimals: usize) -> Self {
        self.fixed_decimals = Some(decimals);
        self
    }

    pub(crate) fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    pub(crate) fn custom_formatter(
        mut self,
        format: impl Fn(f64, RangeInclusive<usize>) -> String + 'a,
    ) -> Self {
        self.formatter = Some(Box::new(format));
        self
    }

    pub(crate) fn custom_parser(mut self, parse: impl Fn(&str) -> Option<f64> + 'a) -> Self {
        self.parser = Some(Box::new(parse));
        self
    }

    /// Whether a typed value commits per keystroke (the default) or once.
    pub(crate) fn update_while_editing(mut self, update: bool) -> Self {
        self.update_while_editing = update;
        self
    }

    /// A double-click puts the field back to `value`.
    pub(crate) fn reset_to(mut self, value: Num) -> Self {
        self.reset = Some(value);
        self
    }
}

impl<Num: Numeric> egui::Widget for DragField<'_, Num> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let Self {
            value,
            speed,
            range,
            fixed_decimals,
            suffix,
            formatter,
            parser,
            update_while_editing,
            reset,
        } = self;
        // Everything egui's rule reads is read here, before the widget, outside any closure
        // that holds the context.
        let modifiers = ui.input(|i| i.modifiers);
        let id = ui.next_auto_id();
        let egui_slows = modifiers.shift_only() && ui.ctx().is_being_dragged(id);
        let fine = crate::controls::current().fine(&modifiers);
        let speed = speed.unwrap_or(if Num::INTEGRAL { 0.25 } else { 1.0 });

        let mut drag = egui::DragValue::new(&mut *value)
            .speed(egui_speed(speed, fine, egui_slows))
            .update_while_editing(update_while_editing);
        if let Some(range) = range {
            drag = drag.range(range);
        }
        if let Some(decimals) = fixed_decimals {
            drag = drag.fixed_decimals(decimals);
        }
        if let Some(suffix) = suffix {
            drag = drag.suffix(suffix);
        }
        if let Some(format) = formatter {
            drag = drag.custom_formatter(format);
        }
        if let Some(parse) = parser {
            drag = drag.custom_parser(parse);
        }
        let mut response = ui.add(drag);
        if let (Some(to), true) = (reset, response.double_clicked()) {
            *value = to;
            response.mark_changed();
        }
        response
    }
}
