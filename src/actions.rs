//! The main window's and the piano roll's shortcuts: one row per action in `ROWS` (settings id,
//! F1 group, the key of its name in `config/texts/en.json`, default chords), the `Keymap` those
//! rows and the `settings.json` overrides make, and `pressed`, the one question every handler
//! asks. An action with no group is the piano roll's alone; `ROLL` lists the piano roll's own F1
//! rows, so a chord may repeat across the two windows but not within one. A handler
//! keeps its own guards; only its key test is `pressed(ctx, Action::X)`. Not here: the fixed keys
//! (Space, Escape, Enter, the arrows, the tool keys, backtick, Alt+S and the copy, cut and paste
//! events), which `app_keys::FIXED_KEYS` lists by hand.

use crate::computer_keyboard::{note_for_physical_key, KeyboardLayout};
use crate::platform::os::Os;
use eframe::egui::{self, Key};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

type S = &'static str;

/// `id` is the key under `"shortcuts"` in `settings.json`; `group` the main window's F1 group
/// (`app_keys::FIXED_KEYS`, empty for a piano-roll-only action); `text` the key of the F1 name
/// (rows sharing one show as one row).
struct Row {
    action: Action,
    id: S,
    group: S,
    text: S,
    chords: &'static [S],
}

/// The enum and its table from one list: a row per action, `Action as usize` is its place.
macro_rules! actions {
    ($($name:ident, $id:literal, $group:literal, $text:literal, [$($chord:literal),+];)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub(crate) enum Action {
            $($name),*
        }

        const ROWS: &[Row] = &[$(Row {
            action: Action::$name,
            id: $id,
            group: $group,
            text: $text,
            chords: &[$($chord),+],
        }),*];
    };
}

actions! {
    NewProject, "new_project", "Project", "keys.new_project", ["Ctrl+N"];
    Open, "open", "Project", "keys.open", ["Ctrl+O"];
    Save, "save", "Project", "keys.save", ["Ctrl+S"];
    SaveAs, "save_as", "Project", "keys.save_as", ["Ctrl+Shift+S"];
    SaveVersion, "save_version", "Project", "keys.save_version", ["Ctrl+Alt+S"];
    Export, "export", "Project", "keys.export", ["Ctrl+Shift+E"];
    SongStart, "song_start", "Transport", "keys.song_ends", ["Home"];
    SongEnd, "song_end", "Transport", "keys.song_ends", ["End"];
    StartLeft, "start_left", "Transport", "keys.start_move", ["Comma"];
    StartRight, "start_right", "Transport", "keys.start_move", ["Period"];
    Record, "record", "Transport", "keys.record", ["Ctrl+Shift+R", "F9"];
    Metronome, "metronome", "Transport", "keys.metronome", ["Ctrl+Shift+M"];
    SelectAll, "select_all", "Selection", "keys.select_all", ["Ctrl+A"];
    DeselectAll, "deselect_all", "Selection", "keys.deselect_all", ["Ctrl+Shift+A"];
    Rename, "rename", "Clips", "keys.rename", ["F2", "Ctrl+R"];
    Duplicate, "duplicate", "Clips", "keys.duplicate", ["Ctrl+D"];
    Consolidate, "consolidate", "Clips", "keys.consolidate", ["Ctrl+J"];
    DeleteClips, "delete_clips", "Clips", "keys.delete_clips", ["Delete", "Backspace"];
    DeleteTracks, "delete_tracks", "Clips", "keys.delete_tracks", ["Ctrl+Delete"];
    Split, "split", "Clips", "keys.split", ["Ctrl+E"];
    Quantize, "quantize", "Clips", "keys.quantize", ["Alt+Q", "Ctrl+U"];
    ZoomIn, "zoom_in", "View", "keys.zoom_in", ["Ctrl+Plus", "Ctrl+Shift+Plus", "Ctrl+Equals"];
    ZoomOut, "zoom_out", "View", "keys.zoom_out", ["Ctrl+Minus", "Ctrl+Shift+Minus"];
    ResetView, "reset_view", "View", "keys.reset_view", ["Ctrl+0", "Ctrl+Shift+0"];
    GridFiner, "grid_finer", "View", "keys.grid_steps", ["Ctrl+1"];
    GridCoarser, "grid_coarser", "View", "keys.grid_steps", ["Ctrl+2"];
    GridTriplet, "grid_triplet", "View", "keys.grid_triplet", ["Ctrl+3"];
    BrowserTabPrev, "browser_tab_prev", "View", "keys.browser_tabs", ["Ctrl+PageUp"];
    BrowserTabNext, "browser_tab_next", "View", "keys.browser_tabs", ["Ctrl+PageDown"];
    NewTrack, "new_track", "View", "keys.new_track", ["Ctrl+T"];
    Group, "group", "View", "keys.group", ["Ctrl+G"];
    Ungroup, "ungroup", "View", "keys.group", ["Ctrl+Shift+G"];
    LinkController, "link_controller", "View", "keys.link_controller", ["Ctrl+L"];
    Fullscreen, "fullscreen", "View", "keys.fullscreen", ["F11"];
    Help, "help", "View", "keys.help", ["F1"];
    Undo, "undo", "Undo", "keys.undo", ["Ctrl+Z"];
    Redo, "redo", "Undo", "keys.redo", ["Ctrl+Shift+Z", "Ctrl+Y"];
    Glue, "glue", "", "", ["Ctrl+G"];
    Legato, "legato", "", "", ["Ctrl+L"];
    Chop, "chop", "", "", ["Alt+U"];
    GhostNotes, "ghost_notes", "", "", ["Alt+V"];
}

