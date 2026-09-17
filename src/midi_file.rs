//! A minimal Standard MIDI File (SMF) codec: just enough to round-trip a
//! channel's piano-roll notes as a real, genuinely interchangeable `.mid`
//! file (Type 0, single track) — not a project-specific format. Handles
//! note on/off, a tempo meta event, and running status on read; anything
//! fancier (multiple tracks, SMPTE division, other meta/sysex events) is
//! skipped rather than misparsed.

use std::io;
use std::path::Path;

const TICKS_PER_QUARTER: u32 = 480;

pub struct SmfNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
}

fn beat_to_ticks(beat: f32) -> u32 {
    (beat.max(0.0) * TICKS_PER_QUARTER as f32).round() as u32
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

/// Writes `notes` as a Type-0 SMF at `path`, with a tempo meta event so the
/// file is meaningful on its own if opened elsewhere — standalone note
/// data with no reference back to whatever instrument last played it. The
/// file's total length (its End of Track position) is padded out to a
/// whole number of `beats_per_bar`-beat bars covering the last note's end,
/// not just cut off right after it.
pub fn write_smf(
    path: &Path,
    notes: &[SmfNote],
    tempo_bpm: f32,
    beats_per_bar: u32,
) -> io::Result<()> {
    struct Ev {
        tick: u32,
        bytes: [u8; 3],
    }
    let mut events: Vec<Ev> = Vec::with_capacity(notes.len() * 2);
    let mut last_end_beat = 0.0f32;
    for n in notes {
        let start = beat_to_ticks(n.start_beat);
        let end = beat_to_ticks(n.start_beat + n.length_beats).max(start + 1);
        events.push(Ev {
            tick: start,
            bytes: [0x90, n.note, n.velocity.max(1)],
        });
        events.push(Ev {
            tick: end,
            bytes: [0x80, n.note, 0],
        });
        last_end_beat = last_end_beat.max(n.start_beat + n.length_beats);
    }
    events.sort_by_key(|e| e.tick);

    let bars = (last_end_beat / beats_per_bar.max(1) as f32)
        .ceil()
        .max(1.0);
    let track_end_tick = beat_to_ticks(bars * beats_per_bar.max(1) as f32);

    let mut track = Vec::new();
    let micros_per_quarter = (60_000_000.0 / tempo_bpm.max(1.0)) as u32;
    write_vlq(&mut track, 0);
    track.extend_from_slice(&[0xFF, 0x51, 0x03]);
    track.push((micros_per_quarter >> 16) as u8);
    track.push((micros_per_quarter >> 8) as u8);
    track.push(micros_per_quarter as u8);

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

fn read_vlq(data: &[u8], pos: &mut usize) -> u32 {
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

/// Reads notes (and, if present, the first tempo meta event) back out of an
/// SMF. Lenient: merges all tracks' note events together and skips event
/// types it doesn't need, so files from other tools still load.
pub fn read_smf(path: &Path) -> io::Result<(Vec<SmfNote>, Option<f32>)> {
    let data = std::fs::read(path)?;
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a MIDI file",
        ));
    }
    let mut pos = 8; // skip "MThd" + 4-byte header length (always 6)
    let _format = u16::from_be_bytes([data[pos], data[pos + 1]]);
    pos += 2;
    let ntrks = u16::from_be_bytes([data[pos], data[pos + 1]]);
    pos += 2;
    let division = u16::from_be_bytes([data[pos], data[pos + 1]]).max(1) as u32;
    pos += 2;

    let mut notes = Vec::new();
    let mut tempo_bpm = None;
    let mut active: std::collections::HashMap<u8, (u32, u8)> = std::collections::HashMap::new();

    for _ in 0..ntrks.max(1) {
        if pos + 8 > data.len() || &data[pos..pos + 4] != b"MTrk" {
            break;
        }
        pos += 4;
        let track_len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let track_end = (pos + track_len).min(data.len());

        let mut tick = 0u32;
        let mut running_status = 0u8;
        while pos < track_end {
            tick += read_vlq(&data, &mut pos);

            let status = if data[pos] & 0x80 != 0 {
                let s = data[pos];
                pos += 1;
                running_status = s;
                s
            } else {
                running_status
            };

            if status == 0xFF {
                let meta_type = data[pos];
                pos += 1;
                let len = read_vlq(&data, &mut pos) as usize;
                if meta_type == 0x51 && len == 3 {
                    let micros = ((data[pos] as u32) << 16)
                        | ((data[pos + 1] as u32) << 8)
                        | (data[pos + 2] as u32);
                    tempo_bpm = Some(60_000_000.0 / micros.max(1) as f32);
                }
                pos += len;
            } else if status == 0xF0 || status == 0xF7 {
                let len = read_vlq(&data, &mut pos) as usize;
                pos += len;
            } else {
                let hi = status & 0xF0;
                let data_len = match hi {
                    0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
                    0xC0 | 0xD0 => 1,
                    _ => 0,
                };
                let note = data[pos];
                let vel = if data_len >= 2 { data[pos + 1] } else { 0 };
                pos += data_len;

                if hi == 0x90 && vel > 0 {
                    active.insert(note, (tick, vel));
                } else if hi == 0x80 || hi == 0x90 {
                    if let Some((start_tick, start_vel)) = active.remove(&note) {
                        notes.push(SmfNote {
                            note,
                            start_beat: start_tick as f32 / division as f32,
                            length_beats: (tick - start_tick).max(1) as f32 / division as f32,
                            velocity: start_vel,
                        });
                    }
                }
            }
        }
        pos = track_end;
    }

    Ok((notes, tempo_bpm))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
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
            },
            SmfNote {
                note: 64,
                start_beat: 0.5,
                length_beats: 0.5,
                velocity: 80,
            },
            SmfNote {
                note: 67,
                start_beat: 1.0,
                length_beats: 2.0,
                velocity: 127,
            },
        ];
        write_smf(&path, &notes_in, 140.0, 4).unwrap();

        let (notes_out, tempo_out) = read_smf(&path).unwrap();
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
        }];
        write_smf(&path, &notes, 120.0, 4).unwrap();

        let data = std::fs::read(&path).unwrap();
        let track_len = u32::from_be_bytes(data[18..22].try_into().unwrap()) as usize;
        let track = &data[22..22 + track_len];

        // Sum every event's delta-time to get the file's total tick length.
        let mut pos = 0usize;
        let mut total_ticks = 0u32;
        while pos < track.len() {
            total_ticks += read_vlq(track, &mut pos);
            let status = track[pos];
            pos += 1;
            if status == 0xFF {
                let meta_type = track[pos];
                pos += 1;
                let len = read_vlq(track, &mut pos) as usize;
                pos += len;
                if meta_type == 0x2F {
                    break; // end of track
                }
            } else {
                pos += 2; // note on/off: two data bytes
            }
        }

        assert_eq!(
            total_ticks,
            4 * TICKS_PER_QUARTER,
            "expected padding out to a full 4/4 bar"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
