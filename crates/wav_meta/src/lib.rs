//! A WAV file's own metadata: the `smpl` chunk (root note, fine tune, loop)
//! and the `acid` chunk (tempo, beats, one-shot flag), read defensively. A
//! FLAC file answers with the `smpl` chunk it kept from its WAV.
//! Nothing here decodes audio and nothing panics on crafted bytes.

mod flac;
pub mod riff;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The first loop of the `smpl` chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Smpl {
    /// `dwMIDIUnityNote`, clamped to 0..=127.
    pub unity_note: u8,
    /// `dwMIDIPitchFraction` in cents (0..100): how far above the unity
    /// note the recording sits.
    pub fine_cents: f32,
    /// `(start, end)` in frames, as the chunk stores them (`end` is the
    /// last frame of the loop, inclusive).
    pub loop_frames: Option<(u64, u64)>,
}

/// The `acid` chunk. Layout (the one JUCE's `WavAudioFormat` writes):
/// u32 flags, u16 root note, u16 reserved, f32 reserved, u32 beats,
/// u16 meter denominator, u16 meter numerator, f32 tempo; 24 bytes.
/// Flags: bit 0 one-shot, bit 1 root note is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Acid {
    pub one_shot: bool,
    /// Only when the flags say the root is set.
    pub root_note: Option<u8>,
    pub beats: u32,
    /// `(numerator, denominator)`.
    pub meter: (u16, u16),
    /// Kept only when finite and in 40..=300.
    pub tempo_bpm: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WavMeta {
    pub frames: u64,
    pub sample_rate: u32,
    pub block_align: u16,
    pub smpl: Option<Smpl>,
    pub acid: Option<Acid>,
    /// Problems found, one line each, for the Status bar.
    pub warnings: Vec<String>,
}

const SMPL_HEADER: usize = 36;
const SMPL_LOOP: usize = 24;
const ACID_LEN: usize = 24;
/// Chunks of metadata are tiny; a bigger one is not read.
const MAX_META_CHUNK: u32 = 1 << 20;
const CUT_SHORT: &str = "the file's chunk list is cut short";

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Reads `path`'s format, length and sampler metadata. An error means not a
/// readable WAV or FLAC; odd metadata is a warning, never an error.
pub fn read(path: &Path) -> Result<WavMeta, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("cannot be opened: {e}"))?;
    read_from(&mut file).map_err(|e| e.to_string())
}

pub fn read_from<R: Read + Seek>(r: &mut R) -> Result<WavMeta, riff::RiffError> {
    let mut magic = [0u8; 4];
    r.seek(SeekFrom::Start(0))?;
    if r.read_exact(&mut magic).is_ok() && &magic == b"fLaC" {
        return flac::read(r);
    }
    let found = riff::chunks(r)?;
    let mut meta = WavMeta::default();
    if let Some(fmt) = found.find(b"fmt ").filter(|c| c.size >= 16) {
        match payload(r, fmt)? {
            Some(b) => {
                meta.sample_rate = u32_at(&b, 4);
                meta.block_align = u16_at(&b, 12);
            }
            None => meta.warnings.push(too_large("format")),
        }
    }
    if let Some(data) = found.find(b"data") {
        if meta.block_align > 0 {
            meta.frames = u64::from(data.size) / u64::from(meta.block_align);
        }
    }
    if found.truncated {
        meta.warnings.push(CUT_SHORT.to_string());
    }
    if let Some(c) = found.find(b"smpl") {
        match payload(r, c)? {
            Some(b) => add_smpl(&mut meta, &b),
            None => meta.warnings.push(too_large("sampler")),
        }
    }
    acid_then(r, &found, meta)
}

/// Takes the root, fine tune and loop from the bytes of a `smpl` chunk.
fn add_smpl(meta: &mut WavMeta, b: &[u8]) {
    meta.smpl = parse_smpl(b);
    if meta.smpl.is_none() {
        meta.warnings
            .push("its sampler chunk is too short to read".to_string());
    }
    if let Some(issue) = loop_issue(b, meta) {
        meta.warnings.push(issue);
    }
}

