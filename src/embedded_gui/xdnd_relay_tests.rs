//! The XDND relay's pure logic, headless: window picking, message parsing and rewriting, the
//! state machine as input -> output sequences, and the uri-list reader.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Duration;

use super::xdnd_relay::*;

const W: u32 = 100;
const R: u32 = 200;
const S: u32 = 300;
const T: u32 = 400;
const T2: u32 = 401;
const ATOMS: Atoms = Atoms {
    enter: 1,
    position: 2,
    status: 3,
    leave: 4,
    drop: 5,
    finished: 6,
    action_copy: 7,
    uri_list: 8,
};
const OTHER_TYPE: u32 = 9;
const NOW: Duration = Duration::from_secs(1000);

fn rect(x: i32, y: i32, width: u32, height: u32) -> RootRect {
    RootRect {
        x,
        y,
        width,
        height,
    }
}

fn node(id: u32, parent: u32, r: RootRect, mapped: bool, xdnd: Option<u32>) -> WindowNode {
    WindowNode {
        id,
        parent,
        rect_in_root: r,
        mapped,
        xdnd,
    }
}

// ---------- pick_target ----------

#[test]
fn the_outermost_aware_window_wins_over_an_aware_child() {
    let nodes = [
        node(10, 1, rect(0, 0, 100, 100), true, Some(5)),
        node(11, 10, rect(10, 10, 50, 50), true, Some(4)),
    ];
    assert_eq!(pick_target(&nodes, (20, 20)), Some((10, 5)));
}

#[test]
fn an_unmapped_window_is_skipped() {
    let nodes = [
        node(10, 1, rect(0, 0, 100, 100), false, Some(5)),
        node(11, 1, rect(0, 0, 100, 100), true, Some(3)),
    ];
    assert_eq!(pick_target(&nodes, (5, 5)), Some((11, 3)));
}

#[test]
fn a_child_of_an_unmapped_parent_is_skipped() {
    let nodes = [
        node(10, 1, rect(0, 0, 100, 100), false, None),
        node(11, 10, rect(0, 0, 100, 100), true, Some(5)),
    ];
    assert_eq!(pick_target(&nodes, (5, 5)), None);
}

#[test]
fn an_aware_child_of_a_window_that_is_not_aware_is_found() {
    let nodes = [
        node(10, 1, rect(0, 0, 100, 100), true, None),
        node(11, 10, rect(10, 10, 50, 50), true, Some(5)),
    ];
    assert_eq!(pick_target(&nodes, (20, 20)), Some((11, 5)));
    assert_eq!(pick_target(&nodes, (70, 70)), None);
}

#[test]
fn a_point_outside_every_aware_window_picks_none() {
    let nodes = [node(10, 1, rect(0, 0, 100, 100), true, Some(5))];
    assert_eq!(pick_target(&nodes, (100, 50)), None);
    assert_eq!(pick_target(&nodes, (-1, 50)), None);
    assert_eq!(pick_target(&[], (0, 0)), None);
}

#[test]
fn of_two_overlapping_siblings_the_one_stacked_above_wins() {
    let nodes = [
        node(10, 1, rect(0, 0, 100, 100), true, Some(5)),
        node(11, 1, rect(0, 0, 100, 100), true, Some(5)),
    ];
    assert_eq!(pick_target(&nodes, (5, 5)), Some((11, 5)));
}

#[test]
fn a_chain_deeper_than_the_cap_is_ignored() {
    // Ids 10.. each the child of the one before; the aware one sits at depth 7.
    let mut nodes: Vec<WindowNode> = (0..MAX_DEPTH as u32 + 1)
        .map(|i| {
            node(
                10 + i,
                if i == 0 { 1 } else { 9 + i },
                rect(0, 0, 9, 9),
                true,
                None,
            )
        })
        .collect();
    nodes.last_mut().unwrap().xdnd = Some(5);
    assert_eq!(pick_target(&nodes, (1, 1)), None);
    // One level up it is inside the cap.
    nodes.pop();
    nodes.last_mut().unwrap().xdnd = Some(5);
    assert_eq!(
        pick_target(&nodes, (1, 1)),
        Some((10 + MAX_DEPTH as u32 - 1, 5))
    );
}

