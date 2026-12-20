//! A PCM or float WAV whose `fmt ` chunk is longer than 16 bytes, but is not the 18 of
//! WAVEFORMATEX or the 40 of the extensible form, is refused by `symphonia` (padding, say).
//! [`open`] shows such a file as a 36-byte head with a 16-byte `fmt `, then the file from the
//! end of its own `fmt ` chunk: the file on disk is untouched and nothing is buffered. The
//! RIFF size is left as the file has it, so a streamed WAV (sizes 0xFFFFFFFF) still reads.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::io::MediaSource;

struct Trimmed {
    file: File,
    head: [u8; 36],
    /// How far the file's bytes sit from the view's: the file's fmt end less the head.
    cut: u64,
    len: u64,
    pos: u64,
}

/// The file at `path` as a `MediaSource`: trimmed when it needs it, else the file itself.
pub(crate) fn open(path: &Path) -> Result<Box<dyn MediaSource>, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let found = trimmed(&mut file);
    file.rewind().map_err(|e| e.to_string())?;
    Ok(match found {
        Some((head, cut, len)) => Box::new(Trimmed {
            file,
            head,
            cut,
            len,
            pos: 0,
        }),
        None => Box::new(file),
    })
}

fn trimmed(file: &mut File) -> Option<([u8; 36], u64, u64)> {
    let fmt = *wav_meta::riff::chunks(file).ok()?.find(b"fmt ")?;
    if fmt.size <= 16 || matches!(fmt.size, 18 | 40) {
        return None;
    }
    let mut head = *b"RIFF....WAVEfmt \x10\0\0\0................";
    file.seek(SeekFrom::Start(4)).ok()?;
    file.read_exact(&mut head[4..8]).ok()?;
    file.seek(SeekFrom::Start(fmt.offset)).ok()?;
    file.read_exact(&mut head[20..]).ok()?;
    let cut = fmt.offset + u64::from(fmt.size) + u64::from(fmt.size & 1) - 36;
    let len = file.metadata().ok()?.len().saturating_sub(cut);
    // PCM or float; the format tag leads the 16 bytes copied.
    matches!(head[20..22], [1 | 3, 0]).then_some((head, cut, len))
}

#[cfg(test)]
#[path = "fmt_trim_tests.rs"]
mod tests;

impl Read for Trimmed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let n = if self.pos < 36 {
            (&self.head[self.pos as usize..]).read(buf)?
        } else {
            let at = self.pos.saturating_add(self.cut);
            self.file.seek(SeekFrom::Start(at))?;
            self.file.read(buf)?
        };
        self.pos = self.pos.saturating_add(n as u64);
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