/// Reads the `acid` chunk into `meta`, the last step of `read_from`.
fn acid_then<R: Read + Seek>(
    r: &mut R,
    found: &riff::Chunks,
    mut meta: WavMeta,
) -> Result<WavMeta, riff::RiffError> {
    if let Some(c) = found.find(b"acid") {
        let Some(b) = payload(r, c)? else {
            meta.warnings.push(too_large("ACID"));
            return Ok(meta);
        };
        if b.len() < ACID_LEN {
            meta.warnings
                .push("its ACID chunk is too short to read".to_string());
        } else {
            let flags = u32_at(&b, 0);
            let tempo = f32::from_bits(u32_at(&b, 20));
            meta.acid = Some(Acid {
                one_shot: flags & 1 != 0,
                root_note: (flags & 2 != 0 && u16_at(&b, 4) <= 127).then(|| u16_at(&b, 4) as u8),
                beats: u32_at(&b, 12),
                meter: (u16_at(&b, 18), u16_at(&b, 16)),
                tempo_bpm: (40.0..=300.0).contains(&tempo).then_some(tempo),
            });
        }
    }
    Ok(meta)
}

fn too_large(chunk: &str) -> String {
    format!("its {chunk} chunk is too large to read")
}

/// The chunk's bytes, or `None` for a chunk over `MAX_META_CHUNK`, which is
/// reported rather than read.
fn payload<R: Read + Seek>(r: &mut R, c: &riff::Chunk) -> Result<Option<Vec<u8>>, riff::RiffError> {
    if c.size > MAX_META_CHUNK {
        return Ok(None);
    }
    let mut b = vec![0u8; c.size as usize];
    r.seek(SeekFrom::Start(c.offset))?;
    r.read_exact(&mut b)?;
    Ok(Some(b))
}

fn parse_smpl(b: &[u8]) -> Option<Smpl> {
    if b.len() < SMPL_HEADER {
        return None;
    }
    let unity_note = u32_at(b, 12).min(127) as u8;
    let fine_cents = (f64::from(u32_at(b, 16)) / 4_294_967_296.0 * 100.0) as f32;
    Some(Smpl {
        unity_note,
        fine_cents,
        loop_frames: None,
    })
}

