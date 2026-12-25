//! Test-only: the web view's life without a web view: a late controller, a panic in a callback,
//! which folders hold a runtime, the bar's commands, the DAW's key in a page, a download's size
//! and end.

use std::cell::RefCell;

use super::*;
use test_tmp::TestDir;
use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP;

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
fn a_bar_command_reaches_only_the_tab_on_show() {
    let dir = TestDir::new("online_win_bar");
    let (serial, _link) = started(&dir);
    let recipes = recipe::active(&Default::default());
    let call = |command| with(serial, |e| bar_call(&e.logic, &command)).flatten();
    assert_eq!(call(Command::Reload), None, "no tab on show yet");
    for tab in [0, 1] {
        let recipe = &recipes[tab];
        apply(serial, Command::Show(recipe.id.clone()));
        for (command, does) in [
            (Command::Back, PageCall::Back),
            (Command::Forward, PageCall::Forward),
            (Command::Reload, PageCall::Reload),
            (Command::Home, PageCall::Load(recipe.home.clone())),
        ] {
            assert_eq!(call(command), Some((tab, does)));
        }
    }
}

#[test]
fn ctrl_space_in_a_page_queues_one_key_and_its_repeats_none() {
    const DOWN: COREWEBVIEW2_KEY_EVENT_KIND = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
    const UP: COREWEBVIEW2_KEY_EVENT_KIND = COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP;
    const CTRL: Modifiers = Modifiers::CTRL;
    let space = u32::from(VK_SPACE);
    // (case, kind, key, repeat, modifiers, kept from the page, queued)
    for (case, kind, key, repeat, modifiers, ours, queued) in [
        ("Ctrl+Space", DOWN, space, false, CTRL, true, true),
        ("its repeat", DOWN, space, true, CTRL, true, false),
        ("its release", UP, space, true, CTRL, false, false),
        ("Space", DOWN, space, false, Modifiers::NONE, false, false),
        ("Ctrl+A", DOWN, 0x41, false, CTRL, false, false),
        (
            "Ctrl+Shift+Space",
            DOWN,
            space,
            false,
            CTRL | Modifiers::SHIFT,
            false,
            false,
        ),
    ] {
        let press = queued.then_some(GrabbedKey {
            key: Key::Space,
            pressed: true,
            modifiers,
        });
        let taken = page_key(kind, key, repeat, modifiers);
        assert_eq!(taken, (ours, press), "{case}");
    }
}

#[test]
fn a_download_of_no_size_or_less_has_an_unknown_one() {
    for (total, known) in [
        (-1, None),
        (0, None),
        (1, Some(1)),
        (5 << 32, Some(5 << 32)),
    ] {
        assert_eq!(known_size(total), known, "{total}");
    }
}

#[test]
fn a_download_arrives_when_completed_fails_when_interrupted_and_goes_on_otherwise() {
    let dir = TestDir::new("online_win_download");
    let (serial, _link) = started(&dir);
    for (state, ends) in [
        (COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, None),
        (COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, Some("arrived")),
        (COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, Some("failed")),
    ] {
        let actions = with(serial, |e| {
            let (id, incoming, _) = e.logic.download_starting(Some(0), "kick.wav").unwrap();
            std::fs::write(incoming, b"RIFF").unwrap();
            download_state(&mut e.logic, id, state)
        });
        let end = actions.unwrap().first().map(|action| match action {
            Action::Emit(Event::Downloaded { .. }) => "arrived",
            Action::Emit(Event::DownloadFailed { .. }) => "failed",
            other => panic!("{other:?}"),
        });
        assert_eq!(end, ends, "{state:?}");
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