#[test]
fn a_cyclic_parent_chain_is_ignored_not_looped_on() {
    let nodes = [
        node(10, 11, rect(0, 0, 100, 100), true, Some(5)),
        node(11, 10, rect(0, 0, 100, 100), true, Some(5)),
        node(12, 12, rect(0, 0, 100, 100), true, Some(5)),
    ];
    assert_eq!(pick_target(&nodes, (5, 5)), None);
}

#[test]
fn nodes_past_the_cap_are_not_read() {
    let mut nodes: Vec<WindowNode> = (0..MAX_NODES as u32)
        .map(|i| node(1000 + i, 1, rect(500, 500, 1, 1), true, None))
        .collect();
    nodes.push(node(9, 1, rect(0, 0, 100, 100), true, Some(5)));
    assert_eq!(pick_target(&nodes, (5, 5)), None);
}

// ---------- parsing and rewriting ----------

#[test]
fn each_xdnd_message_parses_from_its_data_layout() {
    let version_and_more = 5 << 24 | 1;
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.enter, [S, version_and_more, 11, 12, 13]),
        Some(Incoming::Enter(Enter {
            source: S,
            version: 5,
            more_types: true,
            types: [11, 12, 13]
        }))
    );
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.position, [S, 0, 50 << 16 | 60, 777, 7]),
        Some(Incoming::Position(Position {
            source: S,
            xy: 50 << 16 | 60,
            time: 777,
            action: 7
        }))
    );
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.leave, [S, 0, 0, 0, 0]),
        Some(Incoming::Leave { source: S })
    );
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.drop, [S, 0, 888, 0, 0]),
        Some(Incoming::Drop {
            source: S,
            time: 888
        })
    );
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.status, [T, 1, 0, 0, 7]),
        Some(Incoming::Status(Status {
            target: T,
            flags: 1,
            action: 7
        }))
    );
    assert_eq!(
        parse_client_message(&ATOMS, ATOMS.finished, [T, 1, 7, 0, 0]),
        Some(Incoming::Finished(Finished {
            target: T,
            accepted: true,
            action: 7
        }))
    );
    assert_eq!(parse_client_message(&ATOMS, 99, [S, 0, 0, 0, 0]), None);
}

/// Two drags' worth of boilerplate: a relay and its first messages.
fn relay() -> Relay {
    Relay::new(W, R, ATOMS)
}

fn enter(types: [u32; 3], version: u32, more: bool) -> Incoming {
    Incoming::Enter(Enter {
        source: S,
        version,
        more_types: more,
        types,
    })
}

fn position(x: u32, y: u32) -> Incoming {
    Incoming::Position(Position {
        source: S,
        xy: x << 16 | y,
        time: 55,
        action: ATOMS.action_copy,
    })
}

fn msg(to: u32, message_type: u32, data: [u32; 5]) -> Outgoing {
    Outgoing::ClientMessage {
        to,
        message_type,
        data,
    }
}

/// A plugin window T (version 5) filling the left half, the rest of the wrapper bare.
fn tree() -> Incoming {
    Incoming::Tree(vec![node(T, 1, rect(0, 0, 100, 100), true, Some(5))])
}

fn started(relay: &mut Relay, types: [u32; 3], version: u32) {
    let out = relay.handle(enter(types, version, false), NOW);
    assert_eq!(out, [Outgoing::SnapshotTree]);
    assert!(relay.handle(tree(), NOW).is_empty());
}

