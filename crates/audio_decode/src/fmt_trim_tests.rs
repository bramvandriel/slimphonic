use super::*;
use crate::{decode_mono_or_stereo, DecodedAudio};
use std::io::{Read, Seek, SeekFrom};
use test_tmp::TestDir;

fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut c = id.to_vec();
    c.extend((body.len() as u32).to_le_bytes());
    c.extend(body);
    c.extend(&[0][..body.len() & 1]);
    c
}

/// A PCM WAV with an `fmt ` payload of `fmt_len` bytes (extension fields zero), after an
/// odd-sized JUNK and a bext when `lead`.
fn wav(fmt_len: usize, bits: u16, channels: u16, lead: bool) -> Vec<u8> {
    let mut fmt = vec![0u8; fmt_len];
    fmt[..2].copy_from_slice(&1u16.to_le_bytes());
    fmt[2..4].copy_from_slice(&channels.to_le_bytes());
    fmt[4..8].copy_from_slice(&48_000u32.to_le_bytes());
    let width = bits / 8 * channels;
    fmt[8..12].copy_from_slice(&(48_000 * u32::from(width)).to_le_bytes());
    fmt[12..14].copy_from_slice(&width.to_le_bytes());
    fmt[14..16].copy_from_slice(&bits.to_le_bytes());
    let data: Vec<u8> = (0..400 * usize::from(width))
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    let mut body = b"WAVE".to_vec();
    if lead {
        body.extend(chunk(b"JUNK", &[1; 5]));
        body.extend(chunk(b"bext", &[2; 20]));
    }
    body.extend(chunk(b"fmt ", &fmt));
    body.extend(chunk(b"data", &data));
    chunk(b"RIFF", &body)
}

fn decode(dir: &TestDir, bytes: &[u8]) -> Result<DecodedAudio, String> {
    let path = dir.join("t.wav");
    std::fs::write(&path, bytes).unwrap();
    decode_mono_or_stereo(&path)
}

#[test]
fn a_pcm_fmt_chunk_of_any_length_decodes_like_the_16_byte_one() {
    let dir = TestDir::new("fmt_trim");
    for (bits, channels) in [(16, 1), (24, 2)] {
        for lead in [false, true] {
            let plain = decode(&dir, &wav(16, bits, channels, lead)).unwrap();
            for len in [18, 20, 22, 28, 40] {
                let d = decode(&dir, &wav(len, bits, channels, lead)).unwrap();
                assert_eq!(d.samples, plain.samples, "fmt {len} {bits} bit lead {lead}");
                assert_eq!(
                    (d.channels, d.sample_rate),
                    (plain.channels, plain.sample_rate)
                );
            }
        }
    }
}

#[test]
fn a_crafted_fmt_chunk_gives_an_error_or_audio_never_a_panic() {
    let dir = TestDir::new("fmt_trim");
    let good = wav(20, 16, 1, true);
    let fmt_at = good.windows(4).position(|w| w == b"fmt ").unwrap();
    for size in [17u32, 0xFFFF_FFFF, good.len() as u32 + 1, 0] {
        let mut bytes = good.clone();
        bytes[fmt_at + 4..fmt_at + 8].copy_from_slice(&size.to_le_bytes());
        let _ = decode(&dir, &bytes);
    }
    let _ = decode(&dir, &good[..fmt_at + 14]);
    let mut no_channels = good.clone();
    no_channels[fmt_at + 10..fmt_at + 12].fill(0);
    assert!(decode(&dir, &no_channels).is_err());
}

#[test]
fn the_trimmed_view_reads_and_seeks_like_the_bytes_it_stands_for() {
    let dir = TestDir::new("fmt_trim");
    let (long, short) = (wav(21, 16, 1, true), wav(16, 16, 1, true));
    let path = dir.join("t.wav");
    std::fs::write(&path, &long).unwrap();
    let mut view = open(&path).unwrap();
    assert_eq!(view.byte_len(), Some(short.len() as u64));
    let mut all = Vec::new();
    view.seek(SeekFrom::Start(3)).unwrap();
    view.read_to_end(&mut all).unwrap();
    assert_eq!(all, short[3..]);
    view.seek(SeekFrom::End(-10)).unwrap();
    let mut tail = [0u8; 10];
    view.read_exact(&mut tail).unwrap();
    assert_eq!(tail, short[short.len() - 10..]);
}
