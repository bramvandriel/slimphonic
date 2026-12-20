use super::locks::{self, Entry, Holder, LockFile, State};
use crate::load_safety::LoadWarnings;
use std::collections::{BTreeMap, BTreeSet};
use test_tmp::TestDir;

/// A test holder with no id of interest.
impl From<&str> for locks::Holding {
    fn from(label: &str) -> Self {
        let label = label.into();
        Self { id: 0, label }
    }
}

type Files = BTreeMap<u64, LockFile>;
type Pieces<'a> = &'a [(&'a str, u64, bool)];
type Taken = Option<(u64, State)>;

/// Lock files from `(id, [(piece, generation, held)])`.
fn files(of: &[(u64, Pieces)]) -> Files {
    of.iter()
        .map(|(id, pieces)| {
            let pieces = pieces.iter().map(|(piece, generation, held)| {
                let state = if *held { State::Held } else { State::Free };
                (
                    piece.to_string(),
                    Entry {
                        generation: *generation,
                        state,
                        recording: false,
                    },
                )
            });
            (
                *id,
                LockFile {
                    name: String::new(),
                    host: String::new(),
                    pieces: pieces.collect(),
                },
            )
        })
        .collect()
}

fn mine(files: &Files, piece: &str) -> Option<(u64, State)> {
    let entry = files.get(&1)?.pieces.get(piece)?;
    Some((entry.generation, entry.state))
}

#[test]
fn the_highest_generation_decides_and_a_tie_goes_to_the_lower_id() {
    let cases: [(&str, Files, Holder); 6] = [
        ("no entry", files(&[(2, &[("b", 1, true)])]), Holder::Free),
        ("mine held", files(&[(1, &[("a", 1, true)])]), Holder::Me),
        (
            "another's held",
            files(&[(2, &[("a", 3, true)])]),
            Holder::Other(2),
        ),
        (
            "taken over at 2, given back, the first holder still says held at 1",
            files(&[(1, &[("a", 1, true)]), (2, &[("a", 2, false)])]),
            Holder::Free,
        ),
        (
            "a tie, held and free: the lower id's entry",
            files(&[(1, &[("a", 4, false)]), (2, &[("a", 4, true)])]),
            Holder::Free,
        ),
        (
            "a tie, held and free, the lower id holds",
            files(&[(1, &[("a", 4, true)]), (2, &[("a", 4, false)])]),
            Holder::Me,
        ),
    ];
    for (name, files, expected) in cases {
        assert_eq!(locks::holder("a", 1, &files), expected, "{name}");
    }
}

#[test]
fn taking_writes_one_above_the_highest_generation_seen() {
    let cap = (1 << 53) - 1;
    let cases: [(&str, Files, &str, Taken); 5] = [
        (
            "free at another's 7",
            files(&[(2, &[("a", 7, false)])]),
            "a",
            Some((8, State::Held)),
        ),
        ("no entry", files(&[]), "a", Some((1, State::Held))),
        (
            "another holds it",
            files(&[(2, &[("a", 7, true)])]),
            "a",
            None,
        ),
        (
            "at the cap",
            files(&[(2, &[("a", cap, false)])]),
            "a",
            Some((cap, State::Held)),
        ),
        (
            "mine already",
            files(&[(1, &[("a", 2, true)])]),
            "a",
            Some((2, State::Held)),
        ),
    ];
    for (name, mut files, piece, expected) in cases {
        locks::take(&mut files, 1, piece);
        assert_eq!(mine(&files, piece), expected, "{name}");
    }
    // My entry that a higher generation elsewhere beat goes; a tie goes only to the lower id.
    let mut beaten = files(&[
        (1, &[("a", 3, true), ("b", 3, true)]),
        (2, &[("a", 5, false), ("b", 3, false)]),
    ]);
    locks::prune(&mut beaten, 1);
    assert_eq!(mine(&beaten, "a"), None);
    assert_eq!(mine(&beaten, "b"), Some((3, State::Held)));
    locks::prune(&mut beaten, 2);
    assert!(!beaten[&2].pieces.contains_key("b"));
}

#[test]
fn a_bad_lock_file_warns_once_and_counts_as_no_file() {
    let dir = TestDir::new("locks_bad_files");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let valid = r#"{"name":"n","host":"h","pieces":{"song.json":{"generation":1,"state":"held"}}}"#;
    let oversize = format!(r#"{{"host":"{}","pieces":{{}}}}"#, "x".repeat(1 << 20));
    let too_far = valid.replace(r#""generation":1"#, r#""generation":9007199254740992"#);
    let bad: [(&str, String); 3] = [
        ("0000000000000002.json", "not json".to_string()),
        ("0000000000000003.json", oversize),
        ("0000000000000004.json", too_far),
    ];
    // Names that are no lock file's: skipped without a word.
    let stray = ["000000000000000A.json", "+00000000000000a.json"];
    for (name, text) in bad
        .iter()
        .map(|(n, t)| (*n, t.as_str()))
        .chain(stray.iter().map(|n| (*n, "not json")))
    {
        std::fs::write(dir.join("locks").join(name), text).unwrap();
    }
    std::fs::write(dir.join("locks/0000000000000001.json"), valid).unwrap();

    let mut warned = BTreeSet::new();
    for round in 0..2 {
        let mut warnings = LoadWarnings::default();
        let read = locks::read(dir.path(), &mut warned, &mut warnings);
        assert_eq!(
            read.keys().copied().collect::<Vec<_>>(),
            [1],
            "round {round}"
        );
        let expected = if round == 0 { 3 } else { 0 };
        let list = warnings.into_list();
        assert_eq!(list.len(), expected, "{list:?}");
        assert!(list
            .iter()
            .all(|w| w.ends_with(" is not a readable lock file") && w.starts_with("locks/")));
    }
}