#[test]
fn an_enter_records_the_source_and_asks_for_the_tree() {
    let mut relay = relay();
    assert!(!relay.is_active());
    assert_eq!(
        relay.handle(enter([ATOMS.uri_list, 0, 0], 5, false), NOW),
        [Outgoing::SnapshotTree]
    );
    assert!(relay.is_active());
}

#[test]
fn an_enter_with_more_types_fetches_the_type_list_first() {
    let mut relay = relay();
    let out = relay.handle(enter([11, 12, 13], 5, true), NOW);
    assert_eq!(
        out,
        [
            Outgoing::FetchTypeList { source: S },
            Outgoing::SnapshotTree
        ]
    );
}

#[test]
fn a_full_forwarded_drag_goes_enter_positions_drop_finished() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    let out = relay.handle(position(50, 60), NOW);
    assert_eq!(
        out,
        [
            msg(T, ATOMS.enter, [R, 5 << 24, ATOMS.uri_list, 0, 0]),
            msg(
                T,
                ATOMS.position,
                [R, 0, 50 << 16 | 60, 55, ATOMS.action_copy]
            ),
        ]
    );
    // The enter is sent once: the next position is only a position.
    assert_eq!(
        relay.handle(position(51, 61), NOW),
        [msg(
            T,
            ATOMS.position,
            [R, 0, 51 << 16 | 61, 55, ATOMS.action_copy]
        )]
    );
    // T's status reaches S from W, always asking for positions.
    let status = Incoming::Status(Status {
        target: T,
        flags: 1,
        action: ATOMS.action_copy,
    });
    assert_eq!(
        relay.handle(status, NOW),
        [msg(S, ATOMS.status, [W, 3, 0, 0, ATOMS.action_copy])]
    );
    let refusal = Incoming::Status(Status {
        target: T,
        flags: 0,
        action: 0,
    });
    assert_eq!(
        relay.handle(refusal, NOW),
        [msg(S, ATOMS.status, [W, 2, 0, 0, 0])]
    );
    assert_eq!(
        relay.handle(
            Incoming::Drop {
                source: S,
                time: 99
            },
            NOW
        ),
        [msg(T, ATOMS.drop, [R, 0, 99, 0, 0])]
    );
    let finished = Incoming::Finished(Finished {
        target: T,
        accepted: true,
        action: ATOMS.action_copy,
    });
    assert_eq!(
        relay.handle(finished, NOW),
        [msg(S, ATOMS.finished, [W, 1, ATOMS.action_copy, 0, 0])]
    );
    assert!(!relay.is_active());
}

#[test]
fn the_forwarded_enter_speaks_the_lowest_version_of_source_target_and_five() {
    for (source, target, spoken) in [(5, 4, 4), (3, 5, 3), (6, 7, 5)] {
        let mut relay = relay();
        relay.handle(enter([ATOMS.uri_list, 0, 0], source, false), NOW);
        relay.handle(
            Incoming::Tree(vec![node(T, 1, rect(0, 0, 100, 100), true, Some(target))]),
            NOW,
        );
        let out = relay.handle(position(5, 5), NOW);
        assert_eq!(
            out[0],
            msg(T, ATOMS.enter, [R, spoken << 24, ATOMS.uri_list, 0, 0])
        );
    }
}

#[test]
fn a_long_type_list_is_set_on_r_and_flagged_in_the_forwarded_enter() {
    let mut relay = relay();
    relay.handle(enter([11, 12, 13], 5, true), NOW);
    relay.handle(
        Incoming::TypeList {
            source: S,
            types: vec![11, 12, 13, ATOMS.uri_list],
        },
        NOW,
    );
    relay.handle(tree(), NOW);
    let out = relay.handle(position(5, 5), NOW);
    assert_eq!(
        out[..2],
        [
            Outgoing::SetTypeList {
                types: vec![11, 12, 13, ATOMS.uri_list]
            },
            msg(T, ATOMS.enter, [R, 5 << 24 | 1, 11, 12, 13]),
        ]
    );
}

