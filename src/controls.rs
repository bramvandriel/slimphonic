//! The control scheme (`plans/20261019.ControlSchemes.md`): which modifier
//! bypasses snap, which one copies on a drag, which one adds to the
//! selection, what a right-click on a placed item does, and how a name is
//! renamed with the mouse, whether a double-click deletes a note, which modifier lets a
//! piano roll paint drag follow the pointer's row, which one makes a paint drag one long note
//! and which one repeats a piano roll cut on the grid. Nine choices; everything else a pane needs is a
//! query on them (`snap`, `copy_drag`, `click_mods`, `rmb_on_item`, ...), so
//! no call site reads `modifiers.alt` itself and a preset changes every
//! gesture at once. Read everywhere through [`current`], the way the theme's
//! palette is, so widgets without app access follow the scheme too.
//!
//! The model keeps itself valid: the precision and copy modifiers both act
//! during a drag, so they differ; Shift+click can rename or toggle a
//! selection, never both; the cut-repeat modifier is never the precision one, which unsnaps
//! the same cut, nor is the paint-long one, which acts in the same drag; on Linux the desktop reserves Alt with the mouse,
//! so Alt is not offered for any role (precision, copy, select) until the
//! user says it works here. A setter that would break a rule repairs the
//! other side instead of refusing, so a dialog never shows an invalid state.

use crate::settings::{stored_choice, StoredId};
use crate::track_selection::ClickMods;
use eframe::egui;
use std::sync::RwLock;

/// A modifier key as the scheme names it. `Ctrl` is egui's `command`:
/// Ctrl on Linux and Windows, Cmd on macOS.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Modifier {
    Shift,
    Ctrl,
    Alt,
}

impl Modifier {
    pub(crate) fn held(self, mods: &egui::Modifiers) -> bool {
        match self {
            Modifier::Shift => mods.shift,
            Modifier::Ctrl => mods.command,
            Modifier::Alt => mods.alt,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Modifier::Shift => "Shift",
            Modifier::Ctrl => "Ctrl",
            Modifier::Alt => "Alt",
        }
    }
}

impl StoredId for Modifier {
    const ALL: &'static [Modifier] = &[Modifier::Shift, Modifier::Ctrl, Modifier::Alt];

    fn id(self) -> &'static str {
        match self {
            Modifier::Shift => "shift",
            Modifier::Ctrl => "ctrl",
            Modifier::Alt => "alt",
        }
    }
}

/// What a right-click on a placed item (a clip, a note, an automation
/// point) does; Shift+right-click always does the other one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RmbAction {
    Delete,
    Menu,
}

impl RmbAction {
    pub(crate) fn other(self) -> RmbAction {
        match self {
            RmbAction::Delete => RmbAction::Menu,
            RmbAction::Menu => RmbAction::Delete,
        }
    }
}

impl StoredId for RmbAction {
    const ALL: &'static [RmbAction] = &[RmbAction::Delete, RmbAction::Menu];

    fn id(self) -> &'static str {
        match self {
            RmbAction::Delete => "delete",
            RmbAction::Menu => "menu",
        }
    }
}

/// What a double-click on a note in the piano roll does. A clip never takes it: a
/// double-click there opens its editor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NoteDoubleClick {
    Delete,
    Nothing,
}

impl StoredId for NoteDoubleClick {
    const ALL: &'static [NoteDoubleClick] = &[NoteDoubleClick::Delete, NoteDoubleClick::Nothing];

    fn id(self) -> &'static str {
        match self {
            NoteDoubleClick::Delete => "delete",
            NoteDoubleClick::Nothing => "nothing",
        }
    }
}

/// The mouse gesture that renames a track, clip or row; F2 and Ctrl+R rename
/// in every scheme.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RenameGesture {
    ShiftClick,
    DoubleClick,
}

impl StoredId for RenameGesture {
    const ALL: &'static [RenameGesture] = &[RenameGesture::ShiftClick, RenameGesture::DoubleClick];

    fn id(self) -> &'static str {
        match self {
            RenameGesture::ShiftClick => "shift-click",
            RenameGesture::DoubleClick => "double-click",
        }
    }
}

/// A named column of the scheme table; `Custom` is any other combination.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Preset {
    Slimphonic,
    Ableton,
    FlStudio,
    Bitwig,
    Cubase,
    Custom,
}

impl Preset {
    /// The pickable presets, in the dialog's order.
    pub(crate) const NAMED: [Preset; 5] = [
        Preset::Slimphonic,
        Preset::Ableton,
        Preset::FlStudio,
        Preset::Bitwig,
        Preset::Cubase,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Preset::Slimphonic => "Default",
            Preset::Ableton => "Ableton",
            Preset::FlStudio => "FL Studio",
            Preset::Bitwig => "Bitwig",
            Preset::Cubase => "Cubase",
            Preset::Custom => "Custom",
        }
    }
}

impl StoredId for Preset {
    const ALL: &'static [Preset] = &[
        Preset::Slimphonic,
        Preset::Ableton,
        Preset::FlStudio,
        Preset::Bitwig,
        Preset::Cubase,
        Preset::Custom,
    ];

    fn id(self) -> &'static str {
        match self {
            Preset::Slimphonic => "slimphonic",
            Preset::Ableton => "ableton",
            Preset::FlStudio => "fl-studio",
            Preset::Bitwig => "bitwig",
            Preset::Cubase => "cubase",
            Preset::Custom => "custom",
        }
    }
}

/// What a gesture means; `describe` names its binding for help texts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Intention {
    SnapBypass,
    CopyDrag,
    ToggleSelect,
    RangeSelect,
    Rename,
    DeleteItem,
    ItemMenu,
    Eraser,
    ValueDrag,
    NoteDoubleClick,
    PaintFollow,
    PaintLong,
    CutRepeat,
}

/// The nine choices. Always valid: see the module doc for the rules the
/// setters keep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Controls {
    precision: Modifier,
    copy: Modifier,
    select: Modifier,
    rmb: RmbAction,
    rename: RenameGesture,
    note_double_click: NoteDoubleClick,
    /// Held during a piano roll paint drag, each new note lands on the pointer's row instead
    /// of the row the drag began on.
    paint_follow: Modifier,
    /// Held on a piano roll Cut click, the note is cut on every grid line from the click to its
    /// end. Never the precision modifier.
    cut_repeat: Modifier,
    /// Held at a piano roll Paint press, the drag sets one note's length instead of painting a
    /// row of notes. Never the precision modifier, which acts during that drag.
    paint_long: Modifier,
    /// The user confirmed Alt+mouse reaches the app (the desktop's
    /// window-move binding was changed); only read on Linux.
    alt_mouse_ok: bool,
    /// The preset last clicked, while no row has been edited since: two
    /// presets can repair to the same choices, and this says which one the
    /// user meant.
    picked: Preset,
}

/// Whether this build is on a desktop whose window manager may reserve
/// Alt with the mouse.
pub(crate) const ALT_MOUSE_RESERVED_HERE: bool = cfg!(target_os = "linux");

impl Default for Controls {
    fn default() -> Self {
        Controls::preset(Preset::Slimphonic)
    }
}

impl Controls {
    /// The named column; `Custom` is the Slimphonic default.
    pub(crate) fn preset(preset: Preset) -> Controls {
        Controls::preset_with(preset, false)
    }

    /// The named column under the given Alt-with-the-mouse setting.
    pub(crate) fn preset_with(preset: Preset, alt_mouse_ok: bool) -> Controls {
        let mut c = Controls::preset_unrepaired(preset);
        c.alt_mouse_ok = alt_mouse_ok;
        c.repair();
        c
    }

