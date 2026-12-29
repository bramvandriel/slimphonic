//! A RIFF/WAVE chunk walker: the one place the top-level chunk list of a
//! WAV file is read.

use std::io::{Read, Seek, SeekFrom};

/// A walk never follows more chunks than this: a crafted file of empty
/// chunks cannot keep the reader busy.
pub const MAX_CHUNKS: usize = 4096;

/// One top-level chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: [u8; 4],
    /// Where the payload starts (after the 8-byte chunk header).
    pub offset: u64,
    /// The payload length: as the header says, cut to what the file holds.
    pub size: u32,
}

/// What a walk found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chunks {
    pub list: Vec<Chunk>,
    /// A chunk ran past the end of the file (its `size` is cut to what is
    /// there, and the walk ended), or the chunk limit was reached.
    pub truncated: bool,
}

impl Chunks {
    /// The first chunk with this id.
    pub fn find(&self, id: &[u8; 4]) -> Option<&Chunk> {
        self.list.iter().find(|c| &c.id == id)
    }
}

#[derive(Debug)]
pub enum RiffError {
    Io(std::io::Error),
    /// The file does not start with `RIFF....WAVE`.
    NotWave,
}

impl std::fmt::Display for RiffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RiffError::Io(e) => write!(f, "cannot be read: {e}"),
            RiffError::NotWave => f.write_str("is not a WAV file"),
        }
    }
}

impl From<std::io::Error> for RiffError {
    fn from(e: std::io::Error) -> Self {
        RiffError::Io(e)
    }
}

/// Walks every top-level chunk of the WAVE file `r` (word-aligned: a pad
/// byte follows an odd size). A chunk running past the end of the file is
/// kept with its size cut to the file, the walk ends and `truncated` is
/// set; what was found before it stays usable.
pub fn chunks<R: Read + Seek>(r: &mut R) -> Result<Chunks, RiffError> {
    let len = r.seek(SeekFrom::End(0))?;
    r.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 12];
    if r.read_exact(&mut head).is_err() || &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
        return Err(RiffError::NotWave);
    }
    Ok(chunks_between(r, 12, len)?)
}

/// The same walk over the chunks in `at..end`, which must lie inside the file:
/// those of a list, or of another RIFF form.
pub fn chunks_between<R: Read + Seek>(r: &mut R, mut at: u64, end: u64) -> std::io::Result<Chunks> {
    let mut out = Chunks::default();
    while at + 8 <= end {
        if out.list.len() >= MAX_CHUNKS {
            out.truncated = true;
            break;
        }
        let mut ch = [0u8; 8];
        r.seek(SeekFrom::Start(at))?;
        r.read_exact(&mut ch)?;
        let id = [ch[0], ch[1], ch[2], ch[3]];
        let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        let offset = at + 8;
        let room = end - offset;
        if u64::from(size) > room {
            out.list.push(Chunk {
                id,
                offset,
                size: room as u32,
            });
            out.truncated = true;
            break;
        }
        out.list.push(Chunk { id, offset, size });
        at = offset + u64::from(size) + u64::from(size & 1);
    }
    Ok(out)
}
