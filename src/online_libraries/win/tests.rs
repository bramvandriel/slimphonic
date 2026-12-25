//! Test-only: the web view's life without a web view: a late controller, a panic in a callback,
//! which folders hold a runtime.

use std::cell::RefCell;

use super::*;
use test_tmp::TestDir;

/// A started endpoint, its serial and its link. Each test runs on a thread of its own, and so
/// on an `ENDPOINT` of its own. Waking the app borrows it, so a wake sent while it is borrowed
/// panics.
fn started(dir: &TestDir) -> (u64, Link) {
    let session = Session {
        data_dir: Some(dir.join("data")),
        downloads: Some(dir.join("Online")),
        sandbox: true,
        libraries: Default::default(),
    };
    let link = start(&session, || ENDPOINT.with_borrow_mut(|_| ()));
    let serial = ENDPOINT.with_borrow(|e| e.as_ref().unwrap().serial);
    (serial, link)
}

#[test]
fn a_controller_that_arrives_after_quit_is_closed_also_when_a_new_web_view_runs() {
    let dir = TestDir::new("online_win_late");
    let did = RefCell::new(Vec::new());
    let arrive = |serial, name| {
        let (keep, close) = (
            |c| did.borrow_mut().push(("kept", c)),
            |c| did.borrow_mut().push(("closed", c)),
        );
        on_arrival(serial, name, keep, close);
    };
    let (first, link) = started(&dir);
    arrive(first, "in time");
    link.send(Command::Quit);
    drain();
    assert!(link.is_closed(), "quit closes the link");
    arrive(first, "after quit");
    let (_, _link) = started(&dir);
    arrive(first, "beside a new one");
    assert_eq!(
        *did.borrow(),
        [
            ("kept", "in time"),
            ("closed", "after quit"),
            ("closed", "beside a new one")
        ]
    );
}

#[test]
fn a_folder_holds_a_runtime_only_with_a_new_enough_version_and_its_dll() {
    let dir = TestDir::new("online_win_runtime");
    for (folder, has_dll, found) in [
        ("159.0.4402.78", true, true),
        ("85.9.9.9", true, false),
        ("Application", true, false),
        ("159.0.4402.79", false, false),
    ] {
        let folder = dir.join(folder);
        if has_dll {
            let dll = folder.join(loader::CLIENT_DLL);
            std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
            std::fs::write(dll, b"").unwrap();
        }
        let runtime = loader::runtime_in(&folder);
        assert_eq!(runtime.is_some(), found, "{}", folder.display());
    }
}

#[test]
fn a_panic_in_a_callback_closes_the_link_and_goes_no_further() {
    let dir = TestDir::new("online_win_panic");
    let (serial, link) = started(&dir);
    emit(serial, Event::DownloadsActive(0));
    assert_eq!(link.try_event(), Some(Event::DownloadsActive(0)));
    guarded(serial, "a test", || panic!("planted")).unwrap();
    assert!(link.is_closed());
    assert_eq!(link.stderr_lines(), ["[web] panic in a test"]);
    drain();
    assert!(
        ENDPOINT.with_borrow(Option::is_none),
        "its views are closed"
    );
}
