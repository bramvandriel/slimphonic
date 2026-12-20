//! A PCM WAV whose `fmt ` chunk is longer than 16 bytes but is not the 18 or 40 of the
//! extensible forms (padding, say) is refused by `symphonia`. [`open`] shows such a file
//! with a 16-byte `fmt `, the file on disk untouched and nothing buffered.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::io::MediaSource;

/// A file seen with `cut` bytes missing from `at` on, and some 4-byte fields overwritten.
struct Trimmed {
    file: File,
    at: u64,
    cut: u64,
    len: u64,
    pos: u64,
    patches: [(u64, [u8; 4]); 2],
}

/// The file at `path`, as a `MediaSource` that shows a PCM `fmt ` chunk of an odd length as
/// 16 bytes; any other file is passed through as it is.
pub(crate) fn open(path: &Path) -> Result<Box<dyn MediaSource>, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let found = wav_meta::riff::chunks(&mut file).ok().and_then(|walk| {
        let fmt = *walk.find(b"fmt ")?;
        let cut_off_end = walk.truncated && walk.list.last() == Some(&fmt);
        (fmt.size > 16 && fmt.size != 18 && fmt.size != 40 && !cut_off_end).then_some(fmt)
    });
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let (mut tag, mut riff_size) = ([0u8; 2], [0u8; 4]);
    let fmt = found.filter(|fmt| {
        let mut read = || {
            file.seek(SeekFrom::Start(fmt.offset))?;
            file.read_exact(&mut tag)?;
            file.seek(SeekFrom::Start(4))?;
            file.read_exact(&mut riff_size)
        };
        read().is_ok() && u16::from_le_bytes(tag) == 1
    });
    file.rewind().map_err(|e| e.to_string())?;
    let Some(fmt) = fmt else {
        return Ok(Box::new(file));
    };
    let cut = u64::from(fmt.size - 16 + (fmt.size & 1));
    let riff_size = u32::from_le_bytes(riff_size).saturating_sub(cut as u32);
    Ok(Box::new(Trimmed {
        file,
        at: fmt.offset + 16,
        cut,
        len: len.saturating_sub(cut),
        pos: 0,
        patches: [
            (4, riff_size.to_le_bytes()),
            (fmt.offset - 4, 16u32.to_le_bytes()),
        ],
    }))
}

#[cfg(test)]
#[path = "fmt_trim_tests.rs"]
mod tests;

impl Read for Trimmed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (from, room) = if self.pos < self.at {
            (self.pos, self.at - self.pos)
        } else {
            (self.pos + self.cut, u64::MAX)
        };
        let want = buf.len().min(room.min(usize::MAX as u64) as usize);
        self.file.seek(SeekFrom::Start(from))?;
        let n = self.file.read(&mut buf[..want])?;
        for (at, bytes) in self.patches {
            for (i, b) in bytes.iter().enumerate() {
                let i = at + i as u64;
                if (self.pos..self.pos + n as u64).contains(&i) {
                    buf[(i - self.pos) as usize] = *b;
                }
            }
        }
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Trimmed {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

impl MediaSource for Trimmed {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}
