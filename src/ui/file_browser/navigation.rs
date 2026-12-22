//! Browser selection and list navigation: `NavItem`, `BrowserSelection`, Up/Down/Enter handling,
//! the selected-row fill, and the search ranking and file stepping the tabs share.

use super::*;
use std::borrow::Cow;

/// One row of a plugin tab's flattened keyboard-nav `order`: a catalogue entry or an
/// actionable item. Generic so the Instruments and Effects tabs share it.
#[derive(Clone, PartialEq)]
pub(crate) enum NavItem<T> {
    Item(T),
    /// A "From web" row: a catalogue entry, by id.
    Web(String),
}

/// The Instruments or Effects tab's selection: one plugin row or one "From web" row, never two.
pub(crate) type PluginTabSelection = Option<NavItem<AnyPluginInfo>>;

/// What each Browser tab has selected; a click or Up/Down moves it,
/// double-click or Enter acts.
#[derive(Default)]
pub(crate) struct BrowserSelection {
    pub(crate) sample: Option<PathBuf>,
    pub(crate) instrument: PluginTabSelection,
    pub(crate) effect: PluginTabSelection,
    /// The Clips tab: a MIDI clip, an automation clip, or a row of MIDI's
    /// "Browse for more" section (one at a time).
    pub(crate) midi_clip: Option<u64>,
    pub(crate) automation_clip: Option<u64>,
    pub(crate) midi_browse: Option<PathBuf>,
    /// A `Generators` template row (nothing to open: Enter shows a hint).
    pub(crate) generator_template: Option<GeneratorTemplate>,
    /// One-frame flag after Up/Down moved the sample selection: scroll it
    /// into view. Not set on clicks.
    pub(crate) scroll_to_selection: bool,
    /// The project clip whose row was clicked this frame: Paint loads it as the brush.
    pub(crate) clicked_clip: Option<crate::ClipRef>,
    /// Where the Browser panel was drawn this frame: OS files released inside it go to the lists.
    pub(crate) rect: Option<egui::Rect>,
}

/// Which keys the Browser's lists read this frame: worked out once per frame by
/// `BrowserKeys::for_frame` and handed to every key reader of the tab body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BrowserKeys {
    /// Up/Down step through the rows.
    pub(crate) arrows: bool,
    /// Enter acts on the selected row (as a double-click does).
    pub(crate) enter: bool,
    /// Left/Right fold and unfold a folder row.
    pub(crate) sideways: bool,
}

impl BrowserKeys {
    pub(crate) const ALL: Self = Self {
        arrows: true,
        enter: true,
        sideways: true,
    };
    pub(crate) const NONE: Self = Self {
        arrows: false,
        enter: false,
        sideways: false,
    };

    /// `active`: the Browser has the keyboard (`browser_active`). `text_field`: the text field
    /// that had the keyboard when this frame began (`ComputerKeys::text_field_at_frame_start`),
    /// `filter_box` the Browser's own Filter box. A key typed into a field belongs to it, even
    /// when the field lets go of the focus on Enter before the Browser reads the keys. The
    /// Filter box alone keeps the arrows, and its Enter acts only on a row `chosen_from_box`
    /// (stepped to by an arrow since its text last changed and since it gained focus).
    pub(crate) fn for_frame(
        active: bool,
        text_field: Option<egui::Id>,
        filter_box: egui::Id,
        chosen_from_box: bool,
    ) -> Self {
        match text_field {
            _ if !active => Self::NONE,
            None => Self::ALL,
            Some(id) if id == filter_box => Self {
                arrows: true,
                enter: chosen_from_box,
                sideways: false,
            },
            Some(_) => Self::NONE,
        }
    }
}

