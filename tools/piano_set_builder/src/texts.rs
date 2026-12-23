//! The credit and licence texts each set folder carries (`README`, `LICENSE`, and the
//! `CREDITS.txt` of the sets whose licence asks for one), kept under `texts/<set>/` so a
//! rebuild reproduces what the sound sets ship with.

use std::path::Path;

/// (set name, file name, contents).
const TEXTS: &[(&str, &str, &str)] = &[
    ("grand", "README", include_str!("../texts/grand/README")),
    ("grand", "LICENSE", include_str!("../texts/grand/LICENSE")),
    (
        "grand",
        "CREDITS.txt",
        include_str!("../texts/grand/CREDITS.txt"),
    ),
    (
        "electric",
        "README",
        include_str!("../texts/electric/README"),
    ),
    (
        "electric",
        "LICENSE",
        include_str!("../texts/electric/LICENSE"),
    ),
    ("upright", "README", include_str!("../texts/upright/README")),
    (
        "upright",
        "LICENSE",
        include_str!("../texts/upright/LICENSE"),
    ),
    (
        "upright",
        "CREDITS.txt",
        include_str!("../texts/upright/CREDITS.txt"),
    ),
    (
        "harpsichord",
        "README",
        include_str!("../texts/harpsichord/README"),
    ),
    (
        "harpsichord",
        "LICENSE",
        include_str!("../texts/harpsichord/LICENSE"),
    ),
    (
        "harpsichord",
        "CREDITS.txt",
        include_str!("../texts/harpsichord/CREDITS.txt"),
    ),
    ("trumpet", "README", include_str!("../texts/trumpet/README")),
    (
        "trumpet",
        "LICENSE",
        include_str!("../texts/trumpet/LICENSE"),
    ),
    (
        "trumpet",
        "CREDITS.txt",
        include_str!("../texts/trumpet/CREDITS.txt"),
    ),
    (
        "tenor_sax",
        "README",
        include_str!("../texts/tenor_sax/README"),
    ),
    (
        "tenor_sax",
        "LICENSE",
        include_str!("../texts/tenor_sax/LICENSE"),
    ),
    (
        "tenor_sax",
        "CREDITS.txt",
        include_str!("../texts/tenor_sax/CREDITS.txt"),
    ),
    (
        "clarinet",
        "README",
        include_str!("../texts/clarinet/README"),
    ),
    (
        "clarinet",
        "LICENSE",
        include_str!("../texts/clarinet/LICENSE"),
    ),
    (
        "clarinet",
        "CREDITS.txt",
        include_str!("../texts/clarinet/CREDITS.txt"),
    ),
    ("flute", "README", include_str!("../texts/flute/README")),
    ("flute", "LICENSE", include_str!("../texts/flute/LICENSE")),
    (
        "flute",
        "CREDITS.txt",
        include_str!("../texts/flute/CREDITS.txt"),
    ),
    ("bassoon", "README", include_str!("../texts/bassoon/README")),
    (
        "bassoon",
        "LICENSE",
        include_str!("../texts/bassoon/LICENSE"),
    ),
    (
        "bassoon",
        "CREDITS.txt",
        include_str!("../texts/bassoon/CREDITS.txt"),
    ),
    ("oboe", "README", include_str!("../texts/oboe/README")),
    ("oboe", "LICENSE", include_str!("../texts/oboe/LICENSE")),
    (
        "oboe",
        "CREDITS.txt",
        include_str!("../texts/oboe/CREDITS.txt"),
    ),
    ("horn", "README", include_str!("../texts/horn/README")),
    ("horn", "LICENSE", include_str!("../texts/horn/LICENSE")),
    (
        "horn",
        "CREDITS.txt",
        include_str!("../texts/horn/CREDITS.txt"),
    ),
    ("tuba", "README", include_str!("../texts/tuba/README")),
    ("tuba", "LICENSE", include_str!("../texts/tuba/LICENSE")),
    (
        "tuba",
        "CREDITS.txt",
        include_str!("../texts/tuba/CREDITS.txt"),
    ),
    (
        "trombone",
        "README",
        include_str!("../texts/trombone/README"),
    ),
    (
        "trombone",
        "LICENSE",
        include_str!("../texts/trombone/LICENSE"),
    ),
    (
        "trombone",
        "CREDITS.txt",
        include_str!("../texts/trombone/CREDITS.txt"),
    ),
    // The two muted sets share their texts, and the licence header is the trumpet's.
    (
        "trumpet_straight",
        "README",
        include_str!("../texts/trumpet_mutes/README"),
    ),
    (
        "trumpet_straight",
        "LICENSE",
        include_str!("../texts/trumpet/LICENSE"),
    ),
    (
        "trumpet_straight",
        "CREDITS.txt",
        include_str!("../texts/trumpet_mutes/CREDITS.txt"),
    ),
    (
        "trumpet_harmon",
        "README",
        include_str!("../texts/trumpet_mutes/README"),
    ),
    (
        "trumpet_harmon",
        "LICENSE",
        include_str!("../texts/trumpet/LICENSE"),
    ),
    (
        "trumpet_harmon",
        "CREDITS.txt",
        include_str!("../texts/trumpet_mutes/CREDITS.txt"),
    ),
];

/// Writes the texts of the set `name` into `out`; a set with none (a trial) gets none.
/// Returns how many files were written.
pub fn write(name: &str, out: &Path) -> Result<usize, String> {
    let mut written = 0;
    for (_, file, text) in TEXTS.iter().filter(|(set, _, _)| *set == name) {
        std::fs::write(out.join(file), text).map_err(|e| format!("{file}: {e}"))?;
        written += 1;
    }
    Ok(written)
}