    /// The column as the table spells it, Alt where the product uses it.
    fn preset_unrepaired(preset: Preset) -> Controls {
        let (precision, copy, select, rmb, rename, note_double_click) = match preset {
            Preset::Slimphonic | Preset::Custom => (
                Modifier::Shift,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Delete,
                RenameGesture::ShiftClick,
                NoteDoubleClick::Nothing,
            ),
            // Live: Alt = grid off, Ctrl+drag copies, Ctrl+click toggles,
            // right-click is the context menu, Ctrl+R renames, a double-click
            // deletes a note.
            Preset::Ableton => (
                Modifier::Alt,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
                NoteDoubleClick::Delete,
            ),
            // FL: Alt = snap off, Shift+drag clones, Ctrl+click selects,
            // right-click deletes.
            Preset::FlStudio => (
                Modifier::Alt,
                Modifier::Shift,
                Modifier::Ctrl,
                RmbAction::Delete,
                RenameGesture::DoubleClick,
                NoteDoubleClick::Nothing,
            ),
            // Bitwig: Shift inverts snap, Ctrl+drag copies (Alt = alias),
            // Ctrl+click toggles, right-click is the menu.
            Preset::Bitwig => (
                Modifier::Shift,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
                NoteDoubleClick::Nothing,
            ),
            // Cubase: Ctrl disables snap, Alt+drag copies, Shift+click adds.
            Preset::Cubase => (
                Modifier::Ctrl,
                Modifier::Alt,
                Modifier::Shift,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
                NoteDoubleClick::Nothing,
            ),
        };
        Controls {
            precision,
            copy,
            select,
            rmb,
            rename,
            note_double_click,
            // No DAW we model binds it: Shift in every column.
            paint_follow: Modifier::Shift,
            // Alt in every column, where the desktop lets Alt through (`repair`).
            cut_repeat: Modifier::Alt,
            // Ctrl in every column; `repair` moves it off the precision key (Cubase).
            paint_long: Modifier::Ctrl,
            alt_mouse_ok: false,
            picked: preset,
        }
    }

    /// The preset these choices are: the picked one while they still equal
    /// its (repaired) column, else a named column they equal (one that kept
    /// its Alt before one that lost it), else `Custom`.
    pub(crate) fn preset_of(&self) -> Preset {
        let equals = |p: Preset| {
            let mut column = Controls::preset_with(p, self.alt_mouse_ok);
            column.picked = self.picked;
            column == *self
        };
        std::iter::once(self.picked)
            .chain(
                Preset::NAMED
                    .into_iter()
                    .filter(|p| self.alt_replacement(*p).is_none()),
            )
            .chain(Preset::NAMED)
            .find(|p| *p != Preset::Custom && equals(*p))
            .unwrap_or(Preset::Custom)
    }

    /// The modifier that stands in for Alt in `preset` on this desktop, when
    /// the preset uses Alt and Alt with the mouse is reserved.
    pub(crate) fn alt_replacement(&self, preset: Preset) -> Option<Modifier> {
        if self.alt_press_usable() {
            return None;
        }
        let raw = Controls::preset_unrepaired(preset);
        let built = Controls::preset(preset);
        [
            (raw.precision, built.precision),
            (raw.copy, built.copy),
            (raw.select, built.select),
        ]
        .into_iter()
        .find_map(|(asked, got)| (asked == Modifier::Alt).then_some(got))
    }

    pub(crate) fn precision(&self) -> Modifier {
        self.precision
    }
    pub(crate) fn copy(&self) -> Modifier {
        self.copy
    }
    pub(crate) fn select(&self) -> Modifier {
        self.select
    }
    pub(crate) fn rmb(&self) -> RmbAction {
        self.rmb
    }
    pub(crate) fn rename(&self) -> RenameGesture {
        self.rename
    }
    pub(crate) fn note_double_click(&self) -> NoteDoubleClick {
        self.note_double_click
    }
    pub(crate) fn paint_follow(&self) -> Modifier {
        self.paint_follow
    }
    pub(crate) fn cut_repeat(&self) -> Modifier {
        self.cut_repeat
    }
    pub(crate) fn paint_long(&self) -> Modifier {
        self.paint_long
    }
    pub(crate) fn alt_mouse_ok(&self) -> bool {
        self.alt_mouse_ok
    }

    /// Whether Alt may be chosen for a modifier role (precision, copy,
    /// select): not on a reserving desktop without the user's say. Precision
    /// would technically work, being read mid-drag, but the dialog treats
    /// the three rows alike (Bram, 2026-10-24).
    pub(crate) fn alt_press_usable(&self) -> bool {
        !ALT_MOUSE_RESERVED_HERE || self.alt_mouse_ok
    }

    /// Whether `m` is offered for the precision, copy and select rows.
    pub(crate) fn press_modifier_available(&self, m: Modifier) -> bool {
        m != Modifier::Alt || self.alt_press_usable()
    }

    /// Whether the Rename row may offer Shift+click.
    pub(crate) fn rename_shift_click_available(&self) -> bool {
        self.select != Modifier::Shift
    }

