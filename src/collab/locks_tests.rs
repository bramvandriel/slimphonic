use super::locks::{self, Entry, Holder, LockFile, State};
use crate::load_safety::LoadWarnings;
use crate::project::pieces::Hash;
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
                        ..Entry::default()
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

fn h(n: u8) -> Hash {
    Hash::of(&[n])
}

fn with_content(mut files: Files, id: u64, content: u8, from: Option<u8>) -> Files {
    let entry = files.get_mut(&id).unwrap().pieces.get_mut("a").unwrap();
    (entry.content, entry.from) = (Some(h(content)), from.map(h));
    files
}

/// A save by me of the piece "a" with the bytes `[6]`.
fn save(f: &mut Files) {
    locks::record(f, 1, &[("a".to_string(), h(6))].into());
}

#[rustfmt::skip]
#[test]
fn takes_and_saves_move_the_content_of_my_entry_as_the_rules_say() {
    // (case, the files before, what happens, my entry after: generation, state, content, from)
    type Row = (&'static str, Files, fn(&mut Files), Option<(u64, State, u8, u8)>);
    let free7 = || with_content(files(&[(2, &[("a", 3, false)])]), 2, 7, None);
    let held7 = || with_content(files(&[(2, &[("a", 3, true)])]), 2, 7, None);
    let mine5 = || with_content(files(&[(1, &[("a", 2, true)])]), 1, 5, Some(5));
    let rows: [Row; 8] = [
        ("take of a free piece", free7(), |f| locks::take(f, 1, "a"), Some((4, State::Held, 7, 7))),
        ("take with no content", files(&[]), |f| locks::take(f, 1, "a"), Some((1, State::Held, 0, 0))),
        ("take-over", held7(), |f| locks::take_over(f, 1, "a", Some(h(9))), Some((4, State::Held, 9, 9))),
        ("save of a held piece", mine5(), save, Some((2, State::Held, 6, 5))),
        ("save of a piece not held", free7(), save, Some((4, State::Free, 6, 7))),
        ("the same while another holds it", held7(), save, None),
        ("free after that", mine5(), |f| _ = locks::free(f.get_mut(&1).unwrap(), |_| true), Some((2, State::Free, 5, 5))),
        ("two saves of equal bytes", files(&[]), |f| { save(f); let once = f.clone(); save(f); assert_eq!(*f, once) }, Some((1, State::Free, 6, 0))),
    ];
    for (name, mut files, act, expected) in rows {
        act(&mut files);
        let got = files.get(&1).and_then(|f| f.pieces.get("a")).map(|e| {
            let n = |hash: Option<Hash>| (1..=9).find(|n| hash == Some(h(*n))).unwrap_or(0);
            (e.generation, e.state, n(e.content), n(e.from))
        });
        assert_eq!(got, expected, "{name}");
    }
}

#[test]
fn my_memory_beats_an_older_copy_of_my_file_at_the_same_generation_too() {
    // (case, my memory, the copy on disk, the entry that is written: generation, held, content)
    let memory = with_content(files(&[(1, &[("a", 2, false)])]), 1, 6, None);
    let copy = |generation, held, content| {
        with_content(files(&[(1, &[("a", generation, held)])]), 1, content, None)
    };
    let rows = [
        ("an older generation", copy(1, true, 5), (2, false, 6)),
        (
            "the same one, old content",
            copy(2, false, 5),
            (2, false, 6),
        ),
        (
            "the same one, held before I gave it back",
            copy(2, true, 5),
            (2, false, 6),
        ),
        ("a higher one is not mine", copy(3, true, 5), (3, true, 5)),
    ];
    for (name, mut files, (generation, held, content)) in rows {
        locks::keep_memory(&mut files, 1, &memory[&1]);
        let entry = &files[&1].pieces["a"];
        let got = (entry.generation, entry.state == State::Held, entry.content);
        assert_eq!(got, (generation, held, Some(h(content))), "{name}");
    }
}

#[test]
fn a_bad_lock_file_warns_once_and_counts_as_no_file() {
    let dir = TestDir::new("locks_bad_files");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let valid = r#"{"name":"n","host":"h","pieces":{"song.json":{"generation":1,"state":"held"}}}"#;
    let oversize = format!(r#"{{"host":"{}","pieces":{{}}}}"#, "x".repeat(8 << 20));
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
