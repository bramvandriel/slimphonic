//! A minimal reader for the one piece of MusE's Instrument Definition
//! File (`.idf`, XML) this app wants: note number to drum name. Real
//! free kits (Tchimera) ship one beside their SFZ files, and its names
//! beat a sample filename's stem. Shape: `<Drummaps><entry><drummap>`
//! holds `<entry pitch="N">` elements; `enote` is the actual MIDI note.
//! Entries without a name and note are unused slots.

/// One named drum from a `.idf` file's own drum map.
#[derive(Debug, Clone, PartialEq)]
pub struct IdfDrumEntry {
    pub name: String,
    /// The real MIDI note this name applies to (`<enote>`, not the
    /// entry's own `pitch=` slot index — they're not always equal).
    pub note: i32,
}

/// Reads and parses the `.idf` at `path`. `Err` if the file itself can't
/// be read -- distinct from a real, readable `.idf` that just has no
/// matching entries (an empty `Ok(vec![])`), so a caller can tell "this
/// kit has no drum names" apart from "the .idf the user pointed at
/// couldn't be opened."
pub fn parse_file(path: &std::path::Path) -> Result<Vec<IdfDrumEntry>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(parse(&text))
}

/// Parses `text` into its named-drum list, skipping entries without a
/// `<name>` or a parseable `<enote>`.
pub fn parse(text: &str) -> Vec<IdfDrumEntry> {
    let mut entries = Vec::new();
    let mut pos = 0;
    // `<entry pitch="` excludes the outer wrapping `<entry>`.
    while let Some(offset) = text[pos..].find("<entry pitch=\"") {
        let entry_start = pos + offset;
        // Per-note entries never nest another `<entry>`, so the next
        // `</entry>` bounds this one.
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
    fn parse_file_on_a_missing_file_reports_an_error_not_panicking() {
        assert!(parse_file(std::path::Path::new("/nonexistent/does/not/exist.idf")).is_err());
    }
}