#[test]
fn the_pointer_crossing_onto_the_bar_leaves_the_plugin_and_answers_itself_then_back_enters_again() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(5, 5), NOW);
    // Onto the bar, outside T.
    assert_eq!(
        relay.handle(position(150, 5), NOW),
        [
            msg(T, ATOMS.leave, [R, 0, 0, 0, 0]),
            msg(S, ATOMS.status, [W, 3, 0, 0, ATOMS.action_copy]),
        ]
    );
    // T's late status is no longer wanted.
    let late = Incoming::Status(Status {
        target: T,
        flags: 1,
        action: ATOMS.action_copy,
    });
    assert!(relay.handle(late, NOW).is_empty());
    // And back: T is entered again.
    let out = relay.handle(position(5, 5), NOW);
    assert_eq!(
        out[0],
        msg(T, ATOMS.enter, [R, 5 << 24, ATOMS.uri_list, 0, 0])
    );
    assert_eq!(out.len(), 2);
}

#[test]
fn moving_from_one_plugin_window_to_another_leaves_the_first_and_enters_the_second() {
    let mut relay = relay();
    relay.handle(enter([ATOMS.uri_list, 0, 0], 5, false), NOW);
    relay.handle(
        Incoming::Tree(vec![
            node(T, 1, rect(0, 0, 100, 100), true, Some(5)),
            node(T2, 1, rect(100, 0, 100, 100), true, Some(5)),
        ]),
        NOW,
    );
    relay.handle(position(5, 5), NOW);
    let out = relay.handle(position(150, 5), NOW);
    assert_eq!(out[0], msg(T, ATOMS.leave, [R, 0, 0, 0, 0]));
    assert_eq!(
        out[1],
        msg(T2, ATOMS.enter, [R, 5 << 24, ATOMS.uri_list, 0, 0])
    );
    assert_eq!(out.len(), 3);
}

#[test]
fn a_drop_handled_by_the_relay_reads_the_uri_list_and_delivers_the_paths() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(150, 5), NOW);
    assert_eq!(
        relay.handle(
            Incoming::Drop {
                source: S,
                time: 42
            },
            NOW
        ),
        [Outgoing::ConvertSelection { time: 42 }]
    );
    let out = relay.handle(
        Incoming::Selection(Selection::Bytes(
            b"file:///home/me/kit.sfz\r\nfile://localhost/tmp/a%20b.wav\r\n".to_vec(),
        )),
        NOW,
    );
    assert_eq!(
        out,
        [
            Outgoing::DeliverPaths(vec![
                PathBuf::from("/home/me/kit.sfz"),
                PathBuf::from("/tmp/a b.wav")
            ]),
            msg(S, ATOMS.finished, [W, 1, ATOMS.action_copy, 0, 0]),
        ]
    );
    assert!(!relay.is_active());
}

#[test]
fn a_drag_that_offers_no_uri_list_is_refused_on_the_bar_and_at_the_drop() {
    let mut relay = relay();
    started(&mut relay, [OTHER_TYPE, 0, 0], 5);
    assert_eq!(
        relay.handle(position(150, 5), NOW),
        [msg(S, ATOMS.status, [W, 2, 0, 0, ATOMS.action_copy])]
    );
    assert_eq!(
        relay.handle(
            Incoming::Drop {
                source: S,
                time: 42
            },
            NOW
        ),
        [msg(S, ATOMS.finished, [W, 0, 0, 0, 0])]
    );
    assert!(!relay.is_active());
}

#[test]
fn an_incr_or_oversized_or_refused_selection_is_rejected() {
    let oversized = Selection::Bytes(vec![b'a'; MAX_URI_LIST_BYTES + 1]);
    for selection in [Selection::Incr, oversized, Selection::Refused] {
        let mut relay = relay();
        started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
        relay.handle(position(150, 5), NOW);
        relay.handle(Incoming::Drop { source: S, time: 1 }, NOW);
        assert_eq!(
            relay.handle(Incoming::Selection(selection), NOW),
            [msg(S, ATOMS.finished, [W, 0, 0, 0, 0])]
        );
    }
}

