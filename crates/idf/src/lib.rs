//! A minimal reader for the one piece of the MusE sequencer's own
//! Instrument Definition File format (`.idf`, plain XML) this app
//! actually wants: a note-number -> human-readable drum name mapping.
//! `.idf` isn't an SFZ concept at all — it's MusE's own native
//! instrument/drum-map format — but real free drum kits (the Tchimera
//! Drum Kit among them) ship one alongside their SFZ files anyway, and
//! its names ("Kick Free", "Snare Center", "Hihat Open Bow", ...) are
//! consistently nicer than deriving a pad's name from its own sample
//! filename stem the way `plugins/slimphony_drumkit`'s "Import SFZ
//! Kit" flow otherwise has to.
//!
//! Real shape (confirmed directly against the Tchimera Drum Kit's own
//! `Tchimera-Drum-Kit.idf`, not guessed): a `<Drummaps><entry><drummap>`
//! wrapper holds a flat list of `<entry pitch="N">` elements, one per
//! `0..128` MIDI note slot — most either carry `<name>`/`<enote>` (a
//! real, used drum sound; `enote` is the *actual* MIDI note, which
//! doesn't have to equal its own `pitch=` slot index) or are empty/
//! `<hide>1</hide>` (an unused slot, not a real drum). This crate
//! reads just the ones with both a name and a note, ignoring
//! `<anote>`/`<hide>`/every other MusE-specific field — not a general
//! IDF/XML parser, the same "small subset a real feature needs, not a
//! general-purpose engine" scope `crates/sfz` already uses.

/// One named drum from a `.idf` file's own drum map.
#[derive(Debug, Clone, PartialEq)]
pub struct IdfDrumEntry {
    pub name: String,
    /// The real MIDI note this name applies to (`<enote>`, not the
    /// entry's own `pitch=` slot index — they're not always equal).
    pub note: i32,
}

/// Reads and parses the `.idf` file at `path`. Best-effort, same
/// "never hard-fails, a caller importing a kit would rather see some
/// names than none" spirit `sfz::parse_file` already uses: a file that
/// can't be read just produces an empty list.
pub fn parse_file(path: &std::path::Path) -> Vec<IdfDrumEntry> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => Vec::new(),
    }
}

/// Parses `text` (an already-read `.idf` file's own contents) into its
/// named-drum list, skipping any `<entry pitch="...">` that has no
/// `<name>` or no (parseable) `<enote>` — an unused/hidden slot, not a
/// real drum.
pub fn parse(text: &str) -> Vec<IdfDrumEntry> {
    let mut entries = Vec::new();
    let mut pos = 0;
    // `<entry pitch="` (the attribute, not just `<entry>`) specifically
    // excludes the one *outer* `<entry>` (no attribute) that wraps the
    // whole `<drummap>` — only the per-note entries underneath it carry
    // `pitch=`.
    while let Some(offset) = text[pos..].find("<entry pitch=\"") {
        let entry_start = pos + offset;
        // These per-note entries never nest another `<entry>` inside
        // themselves (only plain `<name>`/`<enote>`/`<anote>`/`<hide>`
        // children), so the very next `</entry>` always bounds this
        // one's own content — no depth tracking needed.
        let Some(close_offset) = text[entry_start..].find("</entry>") else {
            break;
        };
        let content = &text[entry_start..entry_start + close_offset];
        pos = entry_start + close_offset + "</entry>".len();

        let name = extract_tag(content, "name").map(|s| s.trim().to_string());
        let note = extract_tag(content, "enote").and_then(|s| s.trim().parse::<i32>().ok());
        if let (Some(name), Some(note)) = (name, note) {
            if !name.is_empty() {
                entries.push(IdfDrumEntry { name, note });
            }
        }
    }
    entries
}

fn extract_tag(content: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = content.find(&open)? + open.len();
    let end = content[start..].find(&close)?;
    Some(content[start..start + end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_entries() {
        let text = "\
<Drummaps>
  <entry>
    <drummap>
      <entry pitch=\"0\">
        <name>Kick Free</name>
        <enote>35</enote>
        <anote>35</anote>
      </entry>
      <entry pitch=\"1\">
        <name>Kick Damp</name>
        <enote>36</enote>
        <anote>36</anote>
      </entry>
    </drummap>
  </entry>
</Drummaps>
";
        let entries = parse(text);
        assert_eq!(
            entries,
            vec![
                IdfDrumEntry {
                    name: "Kick Free".to_string(),
                    note: 35
                },
                IdfDrumEntry {
                    name: "Kick Damp".to_string(),
                    note: 36
                }
            ]
        );
    }

    #[test]
    fn skips_hidden_and_empty_slots() {
        let text = "\
<entry pitch=\"6\">
</entry>
<entry pitch=\"119\">
  <hide>1</hide>
</entry>
<entry pitch=\"7\">
  <name>Snare Rim</name>
  <enote>40</enote>
</entry>
";
        let entries = parse(text);
        assert_eq!(
            entries,
            vec![IdfDrumEntry {
                name: "Snare Rim".to_string(),
                note: 40
            }]
        );
    }

    #[test]
    fn note_is_the_enote_not_the_pitch_slot_index() {
        // A real, confirmed-real shape: pitch="5" but enote="46" — the
        // slot index and the actual MIDI note are genuinely different.
        let text = "<entry pitch=\"5\"><name>Hihat Open Bow</name><enote>46</enote><anote>46</anote></entry>";
        let entries = parse(text);
        assert_eq!(
            entries,
            vec![IdfDrumEntry {
                name: "Hihat Open Bow".to_string(),
                note: 46
            }]
        );
    }

    #[test]
    fn empty_text_produces_no_entries() {
        assert!(parse("").is_empty());
        assert!(parse("<muse version=\"1.0\"></muse>").is_empty());
    }

    #[test]
    fn parse_file_on_a_missing_file_returns_empty_not_panicking() {
        assert!(parse_file(std::path::Path::new("/nonexistent/does/not/exist.idf")).is_empty());
    }
}