/// Fills `meta.smpl`'s loop from the first loop record; returns a warning
/// line when the loop was dropped or reinterpreted.
fn loop_issue(b: &[u8], meta: &mut WavMeta) -> Option<String> {
    meta.smpl?;
    if b.len() < SMPL_HEADER + SMPL_LOOP || u32_at(b, 28) == 0 {
        return None;
    }
    let (mut start, mut end) = (
        u64::from(u32_at(b, SMPL_HEADER + 8)),
        u64::from(u32_at(b, SMPL_HEADER + 12)),
    );
    let mut line = None;
    let align = u64::from(meta.block_align);
    // A known bad-writer class stores byte offsets instead of frames.
    if end > meta.frames
        && align > 1
        && start % align == 0
        && end % align == 0
        && end <= meta.frames * align
    {
        start /= align;
        end /= align;
        line = Some("its loop points were byte offsets, read as frames".to_string());
    }
    if start >= end || end > meta.frames {
        return Some("its loop points are out of range and were ignored".to_string());
    }
    if let Some(s) = meta.smpl.as_mut() {
        s.loop_frames = Some((start, end));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(body);
        if body.len() % 2 == 1 {
            v.push(0);
        }
        v
    }

    fn fmt_chunk() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48_000u32.to_le_bytes());
        b.extend_from_slice(&96_000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        chunk(b"fmt ", &b)
    }

    /// A mono 16-bit file of `frames` frames with `extra` chunks after data.
    fn wav(frames: usize, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        body.extend(fmt_chunk());
        body.extend(chunk(b"data", &vec![0u8; frames * 2]));
        for e in extra {
            body.extend_from_slice(e);
        }
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend(body);
        v
    }

    fn smpl(unity: u32, fraction: u32, lp: Option<(u32, u32)>) -> Vec<u8> {
        let mut b = vec![0u8; SMPL_HEADER];
        b[12..16].copy_from_slice(&unity.to_le_bytes());
        b[16..20].copy_from_slice(&fraction.to_le_bytes());
        if let Some((s, e)) = lp {
            b[28..32].copy_from_slice(&1u32.to_le_bytes());
            let mut l = vec![0u8; SMPL_LOOP];
            l[8..12].copy_from_slice(&s.to_le_bytes());
            l[12..16].copy_from_slice(&e.to_le_bytes());
            b.extend(l);
        }
        chunk(b"smpl", &b)
    }

    fn acid(flags: u32, root: u16, beats: u32, tempo: f32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&root.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0f32.to_le_bytes());
        b.extend_from_slice(&beats.to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&tempo.to_le_bytes());
        chunk(b"acid", &b)
    }

    fn parse(bytes: Vec<u8>) -> Result<WavMeta, riff::RiffError> {
        read_from(&mut Cursor::new(bytes))
    }

    #[test]
    fn reads_a_smpl_unity_note_fine_tune_and_loop() {
        let m = parse(wav(1000, &[smpl(36, 1 << 31, Some((100, 900)))])).unwrap();
        let s = m.smpl.unwrap();
        assert_eq!(s.unity_note, 36);
        assert!((s.fine_cents - 50.0).abs() < 1e-3);
        assert_eq!(s.loop_frames, Some((100, 900)));
        assert_eq!((m.frames, m.sample_rate, m.block_align), (1000, 48_000, 2));
        assert!(m.warnings.is_empty());
    }

    #[test]
    fn reads_an_acid_tempo_beats_and_one_shot_flag() {
        let m = parse(wav(10, &[acid(0b11, 60, 8, 100.0)])).unwrap();
        let a = m.acid.unwrap();
        assert!(a.one_shot);
        assert_eq!(a.root_note, Some(60));
        assert_eq!((a.beats, a.meter, a.tempo_bpm), (8, (4, 4), Some(100.0)));
        let m = parse(wav(10, &[acid(0, 60, 8, 100.0)])).unwrap();
        let a = m.acid.unwrap();
        assert!(!a.one_shot);
        assert_eq!(a.root_note, None);
    }

    #[test]
    fn finds_smpl_after_the_data_and_list_chunks() {
        let list = chunk(b"LIST", b"INFOabc");
        let m = parse(wav(10, &[list, smpl(60, 0, None)])).unwrap();
        assert_eq!(m.smpl.unwrap().unity_note, 60);
    }

    #[test]
    fn a_truncated_smpl_chunk_is_a_warning_not_a_panic() {
        let mut bytes = wav(10, &[smpl(60, 0, Some((1, 5)))]);
        bytes.truncate(bytes.len() - 40);
        let m = parse(bytes).unwrap();
        assert!(m.smpl.is_none());
        assert!(!m.warnings.is_empty());
    }

    #[test]
    fn a_byte_offset_loop_past_the_frame_count_is_read_as_bytes_with_a_line() {
        let m = parse(wav(1000, &[smpl(60, 0, Some((200, 1800)))])).unwrap();
        assert_eq!(m.smpl.unwrap().loop_frames, Some((100, 900)));
        assert_eq!(m.warnings.len(), 1);
    }

    #[test]
    fn a_loop_with_start_after_end_is_dropped_with_a_line() {
        let m = parse(wav(1000, &[smpl(60, 0, Some((500, 100)))])).unwrap();
        assert_eq!(m.smpl.unwrap().loop_frames, None);
        assert_eq!(m.warnings.len(), 1);
    }

    #[test]
    fn an_unusable_acid_tempo_is_no_tempo() {
        let m = parse(wav(10, &[acid(0, 0, 4, f32::NAN)])).unwrap();
        assert_eq!(m.acid.unwrap().tempo_bpm, None);
        let m = parse(wav(10, &[acid(0, 0, 4, 1000.0)])).unwrap();
        assert_eq!(m.acid.unwrap().tempo_bpm, None);
    }

    #[test]
    fn a_chunk_size_past_eof_keeps_what_was_found() {
        let mut bytes = wav(10, &[]);
        bytes.extend_from_slice(b"smpl");
        bytes.extend_from_slice(&9999u32.to_le_bytes());
        let found = riff::chunks(&mut Cursor::new(bytes.clone())).unwrap();
        assert!(found.truncated);
        assert!(found.find(b"data").is_some());
        let m = parse(bytes).unwrap();
        assert_eq!(m.frames, 10);
        assert!(!m.warnings.is_empty());
    }

    /// A file whose `id` chunk is just over `MAX_META_CHUNK` and really that long.
    fn wav_with_huge(id: &[u8; 4]) -> Vec<u8> {
        let huge = chunk(id, &vec![0u8; MAX_META_CHUNK as usize + 16]);
        let mut body = b"WAVE".to_vec();
        if id == b"fmt " {
            body.extend(huge);
            body.extend(chunk(b"data", &[0u8; 20]));
        } else {
            body.extend(fmt_chunk());
            body.extend(chunk(b"data", &[0u8; 20]));
            body.extend(huge);
        }
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend(body);
        v
    }

    #[test]
    fn a_fmt_chunk_over_the_cap_is_missing_not_a_panic() {
        let m = parse(wav_with_huge(b"fmt ")).unwrap();
        assert_eq!((m.sample_rate, m.block_align, m.frames), (0, 0, 0));
        assert!(
            m.warnings
                .iter()
                .any(|w| w.contains("format chunk is too large")),
            "{:?}",
            m.warnings
        );
    }

    #[test]
    fn smpl_and_acid_chunks_over_the_cap_are_warnings_not_panics() {
        for (id, word) in [(b"smpl", "sampler"), (b"acid", "ACID")] {
            let m = parse(wav_with_huge(id)).unwrap();
            assert!(m.smpl.is_none() && m.acid.is_none());
            assert_eq!(m.sample_rate, 48_000, "the format still reads");
            let expected = format!("{word} chunk is too large");
            assert!(
                m.warnings.iter().any(|w| w.contains(&expected)),
                "{:?}",
                m.warnings
            );
        }
    }

    #[test]
    fn mangled_files_with_chunks_over_the_cap_never_panic() {
        let mut rng = xorshift::XorShift64Star::new(11);
        for id in [b"fmt ", b"smpl", b"acid"] {
            let good = wav_with_huge(id);
            for _ in 0..40 {
                let mut bytes = good.clone();
                for _ in 0..rng.next_below(6) {
                    // Mangle the headers, where the sizes are, not the zero payload.
                    let i = rng.next_below(64) as usize;
                    bytes[i] = rng.next_below(256) as u8;
                }
                let _ = parse(bytes);
            }
        }
    }

    /// A FLAC file of mono 16-bit `frames` whose `APPLICATION` blocks hold
    /// `chunks`, metadata only.
    fn flac(frames: u64, chunks: &[Vec<u8>]) -> Vec<u8> {
        let block = |kind: u8, body: &[u8]| {
            let mut v = (body.len() as u32).to_be_bytes().to_vec();
            v[0] = kind;
            v.extend_from_slice(body);
            v
        };
        let mut info = [0u8; 34];
        let packed = (48_000u64 << 44) | (15 << 36) | frames;
        info[10..18].copy_from_slice(&packed.to_be_bytes());
        let mut v = b"fLaC".to_vec();
        v.extend(block(0, &info));
        for c in chunks {
            v.extend(block(2, &[b"riff".as_slice(), c].concat()));
        }
        v.extend(block(0x80 | 1, &[0; 8]));
        v
    }

    #[test]
    fn a_flac_answers_with_the_loop_of_the_chunk_it_kept() {
        let kept = [fmt_chunk(), smpl(65, 0, Some((100, 900)))];
        let m = parse(flac(1000, &kept)).unwrap();
        assert_eq!((m.frames, m.sample_rate, m.block_align), (1000, 48_000, 2));
        let s = m.smpl.unwrap();
        assert_eq!((s.unity_note, s.loop_frames), (65, Some((100, 900))));
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);

        let m = parse(flac(1000, &[fmt_chunk()])).unwrap();
        assert_eq!((m.frames, m.smpl, m.warnings.len()), (1000, None, 0));
    }

    #[test]
    fn a_flac_that_lies_about_a_length_is_a_warning_not_a_panic() {
        // The chunk claims far more than its block holds.
        let mut long = smpl(60, 0, Some((100, 900)));
        long[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let m = parse(flac(1000, &[long])).unwrap();
        assert_eq!(m.smpl.unwrap().loop_frames, Some((100, 900)));
        assert_eq!(m.warnings, [CUT_SHORT]);

        let good = flac(1000, &[smpl(60, 0, Some((100, 900)))]);
        for cut in 4..good.len() {
            let m = parse(good[..cut].to_vec()).unwrap();
            assert_eq!(m.warnings, [CUT_SHORT], "cut at {cut}");
        }
        let mut rng = xorshift::XorShift64Star::new(13);
        for _ in 0..2000 {
            let mut bytes = good.clone();
            for _ in 0..1 + rng.next_below(8) {
                let i = rng.next_below(bytes.len() as u32) as usize;
                bytes[i] = rng.next_below(256) as u8;
            }
            let _ = parse(bytes);
        }
    }

    #[test]
    fn a_non_wav_is_an_error() {
        assert!(parse(b"not a wav file at all".to_vec()).is_err());
        assert!(parse(Vec::new()).is_err());
    }

    #[test]
    fn random_bytes_and_mangled_files_never_panic() {
        let mut rng = xorshift::XorShift64Star::new(7);
        let good = wav(100, &[smpl(60, 5, Some((1, 50))), acid(3, 60, 4, 120.0)]);
        for round in 0..2000 {
            let mut bytes = if round % 2 == 0 {
                good.clone()
            } else {
                let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
                v.extend((0..rng.next_below(200)).map(|_| rng.next_below(256) as u8));
                v
            };
            for _ in 0..rng.next_below(8) {
                if bytes.is_empty() {
                    break;
                }
                let i = rng.next_below(bytes.len() as u32) as usize;
                bytes[i] = rng.next_below(256) as u8;
            }
            let cut = rng.next_below(bytes.len() as u32 + 1) as usize;
            bytes.truncate(cut);
            let _ = parse(bytes);
        }
    }
}
