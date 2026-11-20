use super::*;

fn on(text: &str) -> Result<bool, String> {
    parse(Some(OsStr::new(text)))
}

fn on_when_set(text: &str) -> Result<bool, String> {
    parse_off_by_default(Some(OsStr::new(text)))
}

#[test]
fn a_switch_that_is_on_by_default_is_on_when_unset_and_off_for_each_off_spelling() {
    assert_eq!(parse(None), Ok(true));
    for text in ["0", "false", "OFF", "No"] {
        assert_eq!(on(text), Ok(false), "{text}");
    }
}

#[test]
fn a_switch_that_is_off_by_default_is_off_when_unset_and_on_for_each_on_spelling() {
    assert_eq!(parse_off_by_default(None), Ok(false));
    for text in ["1", "true", "On", "YES"] {
        assert_eq!(on_when_set(text), Ok(true), "{text}");
    }
}

#[test]
fn zero_turns_an_off_by_default_switch_off() {
    for text in ["0", "false", "off", "no"] {
        assert_eq!(on_when_set(text), Ok(false), "{text}");
    }
}

#[test]
fn an_unknown_value_is_an_error_in_both_tables() {
    assert_eq!(on("maybe"), Err("maybe".to_string()));
    assert_eq!(on_when_set("maybe"), Err("maybe".to_string()));
}

#[test]
fn an_empty_value_is_the_switchs_default_in_both_tables() {
    assert_eq!(on(""), Ok(true), "on by default");
    assert_eq!(on("  "), Ok(true), "on by default");
    assert_eq!(on_when_set(""), Ok(false), "off by default");
    assert_eq!(on_when_set(" "), Ok(false), "off by default");
}