#[test]
fn a_selection_with_no_usable_path_is_rejected_too() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(150, 5), NOW);
    relay.handle(Incoming::Drop { source: S, time: 1 }, NOW);
    let out = relay.handle(
        Incoming::Selection(Selection::Bytes(b"http://example.org/a.wav\n".to_vec())),
        NOW,
    );
    assert_eq!(out, [msg(S, ATOMS.finished, [W, 0, 0, 0, 0])]);
}

#[test]
fn a_forwarded_drop_with_no_finished_in_five_seconds_tells_the_source_no() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(5, 5), NOW);
    relay.handle(Incoming::Drop { source: S, time: 1 }, NOW);
    assert!(relay
        .handle(Incoming::Tick, NOW + Duration::from_millis(4999))
        .is_empty());
    assert!(relay.is_active());
    assert_eq!(
        relay.handle(Incoming::Tick, NOW + FINISHED_TIMEOUT),
        [msg(S, ATOMS.finished, [W, 0, 0, 0, 0])]
    );
    assert!(!relay.is_active());
}

#[test]
fn a_selection_that_never_arrives_times_out_the_same_way() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(150, 5), NOW);
    relay.handle(Incoming::Drop { source: S, time: 1 }, NOW);
    assert_eq!(
        relay.handle(Incoming::Tick, NOW + FINISHED_TIMEOUT),
        [msg(S, ATOMS.finished, [W, 0, 0, 0, 0])]
    );
}

#[test]
fn a_tick_while_the_pointer_is_over_does_nothing() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    assert!(relay
        .handle(Incoming::Tick, NOW + Duration::from_secs(60))
        .is_empty());
    assert!(relay.is_active());
}

#[test]
fn a_leave_is_forwarded_to_the_plugin_and_resets() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(5, 5), NOW);
    assert_eq!(
        relay.handle(Incoming::Leave { source: S }, NOW),
        [msg(T, ATOMS.leave, [R, 0, 0, 0, 0])]
    );
    assert!(!relay.is_active());
    // A leave with no plugin under the pointer has nothing to forward.
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(150, 5), NOW);
    assert!(relay.handle(Incoming::Leave { source: S }, NOW).is_empty());
    assert!(!relay.is_active());
}

#[test]
fn messages_from_a_stale_source_are_ignored() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    let stale = 301;
    let moved = Incoming::Position(Position {
        source: stale,
        xy: 5 << 16 | 5,
        time: 0,
        action: 0,
    });
    assert!(relay.handle(moved, NOW).is_empty());
    assert!(relay
        .handle(
            Incoming::Drop {
                source: stale,
                time: 1
            },
            NOW
        )
        .is_empty());
    assert!(relay
        .handle(Incoming::Leave { source: stale }, NOW)
        .is_empty());
    assert!(relay.is_active());
}

#[test]
fn messages_from_a_window_that_is_not_the_current_target_are_ignored() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(5, 5), NOW);
    let status = Incoming::Status(Status {
        target: T2,
        flags: 1,
        action: ATOMS.action_copy,
    });
    assert!(relay.handle(status, NOW).is_empty());
    relay.handle(Incoming::Drop { source: S, time: 1 }, NOW);
    let finished = Incoming::Finished(Finished {
        target: T2,
        accepted: true,
        action: ATOMS.action_copy,
    });
    assert!(relay.handle(finished, NOW).is_empty());
    assert!(relay.is_active());
}

