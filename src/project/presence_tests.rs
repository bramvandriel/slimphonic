use super::presence::*;
use crate::load_safety::LoadWarnings;
use test_tmp::TestDir;

fn other(nonce: u64, host: &str, counter: u64) -> Other {
    Other {
        nonce,
        host: host.to_string(),
        counter,
    }
}

#[test]
fn the_watch_judges_a_same_computer_session_by_its_marker_and_another_by_its_counter() {
    let host = |h: &str| h.to_string();
    let present = |h: &str, here| Seen::Present {
        host: host(h),
        here,
    };
    // Each step: seconds, the files seen, whether a session marker is live, what it adds up to.
    type Step = (f64, Vec<Other>, bool, Seen);
    let table: [(&str, Vec<Step>); 5] = [
        (
            "same computer live",
            vec![(0.0, vec![other(1, "me", 1)], true, present("me", true))],
        ),
        (
            "same computer dead",
            vec![(0.0, vec![other(1, "me", 1)], false, Seen::Alone)],
        ),
        (
            "counter moves",
            vec![
                (
                    0.0,
                    vec![other(1, "far", 1)],
                    true,
                    Seen::Checking { host: host("far") },
                ),
                (
                    100.0,
                    vec![other(1, "far", 1)],
                    true,
                    Seen::Checking { host: host("far") },
                ),
                (120.0, vec![other(1, "far", 2)], true, present("far", false)),
                (260.0, vec![other(1, "far", 2)], true, present("far", false)),
                (270.0, vec![other(1, "far", 2)], true, Seen::Alone),
            ],
        ),
        (
            "silent",
            vec![
                (
                    10.0,
                    vec![other(1, "far", 5)],
                    true,
                    Seen::Checking { host: host("far") },
                ),
                (
                    159.0,
                    vec![other(1, "far", 5)],
                    true,
                    Seen::Checking { host: host("far") },
                ),
                (161.0, vec![other(1, "far", 5)], true, Seen::Alone),
            ],
        ),
        (
            "file vanishes",
            vec![
                (
                    0.0,
                    vec![other(1, "far", 1)],
                    true,
                    Seen::Checking { host: host("far") },
                ),
                (5.0, vec![], true, Seen::Alone),
            ],
        ),
    ];
    for (name, steps) in table {
        let mut watch = Watch::default();
        watch.host = host("me");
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
fn a_hand_edited_people_file_is_one_warning_each_and_counts_as_gone() {
    let dir = TestDir::new("slim_presence_edited");
    write(dir.path(), 7, "far", 3).unwrap();
    write(dir.path(), 8, "me", 1).unwrap();
    let people = dir.path().join("people");
    std::fs::write(people.join(format!("{:016x}.json", 9)), "{ not json").unwrap();
    std::fs::write(people.join(format!("{:016x}.json", 10)), vec![b' '; 5000]).unwrap();
    std::fs::write(people.join("notes.txt"), "hello").unwrap();
    let mut warnings = LoadWarnings::default();
    let mut found = others(dir.path(), 8, &mut warnings);
    found.sort_by_key(|o| o.nonce);
    assert_eq!(
        found,
        vec![other(7, "far", 3)],
        "only the readable file of another session"
    );
    assert_eq!(warnings.into_list().len(), 3);
}
