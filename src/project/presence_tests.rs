use super::presence::*;
use crate::load_safety::LoadWarnings;
use test_tmp::TestDir;

fn other(nonce: u64, host: &str, counter: u64) -> Other {
    Other {
        nonce,
        id: nonce,
        hue: 0,
        name: String::new(),
        host: host.to_string(),
        boot_id: Watch::default().boot_id,
        counter,
    }
}

fn open(who: &str) -> Seen {
    Seen::Open(format!("{who} has the song open: read-only here"))
}

fn checking(who: &str) -> Seen {
    Seen::Checking(format!("Checking whether {who} still has the song open…"))
}

fn rebooted(nonce: u64, counter: u64) -> Other {
    Other {
        boot_id: "an earlier boot".to_string(),
        ..other(nonce, "me", counter)
    }
}

#[test]
fn the_watch_judges_a_same_computer_session_by_its_marker_and_another_by_its_counter() {
    // Each step: seconds, the files seen, whether a session marker is live, what it adds up to.
    type Step = (f64, Vec<Other>, bool, Seen);
    let table: [(&str, Vec<Step>); 6] = [
        (
            "same computer live",
            vec![(
                0.0,
                vec![other(1, "me", 1)],
                true,
                Seen::Open("The song is open in another window: read-only here".into()),
            )],
        ),
        (
            "same computer dead",
            vec![(0.0, vec![other(1, "me", 1)], false, Seen::Alone)],
        ),
        (
            "counter moves",
            vec![
                (0.0, vec![other(1, "far", 1)], true, checking("far")),
                (100.0, vec![other(1, "far", 1)], true, checking("far")),
                (120.0, vec![other(1, "far", 2)], true, open("far")),
                (260.0, vec![other(1, "far", 2)], true, open("far")),
                (270.0, vec![other(1, "far", 2)], true, Seen::Alone),
            ],
        ),
        (
            "silent",
            vec![
                (10.0, vec![other(1, "far", 5)], true, checking("far")),
                (159.0, vec![other(1, "far", 5)], true, checking("far")),
                (161.0, vec![other(1, "far", 5)], true, Seen::Alone),
            ],
        ),
        (
            "same host, another boot",
            vec![
                (0.0, vec![rebooted(1, 1)], true, checking("me")),
                (151.0, vec![rebooted(1, 1)], true, Seen::Alone),
            ],
        ),
        (
            "file vanishes",
            vec![
                (0.0, vec![other(1, "far", 1)], true, checking("far")),
                (5.0, vec![], true, Seen::Alone),
            ],
        ),
    ];
    for (name, steps) in table {
        let mut watch = Watch::default();
        watch.host = "me".to_string();
        for (now, files, live, expected) in steps {
            assert_eq!(
                watch.status(now, &files, |_| live),
                expected,
                "{name} at {now}"
            );
        }
    }
}

#[test]
fn a_second_files_heartbeat_counts_while_the_first_one_reads_open() {
    let mut watch = Watch::default();
    (watch.host, watch.counter) = ("me".to_string(), 0);
    let files = |counter| [other(1, "far", counter), other(2, "far", counter)];
    watch.status(0.0, &files(1), |_| false);
    assert_eq!(watch.status(100.0, &files(2), |_| false), open("far"));
    assert!(!watch.is_gone(155.0, &other(2, "far", 2)));
}

fn write_file(dir: &TestDir, nonce: u64, host: &str, counter: u64) {
    let mut watch = Watch::default();
    (watch.host, watch.counter) = (host.to_string(), counter);
    write(dir.path(), nonce, nonce, &mut watch).unwrap();
}

