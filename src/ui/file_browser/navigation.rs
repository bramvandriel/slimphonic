//! Browser selection and list navigation: `NavItem`, `BrowserSelection`, Up/Down/Enter handling,
//! the selected-row fill, and the search ranking the tabs share.

use super::*;
use std::borrow::Cow;

/// One row of a plugin tab's flattened keyboard-nav `order`: a catalogue entry or an
/// actionable item. Generic so the Instruments and Effects tabs share it.
#[derive(Clone, PartialEq)]
pub(crate) enum NavItem<T> {
    Item(T),
    /// A "From web" row: a catalogue entry, by id.
    Web(String),
    /// A collapsible header, by its `CollapsingState` id: a keyboard row that folds.
    Group(egui::Id),
}

/// The Instruments or Effects tab's navigator, kept across frames (so a key-moved row scrolls
/// into view): its selection is one plugin row or one "From web" row, never two.
pub(crate) type PluginTabNav = TreeNav<NavItem<AnyPluginInfo>>;

/// What each Browser tab has selected; a click or Up/Down moves it,
/// double-click or Enter acts.
#[derive(Default)]
pub(crate) struct BrowserSelection {
    pub(crate) sample: Option<PathBuf>,
    pub(crate) instrument: PluginTabNav,
    pub(crate) effect: PluginTabNav,
    /// The Clips tab's navigator, kept as the plugin tabs' are: one row of it is selected.
    pub(in crate::ui) clips: TreeNav<ClipsNavItem>,
    /// One-frame flag after Up/Down moved the sample selection: scroll it
    /// into view. Not set on clicks.
    pub(crate) scroll_to_selection: bool,
    /// The Samples tree row last dragged, which a folder there takes.
    pub(crate) tree_drag: Option<PathBuf>,
    /// The project clip whose row was clicked this frame: Paint loads it as the brush.
    pub(crate) clicked_clip: Option<crate::ClipRef>,
    /// Where the Browser panel was drawn this frame: OS files released inside it go to the lists.
    pub(crate) rect: Option<egui::Rect>,
}

impl BrowserSelection {
    /// The project clip whose Clips tab row is selected.
    pub(crate) fn clip(&self) -> Option<ClipRef> {
        match self.clips.selected {
            Some(ClipsNavItem::Midi(id)) => Some(ClipRef::Midi(id)),
            Some(ClipsNavItem::Automation(id)) => Some(ClipRef::Automation(id)),
            _ => None,
        }
    }

    pub(crate) fn select_clip(&mut self, clip: Option<ClipRef>) {
        self.clips.selected = clip.and_then(ClipsNavItem::of);
    }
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

/// One visible row of a navigable list or tree, registered in draw order: its key, how deep
/// it sits, and for a folder whether it is open.
#[derive(Clone, PartialEq)]
pub(crate) struct NavRow<K> {
    pub(crate) key: K,
    depth: usize,
    open: Option<bool>,
    /// A file that unfolds: Left and Right fold it, Enter acts on it.
    file: bool,
}

impl<K> NavRow<K> {
    /// `open`: `None` for a leaf, a folder's state otherwise.
    pub(crate) fn new(key: K, depth: usize, open: Option<bool>) -> Self {
        Self {
            key,
            depth,
            open,
            file: false,
        }
    }

    /// A file with rows of its own below it (an `.sf2` and its presets).
    pub(crate) fn unfolding(key: K, depth: usize, open: bool) -> Self {
        Self {
            file: true,
            ..Self::new(key, depth, Some(open))
        }
    }

