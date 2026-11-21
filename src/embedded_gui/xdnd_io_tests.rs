//! The XDND relay's I/O glue without a display: the mapping between x11rb's messages and the
//! relay's plain data, the decoding of property replies, the proxy bookkeeping and the switch.

use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, GetPropertyReply};

use super::xdnd_io::*;
use super::xdnd_relay::Selection;

const INCR: u32 = 50;

fn reply(format: u8, type_: u32, value: Vec<u8>, bytes_after: u32) -> GetPropertyReply {
    let unit = usize::from(format / 8).max(1);
    GetPropertyReply {
        format,
        sequence: 0,
        length: 0,
        type_,
        bytes_after,
        value_len: (value.len() / unit) as u32,
        value,
    }
}

fn atoms32(values: &[u32]) -> GetPropertyReply {
    let bytes = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
    reply(32, u32::from(AtomEnum::ATOM), bytes, 0)
}

#[test]
fn the_proxy_is_written_and_removed_only_on_a_change() {
    assert_eq!(proxy_steps(None, None), []);
    assert_eq!(proxy_steps(Some(7), Some(7)), []);
    assert_eq!(proxy_steps(None, Some(7)), [ProxyStep::Set(7)]);
    assert_eq!(proxy_steps(Some(7), None), [ProxyStep::Clear(7)]);
}

#[test]
fn a_proxy_moved_to_another_window_is_cleared_where_it_was_first() {
    assert_eq!(
        proxy_steps(Some(7), Some(9)),
        [ProxyStep::Clear(7), ProxyStep::Set(9)]
    );
}

#[test]
fn a_32_bit_client_message_reads_as_its_type_and_five_longs() {
    let event = ClientMessageEvent::new(32, 99u32, 5u32, [1u32, 2, 3, 4, 5]);
    assert_eq!(message_parts(&event), Some((5, [1, 2, 3, 4, 5])));
}

#[test]
fn a_client_message_of_another_format_is_not_read() {
    let event = ClientMessageEvent::new(8, 99u32, 5u32, [0u8; 20]);
    assert_eq!(message_parts(&event), None);
}

#[test]
fn an_outgoing_message_is_a_32_bit_event_for_the_window_it_is_sent_to() {
    let event = outgoing_event(400, 2, [200, 0, 0x0102_0304, 55, 7]);
    assert_eq!(event.format, 32);
    assert_eq!(event.window, 400);
    assert_eq!(
        message_parts(&event),
        Some((2, [200, 0, 0x0102_0304, 55, 7]))
    );
}

#[test]
fn a_windows_xdnd_aware_value_is_its_version() {
    assert_eq!(aware_version(&atoms32(&[5])), Some(5));
    assert_eq!(
        aware_version(&atoms32(&[3, 9])),
        Some(3),
        "the first value counts"
    );
}

#[test]
fn a_missing_or_malformed_xdnd_aware_is_no_version() {
    assert_eq!(aware_version(&atoms32(&[])), None);
    assert_eq!(
        aware_version(&reply(32, 0, Vec::new(), 0)),
        None,
        "no property: type none"
    );
    assert_eq!(
        aware_version(&reply(8, u32::from(AtomEnum::ATOM), vec![5], 0)),
        None
    );
    assert_eq!(
        aware_version(&reply(
            32,
            u32::from(AtomEnum::CARDINAL),
            5u32.to_ne_bytes().to_vec(),
            0
        )),
        None
    );
}

#[test]
fn a_type_list_is_read_up_to_the_cap() {
    assert_eq!(
        type_list_of(&atoms32(&[10, 11, 12, 13])),
        Some(vec![10, 11, 12, 13])
    );
    let long: Vec<u32> = (1..=100).collect();
    let capped = type_list_of(&atoms32(&long)).unwrap();
    assert_eq!(capped.len(), 64);
    assert_eq!(capped[..3], [1, 2, 3]);
}

#[test]
fn a_type_list_that_is_not_atoms_is_refused() {
    assert_eq!(
        type_list_of(&reply(8, u32::from(AtomEnum::ATOM), vec![1, 2, 3, 4], 0)),
        None
    );
    assert_eq!(type_list_of(&reply(32, 0, Vec::new(), 0)), None);
}

#[test]
fn a_selection_property_of_bytes_is_taken_as_it_is() {
    let bytes = b"file:///a.wav\r\n".to_vec();
    assert_eq!(
        selection_of(reply(8, 99, bytes.clone(), 0), INCR),
        Selection::Bytes(bytes)
    );
}

#[test]
fn an_incr_selection_is_named_incr_not_read() {
    assert_eq!(
        selection_of(reply(32, INCR, vec![0; 4], 0), INCR),
        Selection::Incr
    );
}

