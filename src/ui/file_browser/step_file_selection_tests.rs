use super::*;

fn files() -> Vec<PathBuf> {
    ["a", "b", "c"].iter().map(PathBuf::from).collect()
}

#[test]
fn steps_down_and_up_and_stops_at_the_ends() {
    let f = files();
    let at = |p: &str| Some(PathBuf::from(p));
    assert_eq!(step_file_selection(&f, Some(Path::new("a")), true), at("b"));
    assert_eq!(
        step_file_selection(&f, Some(Path::new("b")), false),
        at("a")
    );
    assert_eq!(step_file_selection(&f, Some(Path::new("c")), true), at("c"));
    assert_eq!(
        step_file_selection(&f, Some(Path::new("a")), false),
        at("a")
    );
}

#[test]
fn with_nothing_listed_selected_starts_at_the_near_end() {
    let f = files();
    assert_eq!(
        step_file_selection(&f, None, true),
        Some(PathBuf::from("a"))
    );
    assert_eq!(
        step_file_selection(&f, Some(Path::new("elsewhere")), false),
        Some(PathBuf::from("c"))
    );
    assert_eq!(step_file_selection(&[], None, true), None);
}