    /// The precision modifier. It must differ from the copy modifier, which
    /// the copy row then gives up.
    pub(crate) fn set_precision(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            if c.copy == m {
                c.copy = c.precision;
            }
            c.precision = m;
            c.repair();
        });
    }

    pub(crate) fn set_copy(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            if c.precision == m {
                c.precision = c.copy;
            }
            c.copy = m;
            c.repair();
        });
    }

    pub(crate) fn set_select(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            c.select = m;
            c.repair();
        });
    }

    pub(crate) fn set_rmb(&mut self, action: RmbAction) {
        self.edited(|c| c.rmb = action);
    }

    /// Shift+click renames only while Shift is not the selection modifier;
    /// otherwise the request is ignored and double-click stays.
    pub(crate) fn set_rename(&mut self, gesture: RenameGesture) -> bool {
        if gesture == RenameGesture::ShiftClick && !self.rename_shift_click_available() {
            return false;
        }
        self.edited(|c| c.rename = gesture);
        true
    }

    pub(crate) fn set_note_double_click(&mut self, action: NoteDoubleClick) {
        self.edited(|c| c.note_double_click = action);
    }

    pub(crate) fn set_paint_follow(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            if c.paint_long == m {
                c.paint_long = c.paint_follow;
            }
            c.paint_follow = m;
            c.repair();
        });
    }

    /// The Paint-one-long-note modifier. Picking the precision or paint-follow key swaps.
    pub(crate) fn set_paint_long(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            if c.precision == m {
                c.precision = c.paint_long;
            }
            if c.paint_follow == m {
                c.paint_follow = c.paint_long;
            }
            c.paint_long = m;
            c.repair();
        });
    }

    /// The cut-repeat modifier. Picking the precision modifier's key swaps the two.
    pub(crate) fn set_cut_repeat(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.edited(|c| {
            if c.precision == m {
                c.precision = c.cut_repeat;
            }
            c.cut_repeat = m;
            c.repair();
        });
    }

    /// Ticking or unticking re-repairs a lit preset from its own column, so
    /// it gets its Alt back (or loses it again); other schemes are repaired
    /// where they stand.
    pub(crate) fn set_alt_mouse_ok(&mut self, ok: bool) {
        match self.preset_of() {
            Preset::Custom => {
                self.alt_mouse_ok = ok;
                self.repair();
            }
            lit => *self = Controls::preset_with(lit, ok),
        }
    }

    /// Runs a change to the rows; a change that alters one makes the scheme
    /// `Custom`.
    fn edited(&mut self, change: impl FnOnce(&mut Controls)) {
        let before = *self;
        change(self);
        if self.rows() != before.rows() {
            self.picked = Preset::Custom;
        }
    }

    fn rows(
        &self,
    ) -> (
        Modifier,
        Modifier,
        Modifier,
        RmbAction,
        RenameGesture,
        NoteDoubleClick,
        Modifier,
        Modifier,
        Modifier,
    ) {
        (
            self.precision,
            self.copy,
            self.select,
            self.rmb,
            self.rename,
            self.note_double_click,
            self.paint_follow,
            self.cut_repeat,
            self.paint_long,
        )
    }

    /// Re-establishes every rule after a change: precision and copy differ, as do precision and
    /// cut repeat;
    /// Alt leaves every role on a reserving desktop; Shift+click
    /// cannot both rename and toggle.
    fn repair(&mut self) {
        if !self.alt_press_usable() {
            if self.precision == Modifier::Alt {
                self.precision = [Modifier::Shift, Modifier::Ctrl]
                    .into_iter()
                    .find(|m| *m != self.copy)
                    .unwrap_or(Modifier::Shift);
            }
            if self.copy == Modifier::Alt {
                self.copy = [Modifier::Ctrl, Modifier::Shift]
                    .into_iter()
                    .find(|m| *m != self.precision)
                    .unwrap_or(Modifier::Ctrl);
            }
            if self.select == Modifier::Alt {
                self.select = Modifier::Ctrl;
            }
            if self.paint_follow == Modifier::Alt {
                self.paint_follow = Modifier::Shift;
            }
        }
        // After the Alt rule, so a reserved Alt lands on the first key precision leaves free.
        if self.cut_repeat == self.precision || !self.press_modifier_available(self.cut_repeat) {
            self.cut_repeat = self
                .spare_key(
                    [Modifier::Alt, Modifier::Ctrl, Modifier::Shift],
                    &[self.precision],
                )
                .unwrap_or(Modifier::Ctrl);
        }
        // Not paint follow's key either while one is free; a scheme with no third key (Cubase
        // without Alt) shares it, which costs nothing: paint follow only acts in a plain paint.
        let taken = [self.precision, self.paint_follow];
        if taken.contains(&self.paint_long) || !self.press_modifier_available(self.paint_long) {
            let order = [Modifier::Ctrl, Modifier::Alt, Modifier::Shift];
            self.paint_long = self
                .spare_key(order, &taken)
                .or_else(|| self.spare_key(order, &[self.precision]))
                .unwrap_or(Modifier::Ctrl);
        }
        if self.copy == self.precision {
            self.copy = Modifier::ALL
                .iter()
                .copied()
                .filter(|m| *m != self.precision)
                .find(|m| self.press_modifier_available(*m))
                .unwrap_or(Modifier::Ctrl);
        }
        if self.rename == RenameGesture::ShiftClick && !self.rename_shift_click_available() {
            self.rename = RenameGesture::DoubleClick;
        }
    }

    /// The first of `order` that is available and not in `taken`.
    fn spare_key(&self, order: [Modifier; 3], taken: &[Modifier]) -> Option<Modifier> {
        order
            .into_iter()
            .find(|m| !taken.contains(m) && self.press_modifier_available(*m))
    }

    // ---- queries: the only thing a pane or widget asks ----

    /// Whether a drag snaps: the setting, unless the precision modifier is
    /// held. Alt also bypasses on a reserving desktop (pressed mid-drag it
    /// reaches the app), so a user who kept the old habit is not surprised.
    pub(crate) fn snap(&self, snap_on: bool, mods: &egui::Modifiers) -> bool {
        snap_on && !self.precision.held(mods) && !(ALT_MOUSE_RESERVED_HERE && mods.alt)
    }

    /// Whether a piano roll cut snaps: as `snap`, with the cut-repeat modifier left out, so
    /// holding it (Alt bypasses snap on a reserving desktop) never unsnaps the cut.
    pub(crate) fn cut_snap(&self, snap_on: bool, mods: &egui::Modifiers) -> bool {
        let mut rest = *mods;
        match self.cut_repeat {
            Modifier::Shift => rest.shift = false,
            Modifier::Ctrl => {
                rest.ctrl = false;
                rest.command = false;
                rest.mac_cmd = false;
            }
            Modifier::Alt => rest.alt = false,
        }
        self.snap(snap_on, &rest)
    }

    /// A knob or slider in fine steps.
    pub(crate) fn fine(&self, mods: &egui::Modifiers) -> bool {
        self.precision.held(mods)
    }

    /// A drag that starts on an item leaves the original and moves a copy.
    pub(crate) fn copy_drag(&self, mods: &egui::Modifiers) -> bool {
        self.copy.held(mods)
    }

    /// The single modifier of the velocity / pan drag on a note: the one that is neither
    /// precision nor copy. `None` is the Ctrl+Shift chord, which stands in for Alt where Alt
    /// with the mouse is reserved (Ctrl+Shift is Cubase's own velocity-drag key).
    fn value_modifier(&self) -> Option<Modifier> {
        let spare = Modifier::ALL
            .iter()
            .copied()
            .find(|m| *m != self.precision && *m != self.copy)?;
        (spare != Modifier::Alt || self.alt_press_usable()).then_some(spare)
    }

    /// The value drag's keys for help texts and the dialog.
    pub(crate) fn value_keys(&self) -> &'static str {
        self.value_modifier().map_or("Ctrl+Shift", Modifier::label)
    }

    /// A drag that starts on a note sets its velocity or pan instead of moving it. Read once,
    /// at the press.
    pub(crate) fn value_drag(&self, mods: &egui::Modifiers) -> bool {
        match self.value_modifier() {
            Some(m) => m.held(mods),
            None => mods.command && mods.shift,
        }
    }

    /// The wheel over a note or a lit step sets its velocity: Alt, or Shift where the desktop
    /// keeps Alt with the mouse (Cinnamon zooms on Alt + wheel).
    pub(crate) fn velocity_wheel(&self, mods: &egui::Modifiers) -> bool {
        if self.alt_press_usable() {
            mods.alt && !mods.command
        } else {
            mods.shift && !mods.command && !mods.alt
        }
    }

    /// The velocity wheel's key for help texts and the dialog.
    pub(crate) fn velocity_wheel_key(&self) -> &'static str {
        if self.alt_press_usable() {
            "Alt"
        } else {
            "Shift"
        }
    }

    /// Whether a velocity-wheel notch is one unit: the precision modifier, unless Shift is the
    /// wheel's own key.
    pub(crate) fn velocity_wheel_fine(&self, mods: &egui::Modifiers) -> bool {
        self.alt_press_usable() && self.precision.held(mods)
    }

    /// Whether a value drag runs in fine steps: the precision modifier, which the Ctrl+Shift
    /// chord already holds, so there only Alt pressed mid-drag counts (as `snap` allows it).
    pub(crate) fn value_drag_fine(&self, mods: &egui::Modifiers) -> bool {
        let value = self.value_modifier();
        let alt_mid_drag = ALT_MOUSE_RESERVED_HERE && mods.alt && value != Some(Modifier::Alt);
        alt_mid_drag || (value.is_some() && self.precision.held(mods))
    }

    /// How a click modifies the selection. Shift alone ranges unless Shift
    /// is taken, as the selection modifier or as the rename click; then
    /// Ctrl+Shift ranges. With Ctrl selecting and a double-click renaming
    /// this is the old mapping (Ctrl toggles, Shift ranges, Ctrl+Shift
    /// adds a range); with Shift selecting, Shift toggles and Ctrl+Shift
    /// ranges; with Alt, Alt toggles and Shift ranges.
    pub(crate) fn click_mods(&self, mods: &egui::Modifiers) -> ClickMods {
        let toggle = self.select.held(mods);
        let range = if self.shift_click_taken() {
            mods.command && mods.shift
        } else {
            mods.shift
        };
        match (toggle, range) {
            (false, false) => ClickMods::Plain,
            (true, false) => ClickMods::Toggle,
            (false, true) => ClickMods::Range,
            (true, true) => {
                if self.shift_click_taken() {
                    ClickMods::Range
                } else {
                    ClickMods::AddRange
                }
            }
        }
    }

    /// Whether a Shift+click already means something (toggle, or rename),
    /// so a range needs Ctrl+Shift.
    fn shift_click_taken(&self) -> bool {
        self.select == Modifier::Shift || self.rename == RenameGesture::ShiftClick
    }

    /// A box drawn from empty space adds to the selection instead of
    /// replacing it.
    pub(crate) fn box_adds(&self, mods: &egui::Modifiers) -> bool {
        self.select.held(mods)
    }

    /// A piano roll paint drag lays its next note on the pointer's row. Read every frame.
    pub(crate) fn paint_follows(&self, mods: &egui::Modifiers) -> bool {
        self.paint_follow.held(mods)
    }

    /// A piano roll Paint press draws one note whose length the drag sets.
    pub(crate) fn paint_longs(&self, mods: &egui::Modifiers) -> bool {
        self.paint_long.held(mods)
    }

    /// A piano roll Cut click cuts on every grid line to the note's end.
    pub(crate) fn cut_repeats(&self, mods: &egui::Modifiers) -> bool {
        self.cut_repeat.held(mods)
    }

    /// What a right-click on a placed item does now: the chosen action, or
    /// the other one with Shift held.
    pub(crate) fn rmb_on_item(&self, mods: &egui::Modifiers) -> RmbAction {
        if mods.shift {
            self.rmb.other()
        } else {
            self.rmb
        }
    }

    /// Whether a right-click on a placed item deletes it now (Shift picks the other action).
    pub(crate) fn rmb_deletes(&self, mods: &egui::Modifiers) -> bool {
        self.rmb_on_item(mods) == RmbAction::Delete
    }

    /// Whether a right-button drag erases what it crosses: plain where
    /// right-click deletes, with Shift where it opens the menu.
    pub(crate) fn eraser(&self, secondary_down: bool, mods: &egui::Modifiers) -> bool {
        secondary_down && self.rmb_deletes(mods)
    }

    /// Whether a click on a name renames: `shift_click` and `double_click`
    /// are what the widget saw.
    pub(crate) fn rename_click(&self, shift_click: bool, double_click: bool) -> bool {
        match self.rename {
            RenameGesture::ShiftClick => shift_click,
            RenameGesture::DoubleClick => double_click,
        }
    }

    /// The binding's name for help texts and hovers ("Shift+click",
    /// "Ctrl-drag", "right-click").
    pub(crate) fn describe(&self, intention: Intention) -> String {
        let rmb_other = match self.rmb {
            RmbAction::Delete => ("right-click", "Shift+right-click"),
            RmbAction::Menu => ("Shift+right-click", "right-click"),
        };
        match intention {
            Intention::SnapBypass => format!("hold {} while dragging", self.precision.label()),
            Intention::CopyDrag => format!("{}-drag", self.copy.label()),
            Intention::ValueDrag => format!("{}-drag", self.value_keys()),
            Intention::ToggleSelect => format!("{}+click", self.select.label()),
            Intention::RangeSelect => {
                if self.shift_click_taken() {
                    "Ctrl+Shift+click".to_string()
                } else {
                    "Shift+click".to_string()
                }
            }
            Intention::Rename => match self.rename {
                RenameGesture::ShiftClick => "Shift+click, F2 or Ctrl+R".to_string(),
                RenameGesture::DoubleClick => "double-click, F2 or Ctrl+R".to_string(),
            },
            Intention::DeleteItem => rmb_other.0.to_string(),
            Intention::ItemMenu => rmb_other.1.to_string(),
            Intention::NoteDoubleClick => match self.note_double_click {
                NoteDoubleClick::Delete => "double-click".to_string(),
                NoteDoubleClick::Nothing => "double-click (off in this scheme)".to_string(),
            },
            Intention::PaintFollow => {
                format!("hold {} while painting", self.paint_follow.label())
            }
            Intention::PaintLong => format!("hold {} at the press", self.paint_long.label()),
            Intention::CutRepeat => format!("{}+click", self.cut_repeat.label()),
            Intention::Eraser => match self.rmb {
                RmbAction::Delete => "right-drag".to_string(),
                RmbAction::Menu => "Shift+right-drag".to_string(),
            },
        }
    }
}