    pub(crate) fn is_folder(&self) -> bool {
        self.open.is_some() && !self.file
    }
}

/// What one frame's keys asked of a list. The caller applies `fold` (open or close that
/// folder, however it stores it) and acts on `enter` for the selected leaf.
pub(in crate::ui) struct NavOutcome<K> {
    pub(in crate::ui) enter: bool,
    /// The selection moved: scroll it into view next frame
    /// (`BrowserSelection::scroll_to_selection`).
    pub(in crate::ui) moved: bool,
    pub(in crate::ui) fold: Option<(K, bool)>,
}

/// Up/Down move `*selected` through `order` (rebuilt every frame), clamped at the ends; no
/// valid selection picks the first row. Right opens a closed folder and the selection stays on
/// it, on an open one it steps to the first child; Left closes an open folder, else steps to
/// the parent; Enter on a folder folds it, on a leaf it is `enter`: "activate the selection"
/// (as a double-click does). A key `keys` leaves out is not read, so a stray Enter (confirming
/// a rename elsewhere, a search in a text field) can never activate a stale selection.
pub(super) fn handle_tree_navigation<K: PartialEq + Clone>(
    ctx: &egui::Context,
    order: &[NavRow<K>],
    selected: &mut Option<K>,
    keys: BrowserKeys,
) -> NavOutcome<K> {
    let pressed = |key| ctx.input(|i| i.key_pressed(key));
    let (up, down) = (
        keys.arrows && pressed(egui::Key::ArrowUp),
        keys.arrows && pressed(egui::Key::ArrowDown),
    );
    let (left, right) = (
        keys.sideways && pressed(egui::Key::ArrowLeft),
        keys.sideways && pressed(egui::Key::ArrowRight),
    );
    let mut out = NavOutcome {
        enter: keys.enter && pressed(egui::Key::Enter),
        moved: false,
        fold: None,
    };
    let at = selected
        .as_ref()
        .and_then(|s| order.iter().position(|row| row.key == *s));
    // Enter never acts on a row the view no longer shows.
    out.enter &= at.is_some();
    let mut goto = None;
    if (up || down) && !order.is_empty() {
        goto = Some(match at {
            Some(i) if down => (i + 1).min(order.len() - 1),
            Some(i) => i.saturating_sub(1), // up (the only other case `at` can reach here)
            None => 0,
        });
    } else if let Some(i) = at {
        let row = &order[i];
        let parent = order[..i].iter().rposition(|r| r.depth < row.depth);
        match row.open {
            Some(open) => {
                let first_child = order
                    .get(i + 1)
                    .filter(|n| n.depth > row.depth)
                    .map(|_| i + 1);
                let set_open = if out.enter && !row.file {
                    Some(!open)
                } else if right && !open {
                    Some(true)
                } else {
                    (left && open).then_some(false)
                };
                out.fold = set_open.map(|o| (row.key.clone(), o));
                if right && open {
                    goto = first_child;
                } else if left && !open {
                    goto = parent;
                }
                out.enter &= row.file;
            }
            None if left => goto = parent,
            None => {}
        }
    }
    if let Some(g) = goto {
        *selected = Some(order[g].key.clone());
        out.moved = true;
    }
    out
}

/// The id under which a `CollapsingHeader` with `salt` keeps its fold. It lives in the header's
/// own `ui.vertical` child, so the id is derived the way that child derives it; an actual
/// `new_child` would shift later auto ids and register a widget every frame.
pub(super) fn header_fold_id(ui: &egui::Ui, salt: impl std::hash::Hash) -> egui::Id {
    ui.id()
        .with(egui::Id::new("child"))
        .with(egui::Id::new(salt))
}

/// Opens or closes the `CollapsingHeader` under `id`, as its click does.
pub(super) fn set_group_open(ctx: &egui::Context, id: egui::Id, open: bool) {
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, open);
    state.set_open(open);
    state.store(ctx);
}

/// One tree or list view's keyboard state: the selected key, this frame's visible rows
/// (registered as they are drawn) and the scroll request the keys left for the next frame.
/// Per frame: `begin`, every row through `row` or `fold`, then `finish`.
#[derive(Clone)]
pub(crate) struct TreeNav<K> {
    pub(in crate::ui) selected: Option<K>,
    /// Whether the view has the keyboard: the selected row's fill (`selected_row_fill`).
    pub(in crate::ui) active: bool,
    order: Vec<NavRow<K>>,
    /// The rows that are egui `CollapsingHeader`s, with their fold ids.
    folds: Vec<(K, egui::Id)>,
    scroll: bool,
    /// A text field had the keyboard at the end of last frame: Enter was its.
    typing: bool,
}

impl<K> Default for TreeNav<K> {
    fn default() -> Self {
        Self {
            selected: None,
            active: true,
            order: Vec::new(),
            folds: Vec::new(),
            scroll: false,
            typing: false,
        }
    }
}

impl<K> TreeNav<K> {
    pub(in crate::ui) fn begin(&mut self) {
        self.order.clear();
        self.folds.clear();
    }
}

