//! Test-only: the line protocol between the app and the web child.

use std::io::{BufReader, Cursor};

use super::protocol::{
    cut, parse_command, parse_event, read_line_bounded, to_line, Command, Event, Line, Page,
    MAX_LINE_BYTES,
};
use super::recipe::SignInState;

#[test]
fn commands_and_events_round_trip_through_their_lines() {
    let commands = [
        Command::Embed { parent: 0x4a0_0007 },
        Command::Show("splice".into()),
        Command::Size([1800, 1000]),
        Command::Visible(true),
        Command::Back,
        Command::Forward,
        Command::Reload,
        Command::Home,
        Command::Quit,
    ];
    for c in commands {
        let line = to_line(&c);
        assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
        assert_eq!(parse_command(&line), Some(c));
    }
    let events = [
        Event::Ready {
            engine: "WebKitGTK 2.52.6".into(),
        },
        Event::Page(Page {
            site: "splice".into(),
            url: "https://splice.com/sounds".into(),
            title: "Sounds".into(),
            signed_in: Some(SignInState::SignedIn),
            compact: true,
            can_back: true,
            can_forward: false,
        }),
        Event::Downloaded {
            site: "splice".into(),
            name: "kick.wav".into(),
            path: "/home/x/Samples/Online/Splice/kick.wav".into(),
        },
        Event::DownloadProgress {
            site: "splice".into(),
            name: "kick.wav".into(),
            received: 420,
            total: Some(1000),
        },
        Event::DownloadsActive(2),
        Event::RecipeMismatch {
            site: "bandlab".into(),
            url: "https://www.bandlab.com/sounds/home".into(),
            missing: vec![".sounds-home-pack-div".into()],
        },
        Event::PageCrashed {
            site: "freesound".into(),
            reason: "memory".into(),
        },
    ];
    for e in events {
        assert_eq!(parse_event(&to_line(&e)), Some(e));
    }
}

#[test]
fn the_wire_format_is_the_documented_one() {
    assert_eq!(
        to_line(&Command::Show("splice".into())),
        "{\"show\":\"splice\"}\n"
    );
    assert_eq!(to_line(&Command::Back), "\"back\"\n");
    assert_eq!(
        to_line(&Event::DownloadsActive(1)),
        "{\"downloads_active\":1}\n"
    );
}

#[test]
fn a_line_that_is_not_an_event_is_skipped() {
    for line in [
        "",
        "running 1 test",
        "test foo ... ok",
        "{not json",
        "{\"downloaded\":{\"site\":1}}",
        "{\"no_such_event\":null}",
        "[1,2]",
    ] {
        assert_eq!(parse_event(line), None, "{line:?}");
    }
}

#[test]
fn lines_are_read_one_by_one_with_a_limit() {
    let long = "x".repeat(MAX_LINE_BYTES + 10);
    let input = format!("first\r\n{long}\nthird\n\u{0}\nlast-without-newline");
    let mut bytes = input.into_bytes();
    bytes.extend_from_slice(b"\n\xff\xfe\n");
    // A small buffer so a line spans many fills.
    let mut reader = BufReader::with_capacity(64, Cursor::new(bytes));
    let mut read = || read_line_bounded(&mut reader).unwrap();
    assert_eq!(read(), Line::Text("first".into()));
    assert_eq!(read(), Line::TooLong);
    assert_eq!(read(), Line::Text("third".into()));
    assert_eq!(read(), Line::Text("\u{0}".into()));
    assert_eq!(read(), Line::Text("last-without-newline".into()));
    assert_eq!(read(), Line::NotText);
    assert_eq!(read(), Line::Eof);
}

#[test]
fn a_line_of_exactly_the_limit_is_kept() {
    let exact = "y".repeat(MAX_LINE_BYTES);
    let mut reader = BufReader::new(Cursor::new(format!("{exact}\n")));
    assert_eq!(read_line_bounded(&mut reader).unwrap(), Line::Text(exact));
}

#[test]
fn page_text_is_cut_on_a_character_boundary() {
    assert_eq!(cut("abc", 10), "abc");
    assert_eq!(cut("aé", 2), "a");
    assert_eq!(cut(&"ü".repeat(2000), 2048).len(), 2048);
}