/// The keys column of a shortcuts-help row: a brace token is the current
/// scheme's binding for that intention, anything else is itself.
pub(crate) fn shortcut_keys(keys: &str) -> String {
    let scheme = current();
    match keys {
        "{select}" => capitalized(&scheme.describe(Intention::ToggleSelect)),
        "{range}" => capitalized(&scheme.describe(Intention::RangeSelect)),
        "{rename}" => capitalized(&scheme.describe(Intention::Rename)),
        "{copy}" => capitalized(&scheme.describe(Intention::CopyDrag)),
        "{snap}" => capitalized(&scheme.describe(Intention::SnapBypass)),
        "{value_drag}" => capitalized(&scheme.describe(Intention::ValueDrag)),
        "{velocity_wheel}" => format!("{} + wheel", scheme.velocity_wheel_key()),
        "{note_double_click}" => capitalized(&scheme.describe(Intention::NoteDoubleClick)),
        "{delete}" => format!(
            "{} / {}",
            capitalized(&scheme.describe(Intention::DeleteItem)),
            scheme.describe(Intention::Eraser)
        ),
        "{menu}" => capitalized(&scheme.describe(Intention::ItemMenu)),
        "{paint_follow}" => capitalized(&scheme.describe(Intention::PaintFollow)),
        "{paint_long}" => capitalized(&scheme.describe(Intention::PaintLong)),
        "{cut_repeat}" => capitalized(&scheme.describe(Intention::CutRepeat)),
        "{fine_nudge}" => format!("{} + Left / Right", scheme.precision().label()),
        other => other.to_string(),
    }
}

/// `describe`'s phrases start lower-case; a sentence or a keys column needs
/// a capital.
pub(crate) fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

static CURRENT: RwLock<Controls> = RwLock::new(Controls {
    precision: Modifier::Shift,
    copy: Modifier::Ctrl,
    select: Modifier::Ctrl,
    rmb: RmbAction::Delete,
    rename: RenameGesture::ShiftClick,
    note_double_click: NoteDoubleClick::Nothing,
    paint_follow: Modifier::Shift,
    cut_repeat: if ALT_MOUSE_RESERVED_HERE {
        Modifier::Ctrl
    } else {
        Modifier::Alt
    },
    paint_long: Modifier::Ctrl,
    alt_mouse_ok: false,
    picked: Preset::Slimphonic,
});

