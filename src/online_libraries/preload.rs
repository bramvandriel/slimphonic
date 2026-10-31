//! Which library tabs the web child loads in the background once the tab on show has
//! loaded, and when a tab counts as used. Pure: the child keeps the clock and the views.

/// Background loads per visible page; each loaded page costs several hundred MB.
pub(crate) const MAX_PRELOADS: usize = 2;
/// How long a tab must stay visible and loaded to count as used, in seconds.
pub(crate) const USED_AFTER_SECS: f64 = 5.0;

/// The session's used tabs, most recent first. Memory only: gone when the child exits.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct UsedTabs {
    order: Vec<usize>,
}

impl UsedTabs {
    /// Puts `index` first, once.
    pub(crate) fn mark_used(&mut self, index: usize) {
        self.order.retain(|&i| i != index);
        self.order.insert(0, index);
    }
}

/// The tab on show and the moment it was both shown and fully loaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Seen {
    pub(crate) index: usize,
    pub(crate) since: f64,
}

impl Seen {
    /// Whether `index` has stayed on show and loaded for the whole waiting time at `now`.
    pub(crate) fn is_used(&self, index: usize, now: f64) -> bool {
        self.index == index && now - self.since >= USED_AFTER_SECS
    }
}

/// Up to `MAX_PRELOADS` tabs to load behind `visible`: the most recently used first, then
/// the nearest by tab order (a tie goes to the left one). Never `visible`.
pub(crate) fn preload_targets(visible: usize, tab_count: usize, used: &UsedTabs) -> Vec<usize> {
    let mut targets: Vec<usize> = used
        .order
        .iter()
        .copied()
        .filter(|&i| i != visible && i < tab_count)
        .take(MAX_PRELOADS)
        .collect();
    let mut nearest: Vec<usize> = (0..tab_count)
        .filter(|&i| i != visible && !targets.contains(&i))
        .collect();
    nearest.sort_by_key(|&i| (i.abs_diff(visible), i));
    targets.extend(nearest.into_iter().take(MAX_PRELOADS - targets.len()));
    targets
}
