use super::*;

/// Regression test for a real, reported bug: a single shared filter
/// string meant switching Browser tabs carried an unrelated query
/// over (e.g. an Instruments search for "synth" landing on the
/// Samples tab). Each tab must keep its own independent text.
#[test]
fn each_tab_keeps_its_own_independent_filter_text() {
    let mut filters = BrowserFilters::default();
    *filters.get_mut(LeftTab::Samples) = "hihat".to_string();
    *filters.get_mut(LeftTab::Instruments) = "synth".to_string();

    assert_eq!(filters.get(LeftTab::Samples), "hihat");
    assert_eq!(filters.get(LeftTab::Instruments), "synth");
    // Untouched tabs stay empty, not sharing either query.
    assert_eq!(filters.get(LeftTab::Effects), "");
    assert_eq!(filters.get(LeftTab::Clips), "");
}

#[test]
fn editing_one_tabs_filter_never_touches_another_tabs() {
    let mut filters = BrowserFilters::default();
    *filters.get_mut(LeftTab::Samples) = "kick".to_string();
    *filters.get_mut(LeftTab::Clips) = "bassline".to_string();

    filters.get_mut(LeftTab::Samples).clear();

    assert_eq!(filters.get(LeftTab::Samples), "");
    assert_eq!(
        filters.get(LeftTab::Clips),
        "bassline",
        "clearing the Samples tab's filter must not clear the Clips tab's"
    );
}