/// The piano roll's F1 rows in their order: action, group, key of the name there. Every action
/// here is read in the piano roll; the others of `ROWS` with a group are the main window's.
const ROLL: &[(Action, S, S)] = &[
    (Action::SelectAll, "Selecting notes", "keys.roll_select_all"),
    (Action::Duplicate, "Copy & paste", "keys.roll_duplicate"),
    (Action::Quantize, "Editing", "keys.roll_quantize"),
    (Action::Glue, "Editing", "keys.roll_glue"),
    (Action::Legato, "Editing", "keys.roll_legato"),
    (Action::Chop, "Editing", "keys.roll_chop"),
    (Action::GhostNotes, "Editing", "keys.roll_ghost_notes"),
    (Action::DeleteClips, "Editing", "keys.roll_delete"),
    (Action::Undo, "Undo & history", "keys.undo"),
    (Action::Redo, "Undo & history", "keys.redo"),
    (Action::StartLeft, "Playback", "keys.start_move"),
    (Action::StartRight, "Playback", "keys.start_move"),
    (Action::Help, "Help", "keys.roll_help"),
];

/// Which window's F1 list.
#[derive(Clone, Copy)]
pub(crate) enum Window {
    Main,
    Roll,
    /// The small editor panels (Groovebox, Schrittmacher): hand-written rows only.
    Editor,
}

/// Whether the window reads `action`: a chord may repeat across windows, not within one.
fn read_in(window: Window, action: Action) -> bool {
    match window {
        Window::Main => !ROWS[action as usize].group.is_empty(),
        Window::Roll => ROLL.iter().any(|r| r.0 == action),
        Window::Editor => false,
    }
}

fn share_a_window(a: Action, b: Action) -> bool {
    [Window::Main, Window::Roll]
        .into_iter()
        .any(|w| read_in(w, a) && read_in(w, b))
}

/// One key with its modifiers; "Ctrl" is egui's `command`. A chord matches on exactly its
/// modifiers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Chord {
    command: bool,
    shift: bool,
    alt: bool,
    key: Key,
}

impl Chord {
    /// `"Ctrl+Shift+S"`: modifiers in any order, then `Key::name`.
    pub(crate) fn parse(text: &str) -> Option<Chord> {
        let (mods, key) = text.rsplit_once('+').unwrap_or(("", text));
        let mut chord = Chord {
            command: false,
            shift: false,
            alt: false,
            key: Key::from_name(key)?,
        };
        for modifier in mods.split('+').filter(|m| !m.is_empty()) {
            match modifier {
                "Ctrl" => chord.command = true,
                "Shift" => chord.shift = true,
                "Alt" => chord.alt = true,
                _ => return None,
            }
        }
        Some(chord)
    }