impl<K: PartialEq + Clone> TreeNav<K> {
    /// A selection the view does not show falls back to its first row.
    pub(in crate::ui) fn select_first_if_hidden(&mut self) {
        if !self
            .order
            .iter()
            .any(|r| Some(&r.key) == self.selected.as_ref())
        {
            self.selected = self.order.first().map(|r| r.key.clone());
        }
    }
}

impl<K: PartialEq + Clone> TreeNav<K> {
    /// Registers a row; whether it is the selected one.
    fn enter_row(&mut self, key: &K, depth: usize, open: Option<bool>) -> bool {
        self.order.push(NavRow::new(key.clone(), depth, open));
        self.selected.as_ref() == Some(key)
    }

    /// The selected row scrolls into view once, when the keys moved the selection; a click
    /// selects.
    fn leave_row(&mut self, key: K, selected: bool, response: &egui::Response) {
        if selected && std::mem::take(&mut self.scroll) {
            response.scroll_to_me(None);
        }
        if response.clicked() {
            self.selected = Some(key);
        }
    }

    /// Selects `key` and scrolls to it next frame, as the arrows do.
    pub(in crate::ui) fn go_to(&mut self, key: Option<K>) {
        self.scroll = key.is_some();
        self.selected = key;
    }

    /// A leaf row the view does not draw this frame: the keys still step over it.
    pub(in crate::ui) fn unseen(&mut self, key: K) {
        self.order.push(NavRow::new(key, 0, None));
    }

    /// Whether the keys asked to scroll to the selection, once: for a selected row that is
    /// not drawn (a drawn one scrolls itself).
    pub(in crate::ui) fn take_scroll(&mut self) -> bool {
        std::mem::take(&mut self.scroll)
    }

    /// A row `draw` paints; `open` is `None` for a leaf.
    pub(in crate::ui) fn row(
        &mut self,
        key: K,
        depth: usize,
        open: Option<bool>,
        draw: impl FnOnce(bool) -> egui::Response,
    ) -> egui::Response {
        let selected = self.enter_row(&key, depth, open);
        let response = draw(selected);
        self.leave_row(key, selected, &response);
        response
    }

    /// Reads the keys: moves the selection, folds the egui folds (a site with its own applies
    /// the returned `fold`), scrolls next frame. `None` for `keys` is a dialog: all keys, the
    /// arrows alone while a text field has the keyboard.
    pub(in crate::ui) fn finish(
        &mut self,
        ctx: &egui::Context,
        keys: Option<BrowserKeys>,
    ) -> NavOutcome<K> {
        let typing = ctx
            .memory(|m| m.focused())
            .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some());
        let field = std::mem::replace(&mut self.typing, typing) || typing;
        let keys = keys.unwrap_or(BrowserKeys {
            arrows: true,
            enter: !field,
            sideways: !field,
        });
        let mut out = handle_tree_navigation(ctx, &self.order, &mut self.selected, keys);
        self.scroll = out.moved;
        if let Some((key, open)) = &out.fold {
            if let Some((_, id)) = self.folds.iter().find(|(k, _)| k == key) {
                set_group_open(ctx, *id, *open);
                out.fold = None;
            }
        }
        out
    }
}

impl<T: PartialEq + Clone> TreeNav<NavItem<T>> {
    /// A `CollapsingHeader` as a folder row, keyed by its egui fold id.
    pub(in crate::ui) fn fold(
        &mut self,
        ui: &mut egui::Ui,
        depth: usize,
        salt: impl std::hash::Hash + Copy,
        title: impl Into<egui::WidgetText>,
        default_open: bool,
        body: impl FnOnce(&mut Self, &mut egui::Ui),
    ) -> egui::Response {
        let id = header_fold_id(ui, salt);
        let state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            default_open,
        );
        let key = NavItem::Group(id);
        self.folds.push((key.clone(), id));
        let selected = self.enter_row(&key, depth, Some(state.is_open()));
        let header = selectable_row(ui, selected, self.active, |ui| {
            egui::CollapsingHeader::new(title)
                .id_salt(salt)
                .default_open(default_open)
                .show(ui, |ui| body(self, ui))
                .header_response
        });
        self.leave_row(key, selected, &header);
        header
    }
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
