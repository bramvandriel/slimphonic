//! Where a panel drew its parts this frame, for the tests' pointer input: one recorder per
//! panel, told apart by its scope, keyed by a part's name.
use eframe::egui;
use std::collections::HashMap;

type Parts = HashMap<String, egui::Rect>;

/// One panel's recorder; a panel names its scope once, as a constant.
pub(crate) struct Geometry(&'static str);

impl Geometry {
    pub(crate) const fn new(scope: &'static str) -> Self {
        Self(scope)
    }

    fn id(&self) -> egui::Id {
        egui::Id::new(("test_geometry", self.0))
    }

    /// Forgets every part: the start of a frame.
    pub(crate) fn clear(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(self.id(), Parts::new()));
    }

    /// Notes `rect` for `key`; a later note of the same key replaces it.
    pub(crate) fn note(&self, ctx: &egui::Context, key: impl AsRef<str>, rect: egui::Rect) {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Parts>(self.id())
                .insert(key.as_ref().to_string(), rect);
        });
    }

    /// Notes `rect` for `key` unless the key has one already: the first of several parts with
    /// one name is the one the tests find.
    pub(crate) fn note_first(&self, ctx: &egui::Context, key: impl AsRef<str>, rect: egui::Rect) {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Parts>(self.id())
                .entry(key.as_ref().to_string())
                .or_insert(rect);
        });
    }

    /// The rect noted for `key`, if any part was ever noted under it.
    pub(crate) fn try_get(&self, ctx: &egui::Context, key: &str) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp::<Parts>(self.id()))
            .and_then(|parts| parts.get(key).copied())
    }

    pub(crate) fn get(&self, ctx: &egui::Context, key: &str) -> egui::Rect {
        self.try_get(ctx, key)
            .unwrap_or_else(|| panic!("no rect noted for {key}"))
    }

    /// Drops what was noted for `key`: a part not drawn this frame.
    pub(crate) fn forget(&self, ctx: &egui::Context, key: &str) {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Parts>(self.id()).remove(key);
        });
    }
}
