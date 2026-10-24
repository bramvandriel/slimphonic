//! A minimal Standard MIDI File (SMF) codec: just enough to round-trip a
//! channel's piano-roll notes as a real, genuinely interchangeable `.mid`
//! file (Type 0, single track) — not a project-specific format. Handles
//! note on/off, a tempo meta event, and running status on read; anything
//! fancier (multiple tracks, SMPTE division, other meta/sysex events) is
//! skipped rather than misparsed.
//!
//! `read_smf` is lenient by design for *malformed* input too, not just
//! unsupported features: a truncated or corrupted track stops cleanly
//! and reports what happened via `LoadWarnings` rather than either
//! panicking (every read goes through a bounds-checked `Cursor`) or
//! silently dropping the rest of the file. See `plans/20260924.UntrustedInputHardening.md`.

use crate::load_safety::LoadWarnings;
use crate::time_signature::TimeSignature;
use std::io;
use std::path::Path;

const TICKS_PER_QUARTER: u32 = 480;

pub struct SmfNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
    /// The note-off's velocity; 64 for a note ended by a note-on with
    /// velocity 0, which carries none.
    pub release_velocity: u8,
}

fn beat_to_ticks(beat: f32) -> u32 {
    (beat.max(0.0) * TICKS_PER_QUARTER as f32).round() as u32
}

/// The order the loader numbers a clip's notes in, and the saver predicts:
/// what survives a trip through the SMF's ticks (start, pitch, end,
/// velocities), so the project file can name a note by the id it will have
/// after loading.
pub fn order_key(n: &SmfNote) -> (u32, u8, u32, u8, u8) {
    let start = beat_to_ticks(n.start_beat);
    let end = beat_to_ticks(n.start_beat + n.length_beats).max(start + 1);
    (
        start,
        n.note,
        end,
        n.velocity.max(1),
        n.release_velocity.min(127),
    )
}