/// Up/Down moves `*selected` through `order` (rebuilt every frame),
/// clamped at the ends; no valid selection picks the first item.
/// Returns `(enter_pressed, moved)`: Enter means "activate the
/// selection" (same as double-click); `moved` can only be acted on next
/// frame, see `BrowserSelection::scroll_to_selection`. A key `keys` leaves out
/// is not read, so a stray Enter (confirming a rename elsewhere, a search in a
/// text field) can never activate a stale Browser selection.
pub(super) fn handle_list_navigation<T: PartialEq + Clone>(
    ctx: &egui::Context,
    order: &[T],
    selected: &mut Option<T>,
    keys: BrowserKeys,
) -> (bool, bool) {
    let (up, down, enter) = ctx.input(|i| {
        (
            keys.arrows && i.key_pressed(egui::Key::ArrowUp),
            keys.arrows && i.key_pressed(egui::Key::ArrowDown),
            keys.enter && i.key_pressed(egui::Key::Enter),
        )
    });
    let mut moved = false;
    if (up || down) && !order.is_empty() {
        let current_index = selected
            .as_ref()
            .and_then(|s| order.iter().position(|item| item == s));
        let next_index = match current_index {
            Some(i) if down => (i + 1).min(order.len() - 1),
            Some(i) => i.saturating_sub(1), // up (the only other case `current_index` can reach here)
            None => 0,
        };
        *selected = Some(order[next_index].clone());
        moved = true;
    }
    (enter, moved)
}

/// The selected-row fill: a grey while the Browser is active, the panes' grey once the user
/// clicked elsewhere. The selection itself stays.
pub(crate) fn selected_row_fill(active: bool) -> egui::Color32 {
    // Greys, not the accent: Bram found the blue cursor too loud (2026-10-31) and the first
    // grey too muted (2026-12-13), so the active row is the panes' outline grey.
    let palette = crate::theme::palette();
    if active {
        palette.plugin_pane_stroke
    } else {
        palette.pane_fill
    }
}

/// A Browser row drawn by `add`, with the selected-row fill behind it
/// while `selected` (`selected_row_fill`'s `active` look while the
/// Browser has the keyboard). The fill is painted under the row,
/// through a placeholder shape, since the row's rect is only known once
/// it's drawn.
pub(in crate::ui) fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    active: bool,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let response = add(ui);
    if selected {
        let fill = selected_row_fill(active);
        ui.painter().set(
            background,
            egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, fill),
        );
    }
    response
}

/// A query only filters from this many characters: a single character
/// matches too broadly and made the first keystroke feel laggy.
const MIN_SEARCH_CHARS: usize = 2;

/// Whether `query` is long enough to filter (see `MIN_SEARCH_CHARS`).
pub(in crate::ui) fn search_active(query: &str) -> bool {
    query.chars().count() >= MIN_SEARCH_CHARS
}

/// Filters `items` to those whose `name_of` contains `query`
/// (case-insensitive), prefix matches first, each group alphabetical. A
/// short query returns everything in original order. Shared by every
/// Browser list.
pub(super) fn filter_and_rank<'a, T>(
    items: &'a [T],
    query: &str,
    name_of: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    if !search_active(query) {
        return items.iter().collect();
    }
    rank_matches(
        items,
        &query.to_lowercase(),
        |item| Cow::Owned(name_of(item).to_lowercase()),
        &name_of,
    )
}

/// The ranking itself, for names already lowercased (`lower_of`) so a search over an index
/// lowercases nothing: prefix matches of `query_lower` first, then the rest that contain it,
/// each group in natural order of `name_of`.
pub(super) fn rank_matches<'a, T>(
    items: &'a [T],
    query_lower: &str,
    lower_of: impl Fn(&T) -> Cow<str>,
    name_of: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    let mut prefix: Vec<&T> = Vec::new();
    let mut contains: Vec<&T> = Vec::new();
    for item in items {
        let name = lower_of(item);
        if name.starts_with(query_lower) {
            prefix.push(item);
        } else if name.contains(query_lower) {
            contains.push(item);
        }
    }
    prefix.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    contains.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    prefix.into_iter().chain(contains).collect()
}

/// The file one step down (or up) from `selected` in `files`, stopping at
/// either end; the first (or last) when nothing listed is selected.
pub(super) fn step_file_selection(
    files: &[PathBuf],
    selected: Option<&Path>,
    down: bool,
) -> Option<PathBuf> {
    let last = files.len().checked_sub(1)?;
    let index = match selected.and_then(|s| files.iter().position(|f| f == s)) {
        Some(i) if down => (i + 1).min(last),
        Some(i) => i.saturating_sub(1),
        None if down => 0,
        None => last,
    };
    Some(files[index].clone())
}