#[test]
fn a_hand_edited_people_file_is_one_warning_once_and_counts_as_gone() {
    let dir = TestDir::new("slim_presence_edited");
    write_file(&dir, 7, "far", 3);
    write_file(&dir, 8, "me", 1);
    let people = dir.path().join("people");
    std::fs::write(people.join(format!("{:016x}.json", 9)), "{ not json").unwrap();
    std::fs::write(people.join(format!("{:016x}.json", 10)), vec![b' '; 5000]).unwrap();
    // Names that are no people file's (a sync tool's temp, a conflict copy) are not warned about.
    for name in [
        "notes.txt",
        "0000000000000007.json.123-456.tmp",
        "0000000000000007 (conflicted copy).json",
    ] {
        std::fs::write(people.join(name), "x").unwrap();
    }
    let mut warned = std::collections::BTreeSet::new();
    let mut warnings = LoadWarnings::default();
    let mut found = others(dir.path(), 8, &mut warned, &mut warnings);
    found.sort_by_key(|o| o.nonce);
    assert_eq!(found.len(), 1, "only the readable file of another session");
    assert_eq!((found[0].nonce, found[0].host.as_str()), (7, "far"));
    assert_eq!(warnings.into_list().len(), 2);
    let mut again = LoadWarnings::default();
    others(dir.path(), 8, &mut warned, &mut again);
    assert!(again.into_list().is_empty(), "each file warns once");
}

#[cfg(target_os = "linux")]
#[test]
fn a_people_file_that_is_a_link_to_an_endless_file_is_not_read() {
    let dir = TestDir::new("slim_presence_link");
    std::fs::create_dir_all(dir.join("people")).unwrap();
    std::os::unix::fs::symlink(
        "/dev/zero",
        dir.join("people").join("0000000000000009.json"),
    )
    .unwrap();
    let mut warnings = LoadWarnings::default();
    let found = others(dir.path(), 1, &mut Default::default(), &mut warnings);
    assert!(found.is_empty(), "counts as gone");
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_person_reads_by_name_and_with_their_computer_only_when_the_name_is_mine() {
    let long = "x".repeat(60);
    let cases = [
        ("Bob", "studio-pc", "Ann", "Bob"),
        ("Ann", "studio-pc", "Ann", "Ann on studio-pc"),
        ("", "studio-pc", "Ann", "studio-pc"),
        ("  Bo\u{1b}b\n", "pc", "Ann", "Bob"),
        (long.as_str(), "pc", "Ann", &long[..40]),
    ];
    for (name, host, mine, label) in cases {
        assert_eq!(person_label(name, host, mine), label, "{name:?}");
    }
}

fn person(id: u64, hue: u8) -> Person {
    Person {
        id,
        hue,
        label: String::new(),
    }
}

#[test]
fn a_hue_is_the_lowest_no_present_person_has_kept_after_the_first_write() {
    let dir = TestDir::new("slim_presence_hue");
    let hue_of = |nonce| {
        let found = others(
            dir.path(),
            99,
            &mut Default::default(),
            &mut Default::default(),
        );
        found.into_iter().find(|o| o.nonce == nonce).map(|o| o.hue)
    };
    let mut watch = Watch::default();
    watch.people = vec![person(1, 0), person(2, 2)];
    write(dir.path(), 7, 7, &mut watch).unwrap();
    watch.people.push(person(9, 1));
    write(dir.path(), 7, 7, &mut watch).unwrap();
    assert_eq!(hue_of(7), Some(1), "kept when a higher id arrives with it");
    // A lower id with my hue keeps it; I take the lowest free one, or stay when none is free.
    watch.people.push(person(3, 1));
    write(dir.path(), 7, 7, &mut watch).unwrap();
    assert_eq!(hue_of(7), Some(3), "moved off a lower id's hue");
    watch.people = (0..8).map(|hue| person(u64::from(hue), hue)).collect();
    write(dir.path(), 7, 7, &mut watch).unwrap();
    assert_eq!(hue_of(7), Some(3), "none free: kept");
    // A hostile value is read modulo the palette.
    let name = format!("{:016x}.json", 9);
    let file = r#"{"id":9,"hue":300,"name":"","host":"","boot_id":"","counter":1}"#;
    std::fs::write(dir.path().join("people").join(name), file).unwrap();
    assert_eq!(
        hue_of(9),
        Some((300 % crate::name_color::PERSON_HUES) as u8)
    );
}
