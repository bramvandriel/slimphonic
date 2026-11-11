//! What the panels work out from a whole control list, memoized until a control changes: the
//! header's promoted control, the module grouping and the knob formats. A plugin may have
//! thousands of parameters (Fire: 4634), and each of these walks them all, with a lock and a
//! string per control; once per frame per visible slot that cost grew with the plugin, not
//! with what is on screen.

use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// The structure of a control list; the hidden controls are left out.
pub(crate) struct ControlLayout {
    /// The control the header promotes to a knob (`header_knob_index`).
    pub promoted: Option<usize>,
    /// Controls without a module, in list order.
    pub plain: Vec<usize>,
    /// Each module in the order its first control appears, with its controls.
    pub modules: Vec<(Arc<str>, Vec<usize>)>,
}

impl ControlLayout {
    pub(super) fn build(controls: &[effects::EffectControl]) -> Self {
        let mut layout = Self {
            promoted: header_knob_index(controls),
            plain: Vec::new(),
            modules: Vec::new(),
        };
        for (i, control) in controls.iter().enumerate() {
            let meta = control.meta();
            if meta.flags.hidden() {
                continue;
            }
            if meta.module.is_empty() {
                layout.plain.push(i);
            } else if let Some((_, members)) =
                layout.modules.iter_mut().find(|(m, _)| *m == meta.module)
            {
                members.push(i);
            } else {
                layout.modules.push((meta.module, vec![i]));
            }
        }
        layout
    }
}

// Where a build is counted: the tests assert it runs once, not per frame.
#[cfg(test)]
thread_local! {
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One memoized value per control list, found by the list's address and checked against its
/// length and what the knob formats were asked for.
struct Entry<T> {
    len: usize,
    plugin_id: Option<Box<str>>,
    value: Arc<T>,
}

/// Every entry belongs to one `control_info_generation`; a newer one empties the map, so
/// the lists of removed slots are not kept.
struct Memo<T> {
    generation: u64,
    entries: HashMap<usize, Entry<T>>,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            entries: HashMap::new(),
        }
    }
}

fn memoized<T: Send + Sync + 'static>(
    ctx: &egui::Context,
    controls: &[effects::EffectControl],
    plugin_id: Option<&str>,
    build: impl FnOnce() -> T,
) -> Arc<T> {
    let memo: Arc<Mutex<Memo<T>>> = ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with::<Arc<Mutex<Memo<T>>>>(
            egui::Id::new("control_layout_memo"),
            Default::default,
        )
        .clone()
    });
    let mut memo = memo.lock_ignore_poison();
    let generation = effects::control_info_generation();
    if memo.generation != generation {
        memo.entries.clear();
        memo.generation = generation;
    }
    let key = controls.as_ptr() as usize;
    if let Some(e) = memo.entries.get(&key) {
        if e.len == controls.len() && e.plugin_id.as_deref() == plugin_id {
            return e.value.clone();
        }
    }
    #[cfg(test)]
    BUILDS.with(|b| b.set(b.get() + 1));
    let value = Arc::new(build());
    memo.entries.insert(
        key,
        Entry {
            len: controls.len(),
            plugin_id: plugin_id.map(Box::from),
            value: value.clone(),
        },
    );
    value
}

/// `controls`' layout, rebuilt only after a control changed (`control_info_generation`).
pub(crate) fn control_layout(
    ctx: &egui::Context,
    controls: &[effects::EffectControl],
) -> Arc<ControlLayout> {
    memoized(ctx, controls, None, || ControlLayout::build(controls))
}

/// `panel_knob_formats` for an effect's `controls`, memoized the same way.
pub(crate) fn effect_knob_formats(
    ctx: &egui::Context,
    plugin_id: Option<&str>,
    controls: &[effects::EffectControl],
) -> Arc<Vec<Option<KnobFormat>>> {
    memoized(ctx, controls, plugin_id, || {
        panel_knob_formats(plugin_id, false, controls)
    })
}