#[cfg(test)]
thread_local! {
    static TEST_SCHEME: std::cell::Cell<Option<Controls>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `scheme` in force on this thread alone, so a test of a non-default scheme
/// never changes what a parallel test reads.
#[cfg(test)]
pub(crate) fn with_scheme<R>(scheme: Controls, f: impl FnOnce() -> R) -> R {
    let before = TEST_SCHEME.with(|s| s.replace(Some(scheme)));
    let out = f();
    TEST_SCHEME.with(|s| s.set(before));
    out
}

/// Every preset's scheme with each modifier held alone, and whether that key frees a drag from
/// the snap: the scheme's precision key, and Alt where the desktop may reserve Alt-drag.
#[cfg(test)]
pub(crate) fn snap_bypass_cases() -> Vec<(Preset, Controls, Modifier, egui::Modifiers, bool)> {
    let presets = [
        Preset::Slimphonic,
        Preset::Ableton,
        Preset::FlStudio,
        Preset::Bitwig,
        Preset::Cubase,
    ];
    let held = |m: Modifier| match m {
        Modifier::Shift => egui::Modifiers::SHIFT,
        Modifier::Ctrl => egui::Modifiers::COMMAND | egui::Modifiers::CTRL,
        Modifier::Alt => egui::Modifiers::ALT,
    };
    presets
        .into_iter()
        .flat_map(|preset| {
            let scheme = Controls::preset(preset);
            [Modifier::Shift, Modifier::Ctrl, Modifier::Alt].map(|m| {
                let frees =
                    m == scheme.precision() || (ALT_MOUSE_RESERVED_HERE && m == Modifier::Alt);
                (preset, scheme, m, held(m), frees)
            })
        })
        .collect()
}

/// The scheme in force, for every pane and widget.
pub(crate) fn current() -> Controls {
    #[cfg(test)]
    if let Some(scheme) = TEST_SCHEME.with(|s| s.get()) {
        return scheme;
    }
    *CURRENT.read().unwrap_or_else(|e| e.into_inner())
}

/// Installs a scheme (at start-up from the settings, and on every dialog
/// change, which also saves it).
pub(crate) fn set_current(controls: Controls) {
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = controls;
}

/// The on-disk shape (`settings.json`), ids rather than enum names so a
/// hand edit reads naturally.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ControlsSetting {
    pub preset: String,
    pub precision: String,
    pub copy: String,
    pub select: String,
    pub rmb: String,
    pub rename: String,
    /// Absent in a file from before the row existed: the saved preset's own value then.
    #[serde(default)]
    pub note_double_click: Option<String>,
    /// Absent in a file from before the row existed: Shift then.
    #[serde(default)]
    pub paint_follow: Option<String>,
    /// Absent in a file from before the row existed: the saved preset's own value then.
    #[serde(default)]
    pub cut_repeat: Option<String>,
    /// Absent in a file from before the row existed: the saved preset's own value then.
    #[serde(default)]
    pub paint_long: Option<String>,
    #[serde(default)]
    pub alt_mouse_ok: bool,
}

impl Controls {
    pub(crate) fn to_setting(self) -> ControlsSetting {
        ControlsSetting {
            preset: self.preset_of().id().to_string(),
            precision: self.precision.id().to_string(),
            copy: self.copy.id().to_string(),
            select: self.select.id().to_string(),
            rmb: self.rmb.id().to_string(),
            rename: self.rename.id().to_string(),
            note_double_click: Some(self.note_double_click.id().to_string()),
            paint_follow: Some(self.paint_follow.id().to_string()),
            cut_repeat: Some(self.cut_repeat.id().to_string()),
            paint_long: Some(self.paint_long.id().to_string()),
            alt_mouse_ok: self.alt_mouse_ok,
        }
    }

    /// A saved scheme; an unknown id falls back to the default for that
    /// row (and is reported), and the rules are re-established, so a
    /// hand-edited file can't produce a clash.
    pub(crate) fn from_setting(s: &ControlsSetting) -> Controls {
        let base = Controls::default();
        let picked = stored_choice("controls.preset", Some(&s.preset), Preset::Custom);
        let mut c = Controls {
            precision: stored_choice("controls.precision", Some(&s.precision), base.precision),
            copy: stored_choice("controls.copy", Some(&s.copy), base.copy),
            select: stored_choice("controls.select", Some(&s.select), base.select),
            rmb: stored_choice("controls.rmb", Some(&s.rmb), base.rmb),
            rename: stored_choice("controls.rename", Some(&s.rename), base.rename),
            note_double_click: stored_choice(
                "controls.note_double_click",
                s.note_double_click.as_deref(),
                Controls::preset_unrepaired(picked).note_double_click,
            ),
            paint_follow: stored_choice(
                "controls.paint_follow",
                s.paint_follow.as_deref(),
                base.paint_follow,
            ),
            cut_repeat: stored_choice(
                "controls.cut_repeat",
                s.cut_repeat.as_deref(),
                Controls::preset_unrepaired(picked).cut_repeat,
            ),
            paint_long: stored_choice(
                "controls.paint_long",
                s.paint_long.as_deref(),
                Controls::preset_unrepaired(picked).paint_long,
            ),
            alt_mouse_ok: s.alt_mouse_ok,
            picked,
        };
        c.repair();
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(shift: bool, ctrl: bool, alt: bool) -> egui::Modifiers {
        egui::Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: false,
            command: ctrl,
        }
    }

    fn holding(m: Modifier) -> egui::Modifiers {
        mods(
            m == Modifier::Shift,
            m == Modifier::Ctrl,
            m == Modifier::Alt,
        )
    }

    fn valid(c: &Controls) -> Result<(), String> {
        if c.precision == c.copy {
            return Err(format!("precision and copy share {:?}", c.copy));
        }
        if c.rename == RenameGesture::ShiftClick && c.select == Modifier::Shift {
            return Err("Shift+click both renames and toggles".to_string());
        }
        if !c.alt_press_usable()
            && (c.precision == Modifier::Alt
                || c.copy == Modifier::Alt
                || c.select == Modifier::Alt
                || c.paint_follow == Modifier::Alt
                || c.cut_repeat == Modifier::Alt
                || c.paint_long == Modifier::Alt)
        {
            return Err("Alt offered for a role on a reserving desktop".to_string());
        }
        if c.cut_repeat == c.precision {
            return Err(format!("precision and cut repeat share {:?}", c.precision));
        }
        if c.paint_long == c.precision {
            return Err(format!("precision and paint long share {:?}", c.precision));
        }
        Ok(())
    }

