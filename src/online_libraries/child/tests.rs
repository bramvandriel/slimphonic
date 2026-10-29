//! Test-only: the web child's arguments and its library loading.

use super::{ffi, ChildArgs, LibsReport};

#[test]
fn the_child_reads_its_mode_from_one_json_value() {
    let parse = |s: &str| serde_json::from_str::<ChildArgs>(s);
    assert_eq!(parse(r#"{"mode":"embed"}"#).unwrap(), ChildArgs::Embed);
    assert_eq!(
        parse(r#"{"mode":"standalone","site":"bandlab"}"#).unwrap(),
        ChildArgs::Standalone {
            site: Some("bandlab".into())
        }
    );
    assert_eq!(
        parse(r#"{"mode":"standalone"}"#).unwrap(),
        ChildArgs::Standalone { site: None }
    );
    assert_eq!(
        parse(r#"{"mode":"check-libs"}"#).unwrap(),
        ChildArgs::CheckLibs
    );
    assert!(parse(r#"{"mode":"shell"}"#).is_err());
    assert!(parse("embed").is_err());
}

#[test]
fn loading_the_web_libraries_either_works_or_names_what_is_missing() {
    // Machines differ: CI may lack WebKitGTK. Either outcome must be a clear report.
    match ffi::web() {
        Ok(web) => {
            let version = web.webkit_version();
            let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
            assert_eq!((parts.len(), parts[0]), (3, 2), "{version}");
        }
        Err(e) => assert!(e.contains(".so"), "{e}"),
    }
}

#[test]
fn the_libs_report_is_one_json_line() {
    let line = serde_json::to_string(&LibsReport {
        ok: true,
        detail: "2.52.6".into(),
    })
    .unwrap();
    assert_eq!(line, r#"{"ok":true,"detail":"2.52.6"}"#);
}
