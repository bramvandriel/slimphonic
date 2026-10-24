//! The control scheme (`plans/20261019.ControlSchemes.md`): which modifier
//! bypasses snap, which one copies on a drag, which one adds to the
//! selection, what a right-click on a placed item does, and how a name is
//! renamed with the mouse. Five choices; everything else a pane needs is a
//! query on them (`snap`, `copy_drag`, `click_mods`, `rmb_on_item`, ...), so
//! no call site reads `modifiers.alt` itself and a preset changes every
//! gesture at once. Read everywhere through [`current`], the way the theme's
//! palette is, so widgets without app access follow the scheme too.
//!
//! The model keeps itself valid: the precision and copy modifiers both act
//! during a drag, so they differ; Shift+click can rename or toggle a
//! selection, never both; on Linux the desktop reserves Alt with the mouse,
//! so Alt is not offered for any role (precision, copy, select) until the
//! user says it works here. A setter that would break a rule repairs the
//! other side instead of refusing, so a dialog never shows an invalid state.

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
    pub(crate) const ALL: [Modifier; 3] = [Modifier::Shift, Modifier::Ctrl, Modifier::Alt];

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

    pub(crate) fn id(self) -> &'static str {
        match self {
            Modifier::Shift => "shift",
            Modifier::Ctrl => "ctrl",
            Modifier::Alt => "alt",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Modifier> {
        Modifier::ALL.into_iter().find(|m| m.id() == id)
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
    #[allow(dead_code)] // the right-click sites (C3)
    pub(crate) fn other(self) -> RmbAction {
        match self {
            RmbAction::Delete => RmbAction::Menu,
            RmbAction::Menu => RmbAction::Delete,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            RmbAction::Delete => "delete",
            RmbAction::Menu => "menu",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<RmbAction> {
        match id {
            "delete" => Some(RmbAction::Delete),
            "menu" => Some(RmbAction::Menu),
            _ => None,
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

impl RenameGesture {
    pub(crate) fn id(self) -> &'static str {
        match self {
            RenameGesture::ShiftClick => "shift-click",
            RenameGesture::DoubleClick => "double-click",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<RenameGesture> {
        match id {
            "shift-click" => Some(RenameGesture::ShiftClick),
            "double-click" => Some(RenameGesture::DoubleClick),
            _ => None,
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

    #[allow(dead_code)] // the Controls dialog (C5) draws the preset row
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

    pub(crate) fn id(self) -> &'static str {
        match self {
            Preset::Slimphonic => "slimphonic",
            Preset::Ableton => "ableton",
            Preset::FlStudio => "fl-studio",
            Preset::Bitwig => "bitwig",
            Preset::Cubase => "cubase",
            Preset::Custom => "custom",
        }
    }

    #[allow(dead_code)] // C5 reads the saved preset id back
    pub(crate) fn from_id(id: &str) -> Option<Preset> {
        Preset::NAMED
            .into_iter()
            .chain([Preset::Custom])
            .find(|p| p.id() == id)
    }
}

/// What a gesture means; `describe` names its binding for help texts.
#[allow(dead_code)] // the hover texts and the shortcuts help (C5) name every one
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Intention {
    SnapBypass,
    FineAdjust,
    CopyDrag,
    ToggleSelect,
    RangeSelect,
    AddBox,
    Rename,
    DeleteItem,
    ItemMenu,
    Eraser,
}

/// The five choices. Always valid: see the module doc for the rules the
/// setters keep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Controls {
    precision: Modifier,
    copy: Modifier,
    select: Modifier,
    rmb: RmbAction,
    rename: RenameGesture,
    /// The user confirmed Alt+mouse reaches the app (the desktop's
    /// window-move binding was changed); only read on Linux.
    alt_mouse_ok: bool,
}

/// Whether this build is on a desktop whose window manager may reserve
/// Alt with the mouse.
pub(crate) const ALT_MOUSE_RESERVED_HERE: bool = cfg!(target_os = "linux");

impl Default for Controls {
    fn default() -> Self {
        Controls::preset(Preset::Slimphonic)
    }
}

#[allow(dead_code)] // the setters and the right-click, rename and help queries arrive with C3-C5
impl Controls {
    /// The named column; `Custom` is the Slimphonic default.
    #[allow(dead_code)] // the dialog (C5) picks presets
    pub(crate) fn preset(preset: Preset) -> Controls {
        let mut c = Controls::preset_unrepaired(preset);
        c.repair();
        c
    }

    /// The column as the table spells it, Alt where the product uses it.
    fn preset_unrepaired(preset: Preset) -> Controls {
        let (precision, copy, select, rmb, rename) = match preset {
            Preset::Slimphonic | Preset::Custom => (
                Modifier::Shift,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Delete,
                RenameGesture::ShiftClick,
            ),
            // Live: Alt = grid off, Ctrl+drag copies, Ctrl+click toggles,
            // right-click is the context menu, Ctrl+R renames.
            Preset::Ableton => (
                Modifier::Alt,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
            ),
            // FL: Alt = snap off, Shift+drag clones, Ctrl+click selects,
            // right-click deletes.
            Preset::FlStudio => (
                Modifier::Alt,
                Modifier::Shift,
                Modifier::Ctrl,
                RmbAction::Delete,
                RenameGesture::DoubleClick,
            ),
            // Bitwig: Shift inverts snap, Ctrl+drag copies (Alt = alias),
            // Ctrl+click toggles, right-click is the menu.
            Preset::Bitwig => (
                Modifier::Shift,
                Modifier::Ctrl,
                Modifier::Ctrl,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
            ),
            // Cubase: Ctrl disables snap, Alt+drag copies, Shift+click adds.
            Preset::Cubase => (
                Modifier::Ctrl,
                Modifier::Alt,
                Modifier::Shift,
                RmbAction::Menu,
                RenameGesture::DoubleClick,
            ),
        };
        Controls {
            precision,
            copy,
            select,
            rmb,
            rename,
            alt_mouse_ok: false,
        }
    }

    /// The named preset these choices equal, else `Custom`. A preset whose
    /// Alt was substituted on a reserving desktop is no longer that preset.
    pub(crate) fn preset_of(&self) -> Preset {
        Preset::NAMED
            .into_iter()
            .find(|p| {
                let mut raw = Controls::preset_unrepaired(*p);
                raw.alt_mouse_ok = self.alt_mouse_ok;
                let mut other = raw;
                other.repair();
                other == raw && other == *self
            })
            .unwrap_or(Preset::Custom)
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
        if self.copy == m {
            self.copy = self.precision;
        }
        self.precision = m;
        self.repair();
    }

    pub(crate) fn set_copy(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        if self.precision == m {
            self.precision = self.copy;
        }
        self.copy = m;
        self.repair();
    }

    pub(crate) fn set_select(&mut self, m: Modifier) {
        if !self.press_modifier_available(m) {
            return;
        }
        self.select = m;
        self.repair();
    }

    pub(crate) fn set_rmb(&mut self, action: RmbAction) {
        self.rmb = action;
    }

    /// Shift+click renames only while Shift is not the selection modifier;
    /// otherwise the request is ignored and double-click stays.
    pub(crate) fn set_rename(&mut self, gesture: RenameGesture) -> bool {
        if gesture == RenameGesture::ShiftClick && !self.rename_shift_click_available() {
            return false;
        }
        self.rename = gesture;
        true
    }

    pub(crate) fn set_alt_mouse_ok(&mut self, ok: bool) {
        self.alt_mouse_ok = ok;
        self.repair();
    }

    /// Re-establishes every rule after a change: precision and copy differ;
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
        }
        if self.copy == self.precision {
            self.copy = Modifier::ALL
                .into_iter()
                .filter(|m| *m != self.precision)
                .find(|m| self.press_modifier_available(*m))
                .unwrap_or(Modifier::Ctrl);
        }
        if self.rename == RenameGesture::ShiftClick && !self.rename_shift_click_available() {
            self.rename = RenameGesture::DoubleClick;
        }
    }

    // ---- queries: the only thing a pane or widget asks ----

    /// Whether a drag snaps: the setting, unless the precision modifier is
    /// held. Alt also bypasses on a reserving desktop (pressed mid-drag it
    /// reaches the app), so a user who kept the old habit is not surprised.
    pub(crate) fn snap(&self, snap_on: bool, mods: &egui::Modifiers) -> bool {
        snap_on && !self.precision.held(mods) && !(ALT_MOUSE_RESERVED_HERE && mods.alt)
    }

    /// A knob or slider in fine steps.
    pub(crate) fn fine(&self, mods: &egui::Modifiers) -> bool {
        self.precision.held(mods)
    }

    /// A drag that starts on an item leaves the original and moves a copy.
    pub(crate) fn copy_drag(&self, mods: &egui::Modifiers) -> bool {
        self.copy.held(mods)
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

    /// What a right-click on a placed item does now: the chosen action, or
    /// the other one with Shift held.
    pub(crate) fn rmb_on_item(&self, mods: &egui::Modifiers) -> RmbAction {
        if mods.shift {
            self.rmb.other()
        } else {
            self.rmb
        }
    }

    /// Whether a right-button drag erases what it crosses: plain where
    /// right-click deletes, with Shift where it opens the menu.
    pub(crate) fn eraser(&self, secondary_down: bool, mods: &egui::Modifiers) -> bool {
        secondary_down && self.rmb_on_item(mods) == RmbAction::Delete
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
            Intention::FineAdjust => format!("{}-drag", self.precision.label()),
            Intention::CopyDrag => format!("{}-drag", self.copy.label()),
            Intention::ToggleSelect => format!("{}+click", self.select.label()),
            Intention::RangeSelect => {
                if self.shift_click_taken() {
                    "Ctrl+Shift+click".to_string()
                } else {
                    "Shift+click".to_string()
                }
            }
            Intention::AddBox => format!("{}-drag from empty space", self.select.label()),
            Intention::Rename => match self.rename {
                RenameGesture::ShiftClick => "Shift+click, F2 or Ctrl+R".to_string(),
                RenameGesture::DoubleClick => "double-click, F2 or Ctrl+R".to_string(),
            },
            Intention::DeleteItem => rmb_other.0.to_string(),
            Intention::ItemMenu => rmb_other.1.to_string(),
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
        "{delete}" => format!(
            "{} / {}",
            capitalized(&scheme.describe(Intention::DeleteItem)),
            scheme.describe(Intention::Eraser)
        ),
        "{menu}" => capitalized(&scheme.describe(Intention::ItemMenu)),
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
    alt_mouse_ok: false,
});

/// The scheme in force, for every pane and widget.
pub(crate) fn current() -> Controls {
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
            alt_mouse_ok: self.alt_mouse_ok,
        }
    }

    /// A saved scheme; an unknown id falls back to the default for that
    /// row, and the rules are re-established, so a hand-edited file can't
    /// produce a clash.
    pub(crate) fn from_setting(s: &ControlsSetting) -> Controls {
        let base = Controls::default();
        let mut c = Controls {
            precision: Modifier::from_id(&s.precision).unwrap_or(base.precision),
            copy: Modifier::from_id(&s.copy).unwrap_or(base.copy),
            select: Modifier::from_id(&s.select).unwrap_or(base.select),
            rmb: RmbAction::from_id(&s.rmb).unwrap_or(base.rmb),
            rename: RenameGesture::from_id(&s.rename).unwrap_or(base.rename),
            alt_mouse_ok: s.alt_mouse_ok,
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
                || c.select == Modifier::Alt)
        {
            return Err("Alt offered for a role on a reserving desktop".to_string());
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
                for &a in &Modifier::ALL {
                    for &b in &Modifier::ALL {
                        for &d in &Modifier::ALL {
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
            if c.alt_press_usable()
                || !matches!(p, Preset::Ableton | Preset::FlStudio | Preset::Cubase)
            {
                assert_eq!(c.preset_of(), p, "{p:?}");
            }
        }
        let mut c = Controls::preset(Preset::Bitwig);
        c.set_rmb(RmbAction::Delete);
        assert_eq!(c.preset_of(), Preset::Custom);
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
            alt_mouse_ok: false,
        };
        let c = Controls::from_setting(&bad);
        valid(&c).unwrap();
        assert_eq!(c.precision(), Modifier::Ctrl);
        assert_ne!(c.copy(), Modifier::Ctrl);
        assert_eq!(c.rename(), RenameGesture::DoubleClick);
        let json = serde_json::to_string(&Controls::default().to_setting()).unwrap();
        let parsed: ControlsSetting = serde_json::from_str(&json).unwrap();
        assert_eq!(Controls::from_setting(&parsed), Controls::default());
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