fn write_vlq(buf: &mut Vec<u8>, value: u32) {
    let mut bytes = vec![(value & 0x7F) as u8];
    let mut v = value >> 7;
    while v > 0 {
        bytes.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
    bytes.reverse();
    buf.extend_from_slice(&bytes);
}

/// The Marker (`FF 06`) texts a clip's loop is stored under: the end and
/// (when not the clip's start) the start of the looped region. Standard
/// meta events, so the file stays a plain SMF -- other software shows
/// them as markers, and "loopStart"/"loopEnd" is the common convention
/// loop-aware players read.
const LOOP_END_MARKER: &str = "loopEnd";
const LOOP_START_MARKER: &str = "loopStart";

/// What `read_smf` gets back out of a file.
pub struct SmfContents {
    pub notes: Vec<SmfNote>,
    /// The first tempo meta event, if any. Unused by the app (a clip
    /// plays at the project's tempo); the round-trip tests check it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub tempo_bpm: Option<f32>,
    /// The first time-signature meta event, if any. Unused by the app (a
    /// clip plays in the project's meter); the round-trip tests check it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub time_signature: Option<TimeSignature>,
    /// A `loopEnd` marker's position, in beats.
    pub loop_end_beat: Option<f32>,
    /// A `loopStart` marker's position, in beats.
    pub loop_start_beat: Option<f32>,
}

/// Writes `notes` as a Type-0 SMF at `path`, with tempo and time-signature
/// meta events so the
/// file is meaningful on its own if opened elsewhere — standalone note
/// data with no reference back to whatever instrument last played it —
/// and, for a clip with a loop `(start, end)`, a `loopEnd` marker (plus a
/// `loopStart` one when the start isn't the clip's start). The file's
/// total length (its End of Track position) is padded out to a whole
/// number of the meter's bars (`TimeSignature::quarters_per_bar`, the SMF
/// division being ticks per quarter like an engine beat) covering the last
/// note's end (and the loop end), not just cut off right after it.
pub fn write_smf(
    path: &Path,
    notes: &[SmfNote],
    tempo_bpm: f32,
    meter: TimeSignature,
    loop_beats: Option<(f32, f32)>,
) -> io::Result<()> {
    struct Ev {
        tick: u32,
        bytes: Vec<u8>,
    }
    let mut events: Vec<Ev> = Vec::with_capacity(notes.len() * 2 + 1);
    let mut last_end_beat = 0.0f32;
    for n in notes {
        let start = beat_to_ticks(n.start_beat);
        let end = beat_to_ticks(n.start_beat + n.length_beats).max(start + 1);
        events.push(Ev {
            tick: start,
            bytes: vec![0x90, n.note, n.velocity.max(1)],
        });
        events.push(Ev {
            tick: end,
            bytes: vec![0x80, n.note, n.release_velocity.min(127)],
        });
        last_end_beat = last_end_beat.max(n.start_beat + n.length_beats);
    }
    let marker = |text: &str, beat: f32| {
        let mut bytes = vec![0xFF, 0x06];
        write_vlq(&mut bytes, text.len() as u32);
        bytes.extend_from_slice(text.as_bytes());
        Ev {
            tick: beat_to_ticks(beat),
            bytes,
        }
    };
    if let Some((loop_start, loop_end)) = loop_beats.filter(|&(_, end)| end > 0.0) {
        if loop_start > 0.0 {
            events.push(marker(LOOP_START_MARKER, loop_start));
        }
        events.push(marker(LOOP_END_MARKER, loop_end));
        last_end_beat = last_end_beat.max(loop_end);
    }
    events.sort_by_key(|e| e.tick);

    let bar_beats = meter.bar_beats();
    let bars = (last_end_beat / bar_beats).ceil().max(1.0);
    let track_end_tick = beat_to_ticks(bars * bar_beats);

    let mut track = Vec::new();
    let micros_per_quarter = (60_000_000.0 / tempo_bpm.max(1.0)) as u32;
    write_vlq(&mut track, 0);
    track.extend_from_slice(&[0xFF, 0x51, 0x03]);
    track.push((micros_per_quarter >> 16) as u8);
    track.push((micros_per_quarter >> 8) as u8);
    track.push(micros_per_quarter as u8);
    // FF 58: numerator, log2 denominator, MIDI clocks per metronome click
    // (one beat unit at 24 per quarter), 32nds per quarter.
    let click_clocks = (meter.beat_unit() * 24.0).round().clamp(1.0, 255.0) as u8;
    write_vlq(&mut track, 0);
    track.extend_from_slice(&[
        0xFF,
        0x58,
        0x04,
        meter.num.clamp(1, 255) as u8,
        meter.den.max(1).ilog2() as u8,
        click_clocks,
        8,
    ]);

    let mut last_tick = 0u32;
    for e in &events {
        write_vlq(&mut track, e.tick - last_tick);
        track.extend_from_slice(&e.bytes);
        last_tick = e.tick;
    }
    write_vlq(&mut track, track_end_tick.saturating_sub(last_tick));
    track.extend_from_slice(&[0xFF, 0x2F, 0x00]); // end of track

    let mut file = Vec::new();
    file.extend_from_slice(b"MThd");
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes()); // format 0
    file.extend_from_slice(&1u16.to_be_bytes()); // ntrks
    file.extend_from_slice(&(TICKS_PER_QUARTER as u16).to_be_bytes());
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&(track.len() as u32).to_be_bytes());
    file.extend_from_slice(&track);

    std::fs::write(path, file)
}

/// A bounds-checked read cursor over one track's own byte range — every
/// read returns `None` instead of panicking once it runs past the end,
/// replacing this file's old raw `data[pos]`/`data[pos + 1]` indexing,
/// which had no consistent bounds check before most per-event reads
/// (found by an adversarial performance review). Kept private to this
/// file, not extracted into a shared crate: no second binary-format
/// consumer exists yet, and this project's own convention is to extract
/// on the *second* real use, not preemptively.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn peek_u8(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// `None` (and the cursor left unmoved) if `n` bytes aren't actually
    /// available — never partially advances.
    fn skip(&mut self, n: usize) -> Option<()> {
        let new_pos = self.pos.checked_add(n)?;
        if new_pos > self.data.len() {
            return None;
        }
        self.pos = new_pos;
        Some(())
    }

    fn read_vlq(&mut self) -> Option<u32> {
        let mut value = 0u32;
        loop {
            let b = self.read_u8()?;
            value = (value << 7) | (b & 0x7F) as u32;
            if b & 0x80 == 0 {
                break;
            }
        }
        Some(value)
    }
}