#[test]
fn a_selection_that_is_empty_too_long_or_not_bytes_is_refused() {
    assert_eq!(
        selection_of(reply(8, 99, Vec::new(), 0), INCR),
        Selection::Refused
    );
    assert_eq!(
        selection_of(reply(8, 0, Vec::new(), 0), INCR),
        Selection::Refused,
        "no property"
    );
    assert_eq!(
        selection_of(reply(8, 99, vec![b'x'; 16], 1), INCR),
        Selection::Refused
    );
    assert_eq!(
        selection_of(reply(32, 99, vec![0; 16], 0), INCR),
        Selection::Refused
    );
}

#[test]
fn the_relay_switch_is_on_unless_set_to_an_off_spelling_and_is_listed() {
    use std::ffi::OsStr;
    assert_eq!(crate::env_switch::parse(None), Ok(true));
    assert_eq!(crate::env_switch::parse(Some(OsStr::new("0"))), Ok(false));
    assert!(
        include_str!("../env_switch.rs").contains("SLIMPHONIC_XDND_RELAY"),
        "env_switch.rs's header names every boolean switch"
    );
    assert!(include_str!("xdnd_io.rs").contains("\"SLIMPHONIC_XDND_RELAY\""));
}

#[test]
fn the_online_libraries_page_never_gets_the_drop_relay() {
    let source = include_str!("../ui/online_libraries_ui.rs");
    let call = source
        .split("draw_native_gui_or_fallback(")
        .nth(1)
        .and_then(|rest| rest.split(");").next())
        .expect("the online libraries draw their page through draw_native_gui_or_fallback");
    assert!(
        call.contains("false, // route_drops"),
        "a dropped file:// would navigate the page: {call}"
    );
}

#[test]
fn the_wrapper_windows_ask_for_the_drop_relay_and_merge_what_it_took() {
    for file in [
        include_str!("../ui/effects_ui/instrument_window.rs"),
        include_str!("../ui/effects_ui/effect_window.rs"),
    ] {
        assert!(file.contains("true, // route_drops"));
        assert!(file.contains("take_relayed_drops("));
    }
}

fn relay_atoms() -> super::xdnd_relay::Atoms {
    super::xdnd_relay::Atoms {
        enter: 10,
        position: 11,
        status: 12,
        leave: 13,
        drop: 14,
        finished: 15,
        action_copy: 16,
        uri_list: 17,
    }
}

#[test]
fn a_proxied_xdnd_enter_naming_the_wrapper_window_is_taken_when_routed_for_it() {
    let atoms = relay_atoms();
    assert!(relay_takes(0x40, 0x50, Some(0x40), atoms.enter, &atoms));
}

#[test]
fn an_xdnd_message_naming_the_relay_window_is_taken() {
    let atoms = relay_atoms();
    for kind in [
        atoms.enter,
        atoms.position,
        atoms.leave,
        atoms.drop,
        atoms.status,
        atoms.finished,
    ] {
        assert!(relay_takes(0x50, 0x50, Some(0x40), kind, &atoms));
        assert!(relay_takes(0x50, 0x50, None, kind, &atoms));
    }
}

#[test]
fn an_xdnd_message_naming_a_third_window_is_not_taken() {
    let atoms = relay_atoms();
    assert!(!relay_takes(0x99, 0x50, Some(0x40), atoms.enter, &atoms));
}

#[test]
fn a_message_that_is_not_xdnd_is_not_taken_whatever_its_window() {
    let atoms = relay_atoms();
    assert!(!relay_takes(0x40, 0x50, Some(0x40), 99, &atoms));
    assert!(!relay_takes(0x50, 0x50, Some(0x40), 99, &atoms));
}

#[test]
fn with_no_route_only_the_relay_window_counts() {
    let atoms = relay_atoms();
    assert!(!relay_takes(0x40, 0x50, None, atoms.enter, &atoms));
    assert!(relay_takes(0x50, 0x50, None, atoms.enter, &atoms));
}

#[test]
fn a_property_reply_is_described_by_its_type_and_first_value() {
    assert_eq!(describe_property(&atoms32(&[5])), "ATOM 5");
    assert_eq!(
        describe_property(&reply(
            32,
            u32::from(AtomEnum::CARDINAL),
            7u32.to_ne_bytes().to_vec(),
            0
        )),
        "CARDINAL 7"
    );
    assert_eq!(
        describe_property(&reply(
            32,
            u32::from(AtomEnum::WINDOW),
            0x40_0001u32.to_ne_bytes().to_vec(),
            0
        )),
        "WINDOW 0x400001"
    );
    assert_eq!(describe_property(&reply(32, 0, Vec::new(), 0)), "absent");
    assert_eq!(
        describe_property(&reply(8, 400, vec![1], 0)),
        "atom 400 (no 32-bit value)"
    );
}
