//! FLAC keeps the chunks of the WAV file it was made from in `APPLICATION`
//! metadata blocks with id `riff`, one chunk each (`flac
//! --keep-foreign-metadata`). Only `smpl` is taken from them; the format and
//! length come from `STREAMINFO`.

use std::io::{Read, Seek, SeekFrom};

use crate::riff::{Chunk, RiffError, MAX_CHUNKS};
use crate::{add_smpl, payload, too_large, u32_at, WavMeta, CUT_SHORT};

const STREAMINFO: u8 = 0;
const APPLICATION: u8 = 2;
/// The application id, then the chunk's own id and size.
const RIFF_HEAD: usize = 12;

/// Reads a file that starts with `fLaC`.
pub(crate) fn read<R: Read + Seek>(r: &mut R) -> Result<WavMeta, RiffError> {
    let len = r.seek(SeekFrom::End(0))?;
    let mut meta = WavMeta::default();
    let mut at = 4u64;
    for _ in 0..MAX_CHUNKS {
        // A block header: the last-block flag, the type, a 24-bit length.
        let mut head = [0u8; 4];
        r.seek(SeekFrom::Start(at))?;
        let size = match r.read_exact(&mut head) {
            Ok(()) => u32::from_be_bytes([0, head[1], head[2], head[3]]),
            Err(_) => u32::MAX,
        };
        at += 4;
        if at + u64::from(size) > len {
            meta.warnings.push(CUT_SHORT.to_string());
            break;
        }
        match head[0] & 0x7f {
            STREAMINFO if size >= 34 => stream_info(r, &mut meta)?,
            APPLICATION if size as usize >= RIFF_HEAD => riff_block(r, at, size, &mut meta)?,
            _ => {}
        }
        at += u64::from(size);
        if head[0] & 0x80 != 0 {
            break;
        }
    }
    Ok(meta)
}

fn stream_info<R: Read>(r: &mut R, meta: &mut WavMeta) -> Result<(), RiffError> {
    let mut b = [0u8; 18];
    r.read_exact(&mut b)?;
    // 20 bits of rate, 3 of channels - 1, 5 of bits - 1, 36 of frames.
    let packed = u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
    let channels = ((packed >> 41) & 7) as u16 + 1;
    let bits = ((packed >> 36) & 31) as u16 + 1;
    meta.sample_rate = (packed >> 44) as u32;
    meta.block_align = channels * bits.div_ceil(8);
    meta.frames = packed & 0xF_FFFF_FFFF;
    Ok(())
}

/// An `APPLICATION` block of `size` bytes at `at`, read if it holds the first
/// `smpl`.
fn riff_block<R: Read + Seek>(
    r: &mut R,
    at: u64,
    size: u32,
    meta: &mut WavMeta,
) -> Result<(), RiffError> {
    let mut head = [0u8; RIFF_HEAD];
    r.read_exact(&mut head)?;
    if meta.smpl.is_some() || &head[..8] != b"riffsmpl" {
        return Ok(());
    }
    let room = size - RIFF_HEAD as u32;
    let mut wanted = u32_at(&head, 8);
    if wanted > room {
        meta.warnings.push(CUT_SHORT.to_string());
        wanted = room;
    }
    let chunk = Chunk {
        id: *b"smpl",
        offset: at + RIFF_HEAD as u64,
        size: wanted,
    };
    match payload(r, &chunk)? {
        Some(b) => add_smpl(meta, &b),
        None => meta.warnings.push(too_large("sampler")),
    }
    Ok(())
}