#[test]
fn a_new_enter_mid_drag_leaves_the_old_target_and_starts_over() {
    let mut relay = relay();
    started(&mut relay, [ATOMS.uri_list, 0, 0], 5);
    relay.handle(position(5, 5), NOW);
    let second = Incoming::Enter(Enter {
        source: 302,
        version: 5,
        more_types: false,
        types: [OTHER_TYPE, 0, 0],
    });
    assert_eq!(
        relay.handle(second, NOW),
        [msg(T, ATOMS.leave, [R, 0, 0, 0, 0]), Outgoing::SnapshotTree]
    );
    // The old source is stale now; the new one is heard.
    assert!(relay.handle(position(5, 5), NOW).is_empty());
    relay.handle(tree(), NOW);
    let new_position = Incoming::Position(Position {
        source: 302,
        xy: 150 << 16 | 5,
        time: 1,
        action: 0,
    });
    assert_eq!(
        relay.handle(new_position, NOW),
        [msg(302, ATOMS.status, [W, 2, 0, 0, ATOMS.action_copy])]
    );
}

#[test]
fn messages_with_no_drag_in_progress_are_ignored() {
    let mut relay = relay();
    for incoming in [
        position(5, 5),
        Incoming::Drop { source: S, time: 1 },
        Incoming::Leave { source: S },
        Incoming::Selection(Selection::Incr),
        Incoming::Tick,
    ] {
        assert!(relay.handle(incoming, NOW).is_empty());
    }
}

// ---------- parse_uri_list ----------

fn bytes_path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(bytes.to_vec()))
}

#[test]
fn the_uri_list_table_reads_what_a_file_manager_sends() {
    let table: &[(&str, &[&str])] = &[
        ("file:///a/b.sfz", &["/a/b.sfz"]),
        ("file:///a/b%20c.sfz", &["/a/b c.sfz"]),
        ("file:///a/%C3%A4.wav", &["/a/\u{e4}.wav"]),
        ("file://localhost/a/b", &["/a/b"]),
        ("FILE://LocalHost/a/b", &["/a/b"]),
        ("file://other-host/a/b", &[]),
        ("file:///a\r\nfile:///b\r\n", &["/a", "/b"]),
        ("file:///a\nfile:///b", &["/a", "/b"]),
        ("# a comment\r\nfile:///a\r\n\r\n\r\n", &["/a"]),
        ("http://example.org/a.wav\nftp://x/y\nfile:///a", &["/a"]),
        ("file:///a%zz\nfile:///b", &["/b"]),
        ("file:///a%2\nfile:///b", &["/b"]),
        ("file:///a%00b\nfile:///b", &["/b"]),
        ("file://", &[]),
        ("file://localhost", &[]),
        ("/plain/path", &[]),
        ("", &[]),
    ];
    for (input, expected) in table {
        let expected: Vec<PathBuf> = expected.iter().map(PathBuf::from).collect();
        assert_eq!(parse_uri_list(input.as_bytes()), expected, "{input:?}");
    }
}

#[test]
fn a_path_that_is_not_utf8_is_kept_as_its_bytes() {
    let paths = parse_uri_list(b"file:///a/%FF%FE.wav\n");
    assert_eq!(paths, [bytes_path(b"/a/\xff\xfe.wav")]);
}

#[test]
fn at_most_the_path_cap_is_read() {
    let list: String = (0..MAX_PATHS + 50)
        .map(|i| format!("file:///f{i}\r\n"))
        .collect();
    let paths = parse_uri_list(list.as_bytes());
    assert_eq!(paths.len(), MAX_PATHS);
    assert_eq!(
        paths[MAX_PATHS - 1],
        PathBuf::from(format!("/f{}", MAX_PATHS - 1))
    );
}

// ---------- offers: our own files dropped on a plugin window ----------

fn offered() -> Relay {
    let mut relay = relay();
    let offer = Incoming::Offer {
        path: PathBuf::from("/s/kick trap.wav"),
        point: (5, 6),
    };
    assert_eq!(relay.handle(offer, NOW), [Outgoing::SnapshotTree]);
    relay
}

