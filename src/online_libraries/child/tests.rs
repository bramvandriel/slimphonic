//! Test-only: the web child's arguments and its library loading.

use std::path::PathBuf;

#[cfg(target_os = "linux")]
use super::ffi;
use super::{ChildArgs, LibsReport, Session};

#[test]
fn the_child_reads_its_mode_from_one_json_value() {
    let parse = |s: &str| serde_json::from_str::<ChildArgs>(s);
    let defaults = Session {
        data_dir: None,
        downloads: None,
        sandbox: true,
        libraries: Default::default(),
    };
    assert_eq!(
        parse(r#"{"mode":"embed"}"#).unwrap(),
        ChildArgs::Embed(defaults.clone())
    );
    assert_eq!(
        parse(r#"{"mode":"embed","data_dir":"/d","downloads":"/s","sandbox":false}"#).unwrap(),
        ChildArgs::Embed(Session {
            data_dir: Some(PathBuf::from("/d")),
            downloads: Some(PathBuf::from("/s")),
            sandbox: false,
            libraries: Default::default(),
        })
    );
    assert_eq!(
        parse(r#"{"mode":"standalone","site":"bandlab"}"#).unwrap(),
        ChildArgs::Standalone {
            site: Some("bandlab".into()),
            session: defaults.clone(),
        }
    );
    assert_eq!(
        parse(r#"{"mode":"standalone"}"#).unwrap(),
        ChildArgs::Standalone {
            site: None,
            session: defaults,
        }
    );
    assert_eq!(
        parse(r#"{"mode":"check-libs"}"#).unwrap(),
        ChildArgs::CheckLibs
    );
    assert!(parse(r#"{"mode":"shell"}"#).is_err());
    assert!(parse("embed").is_err());
}

#[cfg(target_os = "linux")]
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

#[test]
fn the_bench_mode_has_defaults_and_takes_every_field() {
    let parse = |s: &str| serde_json::from_str::<ChildArgs>(s).unwrap();
    let defaults = Session {
        data_dir: None,
        downloads: None,
        sandbox: true,
        libraries: Default::default(),
    };
    assert_eq!(
        parse(r#"{"mode":"bench"}"#),
        ChildArgs::Bench {
            runs: 3,
            sites: None,
            visible: false,
            session: defaults.clone(),
        }
    );
    assert_eq!(
        parse(
            r#"{"mode":"bench","runs":1,"sites":["splice","bandlab"],"visible":true,"sandbox":false}"#
        ),
        ChildArgs::Bench {
            runs: 1,
            sites: Some(vec!["splice".into(), "bandlab".into()]),
            visible: true,
            session: Session {
                sandbox: false,
                ..defaults
            },
        }
    );
}

/// A plain link to a pack (FreePats' `.7z`, `application/x-7z-compressed`, no
/// `Content-Disposition`) is a download; a page, an iframe's file and an empty answer are not.
#[cfg(target_os = "linux")]
#[test]
fn a_page_response_the_view_cannot_show_is_a_download() {
    use super::view::is_file_to_download;
    assert!(is_file_to_download(true, false, 200));
    assert!(!is_file_to_download(true, true, 200), "a page");
    assert!(!is_file_to_download(false, false, 200), "inside an iframe");
    assert!(!is_file_to_download(true, false, 204), "no content");
}