    /// The settings text (`Key::name`), or for F1 the key as a person reads it, spaced.
    pub(crate) fn render(self, shown: bool) -> String {
        let key = match (shown, self.key) {
            (false, key) => key.name(),
            (true, Key::Minus) => "-",
            (true, key) => key.symbol_or_name(),
        };
        let mods = [
            (self.command, "Ctrl"),
            (self.shift, "Shift"),
            (self.alt, "Alt"),
        ];
        let parts: Vec<&str> = mods
            .iter()
            .filter(|m| m.0)
            .map(|m| m.1)
            .chain([key])
            .collect();
        let chord = parts.join(if shown { " + " } else { "+" });
        if shown {
            Os::CURRENT.key_names(&chord)
        } else {
            chord
        }
    }
}

/// What `settings.json` says for one action: a chord text or a list of them, none empty, none
/// a bare note key (the three letter rows play notes).
fn parse_chords(value: &serde_json::Value) -> Option<Vec<Chord>> {
    let texts: Vec<&str> = match value {
        serde_json::Value::String(text) => vec![text],
        serde_json::Value::Array(list) => list.iter().map(|v| v.as_str()).collect::<Option<_>>()?,
        _ => return None,
    };
    let chords: Vec<Chord> = texts.into_iter().map(Chord::parse).collect::<Option<_>>()?;
    let plays_a_note = |c: &Chord| {
        !c.command && !c.alt && note_for_physical_key(c.key, KeyboardLayout::default()).is_some()
    };
    (!chords.is_empty() && !chords.iter().any(plays_a_note)).then_some(chords)
}

/// The chords of every row, in table order.
pub(crate) struct Keymap(Vec<Vec<Chord>>);

impl Keymap {
    /// The table's defaults with `overrides` (`settings.json`'s `shortcuts`) laid over them,
    /// entry by entry: an unknown id, a bad chord or a chord another action holds keeps that
    /// action's default and raises one settings notice. Two entries on one chord both lose.
    pub(crate) fn new(overrides: Option<&BTreeMap<String, serde_json::Value>>) -> Keymap {
        let defaults: Vec<Vec<Chord>> = ROWS
            .iter()
            .map(|r| {
                r.chords
                    .iter()
                    .map(|c| Chord::parse(c).expect("a default chord"))
                    .collect()
            })
            .collect();
        let mut chords = defaults.clone();
        let mut wanted = Vec::new();
        for (id, value) in overrides.into_iter().flatten() {
            let found = ROWS.iter().position(|r| r.id == id);
            match found.zip(parse_chords(value)) {
                Some((at, list)) => {
                    chords[at] = list;
                    wanted.push((at, id, value));
                }
                None => crate::settings::report_invalid_value(
                    &format!("shortcuts.{id}"),
                    &value.to_string(),
                ),
            }
        }
        let clashes = |at: usize| {
            chords.iter().enumerate().any(|(i, held)| {
                i != at
                    && (share_a_window(ROWS[i].action, ROWS[at].action))
                    && held.iter().any(|c| chords[at].contains(c))
            })
        };
        let lost: Vec<_> = wanted.iter().filter(|(at, ..)| clashes(*at)).collect();
        for (at, id, value) in lost {
            chords[*at].clone_from(&defaults[*at]);
            crate::settings::report_invalid_value(&format!("shortcuts.{id}"), &value.to_string());
        }
        Keymap(chords)
    }

    pub(crate) fn chords(&self, action: Action) -> &[Chord] {
        &self.0[action as usize]
    }
}

static DEFAULTS: LazyLock<Arc<Keymap>> = LazyLock::new(|| Arc::new(Keymap::new(None)));

/// Makes `keymap` the one every window of `ctx` reads (at start-up, from the settings).
pub(crate) fn install(ctx: &egui::Context, keymap: Keymap) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("shortcut_keymap"), Arc::new(keymap)));
}

fn keymap(ctx: &egui::Context) -> Arc<Keymap> {
    ctx.data(|d| d.get_temp(egui::Id::new("shortcut_keymap")))
        .unwrap_or_else(|| DEFAULTS.clone())
}

/// Whether a chord of `action` was pressed this frame in `ctx`'s focused window. The caller
/// holds the guards (a text field, a modal dialog, a drag).
pub(crate) fn pressed(ctx: &egui::Context, action: Action) -> bool {
    let keymap = keymap(ctx);
    ctx.input(|i| {
        keymap.chords(action).iter().any(|c| {
            let m = i.modifiers;
            i.key_pressed(c.key) && (m.command, m.shift, m.alt) == (c.command, c.shift, c.alt)
        })
    })
}