fn status_of_t(flags: u32) -> Incoming {
    let action = ATOMS.action_copy;
    Incoming::Status(Status {
        target: T,
        flags,
        action,
    })
}

fn finished_by_t(accepted: bool) -> Incoming {
    Incoming::Finished(Finished {
        target: T,
        accepted,
        action: 0,
    })
}

#[test]
fn an_offer_enters_positions_answers_the_selection_drops_and_reports_the_finish() {
    let mut relay = offered();
    assert_eq!(
        relay.handle(tree(), NOW),
        [
            msg(T, ATOMS.enter, [R, 5 << 24, ATOMS.uri_list, 0, 0]),
            msg(T, ATOMS.position, [R, 0, 5 << 16 | 6, 0, ATOMS.action_copy]),
        ]
    );
    assert_eq!(
        relay.handle(status_of_t(1), NOW),
        [msg(T, ATOMS.drop, [R, 0, 0, 0, 0])]
    );
    for (target, bytes) in [
        (
            ATOMS.uri_list,
            Some(b"file:///s/kick%20trap.wav\r\n".to_vec()),
        ),
        (OTHER_TYPE, None),
    ] {
        let request = SelectionRequest {
            requestor: T,
            target,
            property: 77,
            time: 9,
        };
        assert_eq!(
            relay.handle(Incoming::SelectionRequest(request), NOW),
            [Outgoing::AnswerSelection { request, bytes }]
        );
    }
    assert_eq!(
        relay.handle(finished_by_t(true), NOW),
        [Outgoing::OfferDone { accepted: true }]
    );
    assert!(!relay.is_active());
}

#[test]
fn an_offer_fails_with_no_aware_window_a_refusing_status_a_refused_finish_silence_or_a_busy_relay()
{
    let done = Outgoing::OfferDone { accepted: false };
    let leave = msg(T, ATOMS.leave, [R, 0, 0, 0, 0]);

    // Each case: the messages that end the offer unsuccessfully, and what the last one answers.
    let cases = [
        (vec![Incoming::Tree(Vec::new())], vec![done.clone()]),
        (
            vec![tree(), status_of_t(0)],
            vec![leave.clone(), done.clone()],
        ),
        (
            vec![tree(), status_of_t(1), finished_by_t(false)],
            vec![done.clone()],
        ),
    ];
    for (steps, last) in cases {
        let mut relay = offered();
        let out = steps
            .into_iter()
            .fold(Vec::new(), |_, s| relay.handle(s, NOW));
        assert_eq!(out, last);
    }

    let mut silent = offered();
    silent.handle(tree(), NOW);
    assert!(silent.handle(Incoming::Tick, NOW).is_empty());
    assert_eq!(
        silent.handle(Incoming::Tick, NOW + FINISHED_TIMEOUT),
        [leave, done.clone()]
    );

    // A plugin speaking XDND 4 (JUCE) leaves Finished's accepted word 0: its Status accepted.
    let old = Incoming::Tree(vec![node(T, 1, rect(0, 0, 100, 100), true, Some(4))]);
    let mut juce = offered();
    let out = [old, status_of_t(1), finished_by_t(false)]
        .into_iter()
        .fold(Vec::new(), |_, s| juce.handle(s, NOW));
    assert_eq!(out, [Outgoing::OfferDone { accepted: true }]);

    // A request with no offer waiting is refused, not left hanging.
    let request = SelectionRequest {
        requestor: T,
        target: ATOMS.uri_list,
        property: 1,
        time: 0,
    };
    let late = relay().handle(Incoming::SelectionRequest(request), NOW);
    assert_eq!(
        late,
        [Outgoing::AnswerSelection {
            request,
            bytes: None
        }]
    );

    let again = Incoming::Offer {
        path: PathBuf::from("/b.wav"),
        point: (0, 0),
    };
    assert_eq!(offered().handle(again, NOW), [done]);
}