/// Reads notes (and, if present, the first tempo meta event) back out of an
/// SMF. Lenient: merges all tracks' note events together and skips event
/// types it doesn't need, so files from other tools still load. Also
/// lenient about *malformed* input: a track that runs out of bytes
/// mid-event stops there (keeping whatever complete events it already
/// parsed) and moves on to the next track, rather than aborting the
/// whole file — the caller decides what to do with the returned
/// `LoadWarnings` (see that type's own doc comment for why this isn't
/// just silently dropped).
pub fn read_smf(path: &Path) -> io::Result<(SmfContents, LoadWarnings)> {
    let data = std::fs::read(path)?;
    let mut warnings = LoadWarnings::default();
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a MIDI file",
        ));
    }
    // The 14-byte fixed header is already provably in bounds by the
    // check just above; only the variable-length per-track content
    // below needs the cursor treatment. The header's own length (6 today,
    // longer allowed for future fields) says where the tracks start.
    let header_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if header_len < 6 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MIDI header too short",
        ));
    }
    let ntrks = u16::from_be_bytes([data[10], data[11]]);
    let division = u16::from_be_bytes([data[12], data[13]]).max(1) as u32;
    let mut pos = 8usize.saturating_add(header_len);

    let mut notes = Vec::new();
    let mut tempo_bpm = None;
    let mut time_signature = None;
    let mut loop_end_beat = None;
    let mut loop_start_beat = None;
    let mut active: std::collections::HashMap<u8, (u32, u8)> = std::collections::HashMap::new();

    for track_index in 0..ntrks.max(1) {
        if pos + 8 > data.len() || &data[pos..pos + 4] != b"MTrk" {
            break;
        }
        pos += 4;
        let track_len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let track_end = (pos + track_len).min(data.len());

        let mut cursor = Cursor {
            data: &data[..track_end],
            pos,
        };
        let mut tick = 0u32;
        let mut running_status = 0u8;
        let mut truncated = false;

        'events: while cursor.pos < track_end {
            let Some(delta) = cursor.read_vlq() else {
                truncated = true;
                break 'events;
            };
            // Saturating: a crafted file's deltas can sum past `u32::MAX`.
            tick = tick.saturating_add(delta);

            let Some(peek) = cursor.peek_u8() else {
                truncated = true;
                break 'events;
            };
            let status = if peek & 0x80 != 0 {
                cursor.pos += 1; // consume the byte just peeked
                running_status = peek;
                peek
            } else {
                running_status
            };

            if status == 0xFF {
                let (Some(meta_type), Some(len)) = (cursor.read_u8(), cursor.read_vlq()) else {
                    truncated = true;
                    break 'events;
                };
                let len = len as usize;
                if meta_type == 0x51 && len == 3 {
                    let (Some(b0), Some(b1), Some(b2)) =
                        (cursor.read_u8(), cursor.read_u8(), cursor.read_u8())
                    else {
                        truncated = true;
                        break 'events;
                    };
                    let micros = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
                    tempo_bpm = Some(60_000_000.0 / micros.max(1) as f32);
                } else if meta_type == 0x58 && len == 4 {
                    let start = cursor.pos;
                    if cursor.skip(len).is_none() {
                        truncated = true;
                        break 'events;
                    }
                    let (num, den_pow) = (cursor.data[start], cursor.data[start + 1]);
                    if time_signature.is_none() && den_pow < 32 {
                        time_signature = Some(TimeSignature::new(num as u32, 1 << den_pow));
                    }
                } else if meta_type == 0x06 {
                    let start = cursor.pos;
                    if cursor.skip(len).is_none() {
                        truncated = true;
                        break 'events;
                    }
                    let text = &cursor.data[start..cursor.pos];
                    let beat = tick as f32 / division as f32;
                    if text.eq_ignore_ascii_case(LOOP_END_MARKER.as_bytes()) {
                        loop_end_beat = Some(beat);
                    } else if text.eq_ignore_ascii_case(LOOP_START_MARKER.as_bytes()) {
                        loop_start_beat = Some(beat);
                    }
                } else if cursor.skip(len).is_none() {
                    truncated = true;
                    break 'events;
                }
            } else if status == 0xF0 || status == 0xF7 {
                let Some(len) = cursor.read_vlq() else {
                    truncated = true;
                    break 'events;
                };
                if cursor.skip(len as usize).is_none() {
                    truncated = true;
                    break 'events;
                }
            } else {
                let hi = status & 0xF0;
                let data_len = match hi {
                    0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
                    0xC0 | 0xD0 => 1,
                    _ => 0,
                };
                // Only actually read bytes a real data_len calls for --
                // the original raw-indexing version read one byte
                // unconditionally even for the (rare) data_len == 0
                // "unrecognized status" case, which could itself run
                // past the end of a track that ends immediately after
                // such a status byte.
                let mut note = 0u8;
                let mut vel = 0u8;
                if data_len >= 1 {
                    match cursor.read_u8() {
                        Some(b) => note = b,
                        None => {
                            truncated = true;
                            break 'events;
                        }
                    }
                }
                if data_len >= 2 {
                    match cursor.read_u8() {
                        Some(b) => vel = b,
                        None => {
                            truncated = true;
                            break 'events;
                        }
                    }
                }

                if hi == 0x90 && vel > 0 {
                    active.insert(note, (tick, vel));
                } else if hi == 0x80 || hi == 0x90 {
                    // Note-on velocity 0 is a note-off with no velocity of its own.
                    let release_velocity = if hi == 0x80 {
                        vel
                    } else {
                        crate::midi_clip::DEFAULT_RELEASE_VELOCITY
                    };
                    if let Some((start_tick, start_vel)) = active.remove(&note) {
                        notes.push(SmfNote {
                            note,
                            start_beat: start_tick as f32 / division as f32,
                            length_beats: (tick - start_tick).max(1) as f32 / division as f32,
                            velocity: start_vel,
                            release_velocity,
                        });
                    }
                }
            }
        }

        if truncated {
            warnings.push(format!(
                "track {} was truncated or malformed and stopped early",
                track_index + 1
            ));
        }
        pos = track_end;
    }

    Ok((
        SmfContents {
            notes,
            tempo_bpm,
            time_signature,
            loop_end_beat,
            loop_start_beat,
        },
        warnings,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    /// The test-only counterpart of `Cursor::read_vlq`, kept separate
    /// and allowed to panic on malformed input: it only ever reads a
    /// buffer this same test just wrote itself, never foreign content,
    /// so a bug here should fail loudly, not degrade gracefully.
    fn read_vlq_from_own_output(data: &[u8], pos: &mut usize) -> u32 {
        let mut value = 0u32;
        loop {
            let b = data[*pos];
            *pos += 1;
            value = (value << 7) | (b & 0x7F) as u32;
            if b & 0x80 == 0 {
                break;
            }
        }
        value
    }

    /// A hand-built SMF: `header` as the MThd body, then one track of
    /// `events`.
    fn smf(header: &[u8], events: &[u8]) -> std::path::PathBuf {
        let mut data = b"MThd".to_vec();
        data.extend_from_slice(&(header.len() as u32).to_be_bytes());
        data.extend_from_slice(header);
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(events.len() as u32).to_be_bytes());
        data.extend_from_slice(events);
        let path = std::env::temp_dir().join(format!(
            "smf_hand_{}_{}.mid",
            std::process::id(),
            header.len() * 1000 + events.len()
        ));
        std::fs::write(&path, data).unwrap();
        path
    }

    /// One note, C4, a beat long at 480 ticks per beat.
    const ONE_NOTE: [u8; 9] = [0x00, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0];

    /// The header's own length field is honoured: a longer MThd (allowed
    /// by the spec, for future fields) still finds the track after it.
    #[test]
    fn a_longer_header_is_skipped_by_its_own_length() {
        let header = [0, 0, 0, 1, 0x01, 0xE0, 0xAB, 0xCD];
        let path = smf(&header, &ONE_NOTE);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        std::fs::remove_file(path).ok();
    }

    /// Delta times summing past `u32::MAX` saturate rather than overflow
    /// (a panic in a debug build).
    #[test]
    fn huge_delta_times_saturate() {
        let mut events = Vec::new();
        for _ in 0..20 {
            // The largest VLQ delta, then a running-status-free no-op
            // (a zero-length text meta event).
            events.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0x01, 0x00]);
        }
        events.extend_from_slice(&ONE_NOTE);
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn round_trips_notes_and_tempo() {
        let dir = std::env::temp_dir().join(format!("smf_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        let notes_in = vec![
            SmfNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: 64,
            },
            SmfNote {
                note: 64,
                start_beat: 0.5,
                length_beats: 0.5,
                velocity: 80,
                release_velocity: 64,
            },
            SmfNote {
                note: 67,
                start_beat: 1.0,
                length_beats: 2.0,
                velocity: 127,
                release_velocity: 64,
            },
        ];
        write_smf(&path, &notes_in, 140.0, TimeSignature::COMMON, None).unwrap();

        let (contents, warnings) = read_smf(&path).unwrap();
        let (notes_out, tempo_out) = (contents.notes, contents.tempo_bpm);
        assert_eq!(
            contents.loop_end_beat, None,
            "no loop point written, none read"
        );
        assert!(
            warnings.into_status_message("test").is_none(),
            "a well-formed file we just wrote ourselves should never produce a warning"
        );
        assert_eq!(notes_out.len(), 3);
        assert!(approx(tempo_out.unwrap(), 140.0), "tempo: {:?}", tempo_out);

        let mut sorted: Vec<&SmfNote> = notes_out.iter().collect();
        sorted.sort_by(|a, b| a.start_beat.partial_cmp(&b.start_beat).unwrap());

        assert_eq!(sorted[0].note, 60);
        assert!(approx(sorted[0].start_beat, 0.0));
        assert!(approx(sorted[0].length_beats, 1.0));
        assert_eq!(sorted[0].velocity, 100);

        assert_eq!(sorted[1].note, 64);
        assert!(approx(sorted[1].start_beat, 0.5));
        assert!(approx(sorted[1].length_beats, 0.5));
        assert_eq!(sorted[1].velocity, 80);

        assert_eq!(sorted[2].note, 67);
        assert!(approx(sorted[2].start_beat, 1.0));
        assert!(approx(sorted[2].length_beats, 2.0));
        assert_eq!(sorted[2].velocity, 127);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_release_velocity_round_trips_through_the_note_off() {
        let dir = std::env::temp_dir().join(format!("smf_test_release_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("release.mid");
        let note = |pitch, start, release_velocity| SmfNote {
            note: pitch,
            start_beat: start,
            length_beats: 1.0,
            velocity: 90,
            release_velocity,
        };
        let notes = vec![note(60, 0.0, 100), note(62, 2.0, 0), note(64, 4.0, 64)];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let (contents, _) = read_smf(&path).unwrap();
        let releases: Vec<(u8, u8)> = contents
            .notes
            .iter()
            .map(|n| (n.note, n.release_velocity))
            .collect();
        assert_eq!(releases, [(60, 100), (62, 0), (64, 64)]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A note-on with velocity 0 ends a note without saying how fast.
    #[test]
    fn a_note_ended_by_a_zero_velocity_note_on_releases_at_the_default() {
        let events = [
            0x00, 0x90, 60, 100, // note on
            0x83, 0x60, 0x90, 60, 0, // 480 ticks later: note on, velocity 0
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        assert_eq!(contents.notes[0].release_velocity, 64);
        std::fs::remove_file(path).ok();
    }

    /// A clip's loop point is stored as a standard Marker meta event
    /// (`FF 06`, text "loopEnd") and read back from it -- even past the
    /// last note, where the file is padded to cover it.
    #[test]
    fn a_loop_point_round_trips_as_a_standard_loop_end_marker() {
        let dir = std::env::temp_dir().join(format!("smf_test_loop_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("loop.mid");
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
        }];
        write_smf(
            &path,
            &notes,
            120.0,
            TimeSignature::COMMON,
            Some((0.0, 6.5)),
        )
        .unwrap();

        let data = std::fs::read(&path).unwrap();
        let marker = [&[0xFF, 0x06, 7][..], b"loopEnd"].concat();
        assert!(
            data.windows(marker.len()).any(|w| w == marker.as_slice()),
            "the loop point must be a plain FF 06 Marker named loopEnd"
        );
        let (contents, warnings) = read_smf(&path).unwrap();
        assert!(warnings.into_status_message("test").is_none());
        assert_eq!(contents.loop_end_beat, Some(6.5));
        assert_eq!(
            contents.loop_start_beat, None,
            "a loop from the clip's start writes no loopStart"
        );
        assert_eq!(contents.notes.len(), 1);

        write_smf(
            &path,
            &notes,
            120.0,
            TimeSignature::COMMON,
            Some((4.0, 8.0)),
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        let marker = [&[0xFF, 0x06, 9][..], b"loopStart"].concat();
        assert!(data.windows(marker.len()).any(|w| w == marker.as_slice()));
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.loop_start_beat, Some(4.0));
        assert_eq!(contents.loop_end_beat, Some(8.0));

        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert!(
            !data.windows(2).any(|w| w == [0xFF, 0x06]),
            "no loop point, no marker"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The file's total length in ticks: every event's delta, End of Track
    /// included.
    fn total_track_ticks(path: &Path) -> u32 {
        let data = std::fs::read(path).unwrap();
        let track_len = u32::from_be_bytes(data[18..22].try_into().unwrap()) as usize;
        let track = &data[22..22 + track_len];
        let mut pos = 0usize;
        let mut total_ticks = 0u32;
        while pos < track.len() {
            total_ticks += read_vlq_from_own_output(track, &mut pos);
            let status = track[pos];
            pos += 1;
            if status == 0xFF {
                let meta_type = track[pos];
                pos += 1;
                let len = read_vlq_from_own_output(track, &mut pos) as usize;
                pos += len;
                if meta_type == 0x2F {
                    break; // end of track
                }
            } else {
                pos += 2; // note on/off: two data bytes
            }
        }
        total_ticks
    }

    #[test]
    fn pads_length_to_a_whole_bar() {
        let dir = std::env::temp_dir().join(format!("smf_test_bar_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        // A note ending at beat 1.5, in 4/4 (bars are 4 beats) — the file
        // should run to the end of bar 1 (beat 4), not stop right after
        // the note, so total ticks == 4 beats * TICKS_PER_QUARTER.
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
        }];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        assert_eq!(
            total_track_ticks(&path),
            4 * TICKS_PER_QUARTER,
            "expected padding out to a full 4/4 bar"
        );

        // In eighth meters a bar is num/2 quarters: a note ending at 4.0
        // fills two bars of 6/8 (6 quarters) and two of 7/8 (7 quarters).
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 3.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
        }];
        for (meter, quarters) in [((6, 8), 6), ((7, 8), 7), ((3, 2), 6)] {
            let ts = TimeSignature::new(meter.0, meter.1);
            write_smf(&path, &notes, 120.0, ts, None).unwrap();
            assert_eq!(
                total_track_ticks(&path),
                quarters * TICKS_PER_QUARTER,
                "{ts:?}"
            );
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_time_signature_round_trips_as_a_standard_meta_event() {
        let dir = std::env::temp_dir().join(format!("smf_test_meter_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meter.mid");
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
        }];
        // FF 58 04 nn dd cc bb: dd is log2 of the denominator, cc the
        // MIDI clocks in one beat unit (12 for an eighth).
        for (num, den, bytes) in [
            (4, 4, [4u8, 2, 24, 8]),
            (6, 8, [6, 3, 12, 8]),
            (7, 8, [7, 3, 12, 8]),
            (2, 2, [2, 1, 48, 8]),
        ] {
            let ts = TimeSignature::new(num, den);
            write_smf(&path, &notes, 120.0, ts, None).unwrap();
            let data = std::fs::read(&path).unwrap();
            let event = [&[0xFF, 0x58, 0x04][..], &bytes].concat();
            assert!(
                data.windows(event.len()).any(|w| w == event.as_slice()),
                "{num}/{den}"
            );
            let (contents, warnings) = read_smf(&path).unwrap();
            assert!(warnings.into_status_message("test").is_none());
            assert_eq!(contents.time_signature, Some(ts));
            assert_eq!(contents.notes.len(), 1);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncated_track_reports_a_warning_and_keeps_notes_parsed_before_the_cut() {
        let dir = std::env::temp_dir().join(format!("smf_test_trunc_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
        }];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();

        // Chop the last 3 bytes off a well-formed file -- lands mid-event
        // (the end-of-track meta event, at minimum), simulating a file
        // truncated by a crash mid-write or a bad download.
        let mut data = std::fs::read(&path).unwrap();
        data.truncate(data.len() - 3);
        std::fs::write(&path, &data).unwrap();

        let (_contents, warnings) = read_smf(&path).unwrap();
        assert!(
            warnings.into_status_message("test").is_some(),
            "a truncated track must be reported, not silently accepted"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn garbage_after_a_valid_header_does_not_panic() {
        let dir = std::env::temp_dir().join(format!("smf_test_garbage_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        // A real header claiming one track, followed by a track chunk
        // whose own declared length reaches past the end of the file,
        // and whose actual bytes are meaningless.
        let mut data = Vec::new();
        data.extend_from_slice(b"MThd");
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&480u16.to_be_bytes());
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&1000u32.to_be_bytes()); // claims far more than is actually present
        data.extend_from_slice(&[0x00, 0x90, 0xFF]); // a lone, incomplete note-on
        std::fs::write(&path, &data).unwrap();

        let (_contents, warnings) = read_smf(&path).unwrap();
        assert!(warnings.into_status_message("test").is_some());

        std::fs::remove_dir_all(&dir).ok();
    }
}