/// What the start-position keys ask this frame, in beats (negative: left): one bar, or one grid
/// step (`1 / grid_division` beat) when they arrive with a key that ignores the grid too. A
/// chord matches on the physical key, so Shift works on every layout (Shift+Comma is `<` on a US
/// one) and a note key that types a comma (AZERTY's M) does not. A held key repeats only while
/// `repeats`.
pub(crate) fn start_step(
    ctx: &egui::Context,
    repeats: bool,
    bar_beats: f32,
    grid_division: u32,
) -> Option<f32> {
    let keymap = keymap(ctx);
    let scheme = crate::controls::current();
    ctx.input(|i| {
        i.events.iter().find_map(|event| {
            let egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat,
                modifiers,
            } = event
            else {
                return None;
            };
            if *repeat && !repeats {
                return None;
            }
            let key = physical_key.unwrap_or(*key);
            let held = |m: &egui::Modifiers, c: &Chord| {
                c.key == key && (m.command, m.shift, m.alt) == (c.command, c.shift, c.alt)
            };
            let grid_step = |c: &Chord| {
                scheme
                    .grid_keys()
                    .any(|k| k.held(modifiers) && held(&k.without(modifiers), c))
            };
            [(Action::StartLeft, -1.0), (Action::StartRight, 1.0)]
                .into_iter()
                .find_map(|(action, sign)| {
                    let chords = keymap.chords(action);
                    let step = if chords.iter().any(|c| held(modifiers, c)) {
                        bar_beats
                    } else if chords.iter().any(grid_step) {
                        1.0 / grid_division as f32
                    } else {
                        return None;
                    };
                    Some(sign * step)
                })
        })
    })
}

/// `action`'s current chords as settings text ("Alt+Q"), for a menu's key hint.
pub(crate) fn chord_texts(ctx: &egui::Context, action: Action) -> Vec<String> {
    keymap(ctx)
        .chords(action)
        .iter()
        .map(|c| Os::CURRENT.key_names(&c.render(false)))
        .collect()
}

/// The F1 list of `window`: each group of `fixed` (the rows no action covers) after the actions
/// of that group, with the keymap's current chords. Rows sharing a name are one row. A
/// hand-written key text that is exactly `{<action id>}` shows that action's current chords.
pub(crate) fn help_groups(
    ctx: &egui::Context,
    fixed: crate::ui::ShortcutGroups,
    window: Window,
) -> Vec<(S, Vec<(String, String)>)> {
    let keymap = keymap(ctx);
    let table: Vec<(S, Action, S)> = match window {
        Window::Main => ROWS.iter().map(|r| (r.group, r.action, r.text)).collect(),
        Window::Roll => ROLL.iter().map(|&(a, g, t)| (g, a, t)).collect(),
        Window::Editor => Vec::new(),
    };
    let shown = |action| {
        let chords: Vec<_> = keymap
            .chords(action)
            .iter()
            .map(|c| c.render(true))
            .collect();
        chords.join(" / ")
    };
    // Only the editor panels name actions in braces: the main list's `{rename}` is a control
    // scheme gesture (`controls::shortcut_keys`), not the Rename action.
    let fill = |k: &str| {
        k.strip_prefix('{')
            .filter(|_| matches!(window, Window::Editor))
            .and_then(|k| k.strip_suffix('}'))
            .and_then(|id| ROWS.iter().find(|r| r.id == id))
            .map_or(k.to_owned(), |r| shown(r.action))
    };
    let grid = crate::controls::current().grid().label();
    let rows_of = |group: S| {
        let mut rows: Vec<(String, String)> = Vec::new();
        for &(_, action, text) in table.iter().filter(|r| r.0 == group) {
            let name = crate::texts::fill(text, &[("grid", &grid)]);
            match rows.last_mut() {
                Some((keys, last)) if *last == name => {
                    keys.push_str(&format!(" / {}", shown(action)))
                }
                _ => rows.push((shown(action), name)),
            }
        }
        rows
    };
    fixed
        .iter()
        .map(|(group, hand_written)| {
            let mut rows = rows_of(group);
            rows.extend(hand_written.iter().map(|(k, w)| (fill(k), w.to_string())));
            (*group, rows)
        })
        .collect()
}

#[cfg(test)]
mod tests;
