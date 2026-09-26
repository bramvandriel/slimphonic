//! Write-all and read-exact over the host's `clap_ostream`/`clap_istream`,
//! which may move fewer bytes than asked per call.

use clap_abi::{ClapIStream, ClapOStream};
use std::ffi::c_void;

/// Writes every byte of `bytes`, looping over short writes. `false` if
/// the host reports an error or writes nothing.
///
/// # Safety
/// `stream` must be a valid host output stream for the duration of the
/// call.
pub unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

/// Fills all of `buf`, looping over short reads. `false` on an error or
/// end of stream before it is full.
///
/// # Safety
/// `stream` must be a valid host input stream for the duration of the
/// call.
pub unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

/// In-memory streams for this crate's tests, moving at most `chunk`
/// bytes per call so the loops above are exercised.
#[cfg(test)]
pub(crate) mod test_streams {
    use super::*;

    pub struct Sink {
        pub bytes: Vec<u8>,
        pub chunk: usize,
        /// Refuse every write once this many bytes are in.
        pub fail_after: Option<usize>,
    }

    pub struct Source {
        pub bytes: Vec<u8>,
        pub pos: usize,
        pub chunk: usize,
    }

    unsafe extern "C" fn write(stream: *const ClapOStream, buf: *const c_void, size: u64) -> i64 {
        let sink = &mut *((*stream).ctx as *mut Sink);
        if sink
            .fail_after
            .is_some_and(|limit| sink.bytes.len() >= limit)
        {
            return -1;
        }
        let n = (size as usize).min(sink.chunk);
        sink.bytes
            .extend_from_slice(std::slice::from_raw_parts(buf as *const u8, n));
        n as i64
    }

    unsafe extern "C" fn read(stream: *const ClapIStream, buf: *mut c_void, size: u64) -> i64 {
        let src = &mut *((*stream).ctx as *mut Source);
        let n = (size as usize)
            .min(src.chunk)
            .min(src.bytes.len() - src.pos);
        std::ptr::copy_nonoverlapping(src.bytes[src.pos..].as_ptr(), buf as *mut u8, n);
        src.pos += n;
        n as i64
    }

    pub fn ostream(sink: &mut Sink) -> ClapOStream {
        ClapOStream {
            ctx: sink as *mut Sink as *mut c_void,
            write,
        }
    }

    pub fn istream(src: &mut Source) -> ClapIStream {
        ClapIStream {
            ctx: src as *mut Source as *mut c_void,
            read,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_streams::*;
    use super::*;

    #[test]
    fn write_all_loops_over_short_writes() {
        let mut sink = Sink {
            bytes: Vec::new(),
            chunk: 3,
            fail_after: None,
        };
        let os = ostream(&mut sink);
        let data: Vec<u8> = (0..20).collect();
        assert!(unsafe { stream_write_all(&os, &data) });
        assert_eq!(sink.bytes, data);
    }

    #[test]
    fn write_all_reports_a_failing_stream() {
        let mut sink = Sink {
            bytes: Vec::new(),
            chunk: 4,
            fail_after: Some(8),
        };
        let os = ostream(&mut sink);
        assert!(!unsafe { stream_write_all(&os, &[0u8; 20]) });
        assert_eq!(sink.bytes.len(), 8);
    }

    #[test]
    fn read_exact_loops_and_fails_at_end_of_stream() {
        let mut src = Source {
            bytes: (0..10).collect(),
            pos: 0,
            chunk: 3,
        };
        let is = istream(&mut src);
        let mut buf = [0u8; 7];
        assert!(unsafe { stream_read_exact(&is, &mut buf) });
        assert_eq!(buf, [0, 1, 2, 3, 4, 5, 6]);
        let mut rest = [0u8; 4];
        assert!(
            !unsafe { stream_read_exact(&is, &mut rest) },
            "only 3 bytes left"
        );
    }
}