    /// Every combination a dialog can reach, by every setter, in every order
    /// of two settings, stays valid.
    #[test]
    fn every_setter_sequence_leaves_a_valid_scheme() {
        let starts: Vec<Controls> = Preset::NAMED.into_iter().map(Controls::preset).collect();
        for start in starts {
            for alt_ok in [false, true] {
                for &a in Modifier::ALL {
                    for &b in Modifier::ALL {
                        for &d in Modifier::ALL {
                            for rmb in [RmbAction::Delete, RmbAction::Menu] {
                                for rename in
                                    [RenameGesture::ShiftClick, RenameGesture::DoubleClick]
                                {
                                    let mut c = start;
                                    c.set_alt_mouse_ok(alt_ok);
                                    c.set_precision(a);
                                    valid(&c).unwrap();
                                    c.set_copy(b);
                                    valid(&c).unwrap();
                                    c.set_select(d);
                                    valid(&c).unwrap();
                                    c.set_rmb(rmb);
                                    c.set_rename(rename);
                                    valid(&c).unwrap();
                                    // And the reverse order.
                                    let mut c = start;
                                    c.set_rename(rename);
                                    c.set_select(d);
                                    c.set_copy(b);
                                    c.set_precision(a);
                                    c.set_alt_mouse_ok(alt_ok);
                                    valid(&c).unwrap();
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn presets_are_valid_and_recognised() {
        for p in Preset::NAMED {
            let c = Controls::preset(p);
            valid(&c).unwrap();
            assert_eq!(c.preset_of(), p, "{p:?}");
        }
        let mut c = Controls::preset(Preset::Bitwig);
        c.set_rmb(RmbAction::Delete);
        assert_eq!(c.preset_of(), Preset::Custom);
    }

    #[test]
    fn ableton_and_bitwig_presets_now_differ() {
        let ableton = Controls::preset(Preset::Ableton);
        let bitwig = Controls::preset(Preset::Bitwig);
        assert_eq!(ableton.note_double_click(), NoteDoubleClick::Delete);
        assert_eq!(bitwig.note_double_click(), NoteDoubleClick::Nothing);
        for p in Preset::NAMED {
            let on = Controls::preset(p).note_double_click() == NoteDoubleClick::Delete;
            assert_eq!(on, p == Preset::Ableton, "{p:?}");
        }
        // With Alt usable the two columns differ in more than that row; editing it by hand
        // makes the scheme Custom.
        let mut c = Controls::preset_with(Preset::Ableton, true);
        c.set_note_double_click(NoteDoubleClick::Nothing);
        assert_eq!(c.preset_of(), Preset::Custom);
        // Without it Ableton repairs to Bitwig's choices, and the row alone tells them apart.
        let mut c = bitwig;
        c.set_note_double_click(NoteDoubleClick::Delete);
        assert_eq!(c.preset_of(), Preset::Ableton);
    }

    #[test]
    fn a_settings_file_without_the_row_keeps_the_scheme() {
        let json = r#"{"preset":"ableton","precision":"alt","copy":"ctrl","select":"ctrl",
            "rmb":"menu","rename":"double-click","alt_mouse_ok":true}"#;
        let parsed: ControlsSetting = serde_json::from_str(json).unwrap();
        let c = Controls::from_setting(&parsed);
        assert_eq!(c, Controls::preset_with(Preset::Ableton, true));
        assert_eq!(c.preset_of(), Preset::Ableton);
    }

    #[test]
    fn the_picked_preset_survives_a_save_and_load() {
        for p in Preset::NAMED {
            for alt_ok in [false, true] {
                let c = Controls::preset_with(p, alt_ok);
                let back = Controls::from_setting(&c.to_setting());
                assert_eq!(back.preset_of(), p, "{p:?} alt_ok {alt_ok}");
            }
        }
        let mut edited = Controls::preset(Preset::Ableton);
        edited.set_rmb(RmbAction::Delete);
        let back = Controls::from_setting(&edited.to_setting());
        assert_eq!(back.preset_of(), Preset::Custom);
    }

    #[test]
    fn ticking_alt_works_restores_the_picked_presets_alt() {
        for p in [Preset::Ableton, Preset::FlStudio, Preset::Cubase] {
            let mut c = Controls::preset(p);
            c.set_alt_mouse_ok(true);
            assert_eq!(c, Controls::preset_with(p, true), "{p:?} keeps its Alt");
            assert_eq!(c.preset_of(), p);
            c.set_alt_mouse_ok(false);
            assert_eq!(c, Controls::preset(p), "{p:?} loses it again");
            assert_eq!(c.preset_of(), p);
        }
    }

    #[test]
    fn precision_and_copy_swap_rather_than_clash() {
        let mut c = Controls::default(); // precision Shift, copy Ctrl
        c.set_precision(Modifier::Ctrl);
        assert_eq!(c.precision(), Modifier::Ctrl);
        assert_eq!(c.copy(), Modifier::Shift, "the copy row took the freed key");
        c.set_copy(Modifier::Ctrl);
        assert_eq!(c.copy(), Modifier::Ctrl);
        assert_eq!(c.precision(), Modifier::Shift);
    }

    #[test]
    fn shift_cannot_both_rename_and_toggle() {
        let mut c = Controls::default(); // rename Shift+click, select Ctrl
        assert!(c.rename_shift_click_available());
        c.set_select(Modifier::Shift);
        assert_eq!(c.rename(), RenameGesture::DoubleClick, "rename gave way");
        assert!(!c.rename_shift_click_available());
        assert!(
            !c.set_rename(RenameGesture::ShiftClick),
            "refused while Shift selects"
        );
        c.set_select(Modifier::Ctrl);
        assert!(c.set_rename(RenameGesture::ShiftClick));
    }

    #[test]
    fn alt_is_kept_off_the_press_roles_on_a_reserving_desktop() {
        let mut c = Controls::default();
        c.set_alt_mouse_ok(false);
        let before = c;
        c.set_copy(Modifier::Alt);
        c.set_select(Modifier::Alt);
        if ALT_MOUSE_RESERVED_HERE {
            assert_eq!(c, before, "ignored without the user's say");
            c.set_precision(Modifier::Alt);
            assert_eq!(c, before, "precision is held to the same rule");
            c.set_alt_mouse_ok(true);
            c.set_precision(Modifier::Alt);
            c.set_copy(Modifier::Alt);
            assert_eq!(c.copy(), Modifier::Alt);
            assert_eq!(
                c.precision(),
                Modifier::Ctrl,
                "precision took the key copy gave up"
            );
            c.set_alt_mouse_ok(false);
            assert_ne!(
                c.copy(),
                Modifier::Alt,
                "repaired when the say is withdrawn"
            );
            valid(&c).unwrap();
        } else {
            assert_eq!(c.copy(), Modifier::Alt);
            assert_eq!(c.select(), Modifier::Alt);
        }
    }

    #[test]
    fn presets_holding_alt_precision_get_a_substitute_on_a_reserving_desktop() {
        if !ALT_MOUSE_RESERVED_HERE {
            return;
        }
        let ableton = Controls::preset(Preset::Ableton);
        assert_eq!(ableton.precision(), Modifier::Shift, "copy holds Ctrl");
        valid(&ableton).unwrap();
        let fl = Controls::preset(Preset::FlStudio);
        assert_eq!(fl.precision(), Modifier::Ctrl, "copy holds Shift");
        valid(&fl).unwrap();
        let mut ok = Controls::preset(Preset::Ableton);
        ok.set_alt_mouse_ok(true);
        ok.set_precision(Modifier::Alt);
        ok.set_alt_mouse_ok(false);
        assert_ne!(ok.precision(), Modifier::Alt, "withdrawn say repairs it");
        valid(&ok).unwrap();
    }

    #[test]
    fn with_the_shift_click_rename_shift_alone_is_free_and_ctrl_shift_ranges() {
        let c = Controls::default(); // rename Shift+click, select Ctrl
        assert_eq!(c.click_mods(&mods(false, false, false)), ClickMods::Plain);
        assert_eq!(c.click_mods(&mods(false, true, false)), ClickMods::Toggle);
        assert_eq!(c.click_mods(&mods(true, false, false)), ClickMods::Plain);
        assert_eq!(c.click_mods(&mods(true, true, false)), ClickMods::Range);
        assert_eq!(c.describe(Intention::RangeSelect), "Ctrl+Shift+click");
        // With a double-click renaming, the old mapping.
        let mut d = c;
        d.set_rename(RenameGesture::DoubleClick);
        assert_eq!(d.click_mods(&mods(true, false, false)), ClickMods::Range);
        assert_eq!(d.click_mods(&mods(true, true, false)), ClickMods::AddRange);
        assert_eq!(d.describe(Intention::RangeSelect), "Shift+click");
    }

    #[test]
    fn shift_as_selection_modifier_toggles_and_ctrl_shift_ranges() {
        let mut c = Controls::default();
        c.set_select(Modifier::Shift);
        assert_eq!(c.click_mods(&mods(true, false, false)), ClickMods::Toggle);
        assert_eq!(c.click_mods(&mods(true, true, false)), ClickMods::Range);
        assert_eq!(c.click_mods(&mods(false, true, false)), ClickMods::Plain);
        assert!(c.box_adds(&mods(true, false, false)));
    }

    #[test]
    fn snap_bypass_follows_the_precision_modifier() {
        let c = Controls::default(); // Shift
        assert!(c.snap(true, &mods(false, false, false)));
        assert!(!c.snap(true, &mods(true, false, false)));
        assert!(!c.snap(false, &mods(false, false, false)));
        assert!(c.fine(&mods(true, false, false)));
        assert!(!c.fine(&mods(false, true, false)));
        let mut cubase = Controls::preset(Preset::Cubase); // Ctrl
        assert!(!cubase.snap(true, &mods(false, true, false)));
        cubase.set_alt_mouse_ok(true);
        assert_eq!(
            cubase.snap(true, &mods(false, false, true)),
            !ALT_MOUSE_RESERVED_HERE,
            "Alt pressed mid-drag still bypasses on a reserving desktop"
        );
    }

    #[test]
    fn copy_drag_follows_the_copy_modifier() {
        let c = Controls::default();
        assert!(c.copy_drag(&mods(false, true, false)));
        assert!(!c.copy_drag(&mods(true, false, false)));
        let fl = Controls::preset(Preset::FlStudio);
        assert!(fl.copy_drag(&mods(true, false, false)));
    }

    #[test]
    fn velocity_wheel_is_alt_when_usable_and_shift_when_reserved() {
        let held = |shift: bool, alt: bool, ctrl: bool| egui::Modifiers {
            shift,
            alt,
            ctrl,
            command: ctrl,
            ..Default::default()
        };
        for preset in [
            Preset::Slimphonic,
            Preset::Ableton,
            Preset::FlStudio,
            Preset::Bitwig,
            Preset::Cubase,
        ] {
            for alt_ok in [true, false] {
                let c = Controls::preset_with(preset, alt_ok);
                let alt_key = c.alt_press_usable();
                let ctx = format!("{preset:?} alt_ok {alt_ok}");
                assert_eq!(
                    c.velocity_wheel(&held(false, true, false)),
                    alt_key,
                    "{ctx}"
                );
                assert_eq!(
                    c.velocity_wheel(&held(true, false, false)),
                    !alt_key,
                    "{ctx}"
                );
                assert!(!c.velocity_wheel(&held(false, false, false)), "{ctx}");
                assert!(!c.velocity_wheel(&held(false, true, true)), "{ctx}");
                assert!(
                    !c.velocity_wheel(&held(true, false, true)),
                    "{ctx}: Ctrl zooms"
                );
                assert_eq!(
                    c.velocity_wheel_key(),
                    if alt_key { "Alt" } else { "Shift" }
                );
                if !alt_key {
                    assert!(!c.velocity_wheel_fine(&held(true, false, false)), "{ctx}");
                }
            }
        }
    }

    #[test]
    fn value_drag_per_preset_and_alt_state() {
        // Plan section 3: the one modifier that is neither precision nor copy; Ctrl+Shift where
        // that is Alt and Alt with the mouse is reserved.
        let cells = [
            (Preset::Slimphonic, "Alt"),
            (Preset::Ableton, "Shift"),
            (Preset::FlStudio, "Ctrl"),
            (Preset::Bitwig, "Alt"),
            (Preset::Cubase, "Shift"),
        ];
        for (preset, usable) in cells {
            for alt_ok in [true, false] {
                let c = Controls::preset_with(preset, alt_ok);
                let reserved = ALT_MOUSE_RESERVED_HERE && !alt_ok;
                let expected = if reserved { "Ctrl+Shift" } else { usable };
                assert_eq!(c.value_keys(), expected, "{preset:?} alt_ok {alt_ok}");
                let held = |keys: &str| egui::Modifiers {
                    shift: keys.contains("Shift"),
                    command: keys.contains("Ctrl"),
                    ctrl: keys.contains("Ctrl"),
                    alt: keys.contains("Alt"),
                    ..Default::default()
                };
                assert!(c.value_drag(&held(expected)), "{preset:?} alt_ok {alt_ok}");
                assert!(!c.value_drag(&egui::Modifiers::NONE));
                if reserved {
                    let chord = held("Ctrl+Shift");
                    assert!(
                        !c.value_drag_fine(&chord),
                        "the chord holds precision already"
                    );
                    assert!(c.value_drag_fine(&egui::Modifiers { alt: true, ..chord }));
                }
            }
        }
    }

    #[test]
    fn shift_right_click_does_the_other_action_and_the_eraser_follows() {
        let mut c = Controls::default();
        assert_eq!(c.rmb_on_item(&mods(false, false, false)), RmbAction::Delete);
        assert_eq!(c.rmb_on_item(&mods(true, false, false)), RmbAction::Menu);
        assert!(c.eraser(true, &mods(false, false, false)));
        assert!(!c.eraser(true, &mods(true, false, false)));
        assert!(!c.eraser(false, &mods(false, false, false)));
        c.set_rmb(RmbAction::Menu);
        assert_eq!(c.rmb_on_item(&mods(false, false, false)), RmbAction::Menu);
        assert_eq!(c.rmb_on_item(&mods(true, false, false)), RmbAction::Delete);
        assert!(!c.eraser(true, &mods(false, false, false)));
        assert!(c.eraser(true, &mods(true, false, false)));
    }

    #[test]
    fn rename_click_follows_the_gesture() {
        let mut c = Controls::default();
        assert!(c.rename_click(true, false));
        assert!(!c.rename_click(false, true));
        c.set_rename(RenameGesture::DoubleClick);
        assert!(!c.rename_click(true, false));
        assert!(c.rename_click(false, true));
    }

    #[test]
    fn describe_names_the_users_own_bindings() {
        let c = Controls::default();
        assert_eq!(c.describe(Intention::CopyDrag), "Ctrl-drag");
        assert_eq!(c.describe(Intention::Rename), "Shift+click, F2 or Ctrl+R");
        assert_eq!(c.describe(Intention::DeleteItem), "right-click");
        assert_eq!(c.describe(Intention::ItemMenu), "Shift+right-click");
        assert_eq!(c.describe(Intention::Eraser), "right-drag");
        let mut b = Controls::preset(Preset::Bitwig);
        assert_eq!(b.describe(Intention::DeleteItem), "Shift+right-click");
        assert_eq!(b.describe(Intention::Eraser), "Shift+right-drag");
        b.set_select(Modifier::Shift);
        assert_eq!(b.describe(Intention::RangeSelect), "Ctrl+Shift+click");
    }

    #[test]
    fn setting_round_trips_and_repairs_a_bad_file() {
        for p in Preset::NAMED {
            let c = Controls::preset(p);
            let back = Controls::from_setting(&c.to_setting());
            assert_eq!(back, c, "{p:?}");
            assert_eq!(back.preset_of(), c.preset_of());
        }
        let bad = ControlsSetting {
            preset: "nope".into(),
            precision: "ctrl".into(),
            copy: "ctrl".into(),
            select: "shift".into(),
            rmb: "delete".into(),
            rename: "shift-click".into(),
            note_double_click: None,
            paint_follow: Some("nope".into()),
            cut_repeat: Some("ctrl".into()),
            paint_long: None,
            alt_mouse_ok: false,
        };
        let c = Controls::from_setting(&bad);
        valid(&c).unwrap();
        assert_eq!(c.precision(), Modifier::Ctrl);
        assert_ne!(c.copy(), Modifier::Ctrl);
        assert_eq!(c.rename(), RenameGesture::DoubleClick);
        assert_eq!(
            c.paint_follow(),
            Modifier::Shift,
            "an unknown id falls back"
        );
        let json = serde_json::to_string(&Controls::default().to_setting()).unwrap();
        let parsed: ControlsSetting = serde_json::from_str(&json).unwrap();
        assert_eq!(Controls::from_setting(&parsed), Controls::default());
    }

    #[test]
    fn paint_follows_the_paint_follow_modifier_and_round_trips() {
        let mut c = Controls::default();
        assert_eq!(c.paint_follow(), Modifier::Shift);
        assert!(c.paint_follows(&mods(true, false, false)));
        assert!(!c.paint_follows(&mods(false, true, false)));
        assert_eq!(
            c.describe(Intention::PaintFollow),
            "hold Shift while painting"
        );
        c.set_paint_follow(Modifier::Ctrl);
        assert!(c.paint_follows(&mods(false, true, false)));
        assert_eq!(c.preset_of(), Preset::Custom, "a hand edit");
        let back = Controls::from_setting(&c.to_setting());
        assert_eq!(back, c);
        // Alt only where the desktop lets it through.
        c.set_paint_follow(Modifier::Alt);
        assert_eq!(c.paint_follow() == Modifier::Alt, !ALT_MOUSE_RESERVED_HERE);
        let mut ok = Controls::default();
        ok.set_alt_mouse_ok(true);
        ok.set_paint_follow(Modifier::Alt);
        assert_eq!(ok.paint_follow(), Modifier::Alt);
        ok.set_alt_mouse_ok(false);
        valid(&ok).unwrap();
        // A file from before the row: Shift.
        let json = r#"{"preset":"slimphonic","precision":"shift","copy":"ctrl","select":"ctrl",
            "rmb":"delete","rename":"shift-click"}"#;
        let parsed: ControlsSetting = serde_json::from_str(json).unwrap();
        assert_eq!(
            Controls::from_setting(&parsed).paint_follow(),
            Modifier::Shift
        );
    }

    #[test]
    fn cut_repeat_is_alt_where_alt_works_never_the_precision_key_and_round_trips() {
        let c = Controls::default();
        let expected = if ALT_MOUSE_RESERVED_HERE {
            Modifier::Ctrl
        } else {
            Modifier::Alt
        };
        assert_eq!(
            c.cut_repeat(),
            expected,
            "the first key precision leaves free"
        );
        assert_eq!(
            Controls::preset_with(Preset::Slimphonic, true).cut_repeat(),
            Modifier::Alt
        );
        assert_eq!(
            Controls::preset_with(Preset::Ableton, true).cut_repeat(),
            Modifier::Ctrl,
            "Ableton's precision is Alt"
        );
        for p in Preset::NAMED {
            for alt_ok in [false, true] {
                valid(&Controls::preset_with(p, alt_ok)).unwrap();
            }
        }
        let mut c = Controls::default();
        assert!(c.cut_repeats(&holding(c.cut_repeat())));
        assert_eq!(
            c.describe(Intention::CutRepeat),
            format!("{}+click", c.cut_repeat().label())
        );
        // Picking the precision key swaps the two.
        let old = c.cut_repeat();
        c.set_cut_repeat(Modifier::Shift);
        assert_eq!((c.cut_repeat(), c.precision()), (Modifier::Shift, old));
        valid(&c).unwrap();
        assert_eq!(c.preset_of(), Preset::Custom, "a hand edit");
        assert_eq!(Controls::from_setting(&c.to_setting()), c);
        // Moving precision onto it moves cut repeat away.
        c.set_precision(Modifier::Shift);
        assert_ne!(c.cut_repeat(), Modifier::Shift);
        valid(&c).unwrap();
        // A file from before the row: the preset's own value.
        let json = r#"{"preset":"slimphonic","precision":"shift","copy":"ctrl","select":"ctrl",
            "rmb":"delete","rename":"shift-click"}"#;
        let parsed: ControlsSetting = serde_json::from_str(json).unwrap();
        assert_eq!(Controls::from_setting(&parsed), Controls::default());
    }

    #[test]
    fn paint_long_is_ctrl_except_where_ctrl_is_precision_and_never_the_precision_key() {
        for alt_ok in [false, true] {
            for p in Preset::NAMED {
                let c = Controls::preset_with(p, alt_ok);
                valid(&c).unwrap();
                if c.precision() == Modifier::Ctrl {
                    assert_ne!(c.paint_long(), Modifier::Ctrl, "{p:?}");
                    assert_eq!(c.paint_long() == Modifier::Alt, alt_ok, "{p:?} {alt_ok}");
                } else {
                    assert_eq!(c.paint_long(), Modifier::Ctrl, "{p:?}");
                    assert_ne!(c.paint_long(), c.paint_follow(), "{p:?}");
                }
            }
        }
        let c = Controls::preset_with(Preset::Cubase, true);
        assert_eq!(
            (c.precision(), c.paint_follow(), c.paint_long()),
            (Modifier::Ctrl, Modifier::Shift, Modifier::Alt)
        );
    }

    #[test]
    fn picking_the_precision_or_paint_follow_key_for_paint_long_swaps() {
        let mut c = Controls::default();
        assert!(c.paint_longs(&holding(Modifier::Ctrl)));
        assert_eq!(c.describe(Intention::PaintLong), "hold Ctrl at the press");
        c.set_paint_long(Modifier::Shift);
        assert_eq!(
            (c.paint_long(), c.precision(), c.paint_follow()),
            (Modifier::Shift, Modifier::Ctrl, Modifier::Ctrl)
        );
        valid(&c).unwrap();
        assert_eq!(c.preset_of(), Preset::Custom, "a hand edit");
        // The paint-follow row gives it the same swap.
        let mut c = Controls::preset_with(Preset::Slimphonic, true);
        c.set_paint_follow(Modifier::Ctrl);
        assert_eq!(
            (c.paint_follow(), c.paint_long()),
            (Modifier::Ctrl, Modifier::Alt),
            "the old paint-follow key is precision's, so it moves on to a free one"
        );
        valid(&c).unwrap();
    }

    #[test]
    fn paint_long_round_trips_and_a_bad_stored_value_repairs_to_the_default() {
        let mut c = Controls::preset_with(Preset::Slimphonic, true);
        c.set_paint_long(Modifier::Alt);
        assert_eq!(Controls::from_setting(&c.to_setting()), c);
        let mut stored = Controls::default().to_setting();
        stored.paint_long = Some("nope".into());
        assert_eq!(Controls::from_setting(&stored), Controls::default());
        stored.paint_long = Some("shift".into());
        let repaired = Controls::from_setting(&stored);
        assert_ne!(
            repaired.paint_long(),
            repaired.precision(),
            "the precision key"
        );
        valid(&repaired).unwrap();
    }

    #[test]
    fn holding_the_cut_repeat_key_never_unsnaps_a_cut() {
        for alt_ok in [false, true] {
            let c = Controls::preset_with(Preset::Slimphonic, alt_ok);
            let repeat = holding(c.cut_repeat());
            assert!(c.cut_snap(true, &repeat), "alt_ok {alt_ok}");
            assert!(!c.cut_snap(true, &holding(c.precision())));
            assert!(!c.cut_snap(false, &egui::Modifiers::NONE));
        }
    }

    #[test]
    fn capitalized_lifts_the_first_letter_only() {
        assert_eq!(capitalized("right-drag"), "Right-drag");
        assert_eq!(capitalized("Shift+right-click"), "Shift+right-click");
        assert_eq!(capitalized(""), "");
        assert_eq!(shortcut_keys("Ctrl + Z"), "Ctrl + Z");
        assert!(shortcut_keys("{delete}").contains(" / "));
    }

    #[test]
    fn the_shared_current_scheme_is_the_default_until_set() {
        // Never sets the process-wide scheme: other tests read it concurrently.
        assert_eq!(current(), Controls::default());
    }
}
