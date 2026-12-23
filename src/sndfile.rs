//! The system libsndfile, loaded with dlopen: the encoder behind Export's
//! FLAC, MP3 and Ogg Vorbis files (WAV is `wav_writer`'s). The only file
//! that names libsndfile. A machine without it (or with a build lacking
//! an encoder) loses those formats, never the app: every function here
//! reports why instead of failing.

use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type SfCount = i64;

/// `SF_INFO` from sndfile.h, field for field.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SfInfo {
    frames: SfCount,
    samplerate: c_int,
    channels: c_int,
    format: c_int,
    sections: c_int,
    seekable: c_int,
}

const SF_FORMAT_FLAC: c_int = 0x17_0000;
const SF_FORMAT_OGG: c_int = 0x20_0000;
const SF_FORMAT_MPEG: c_int = 0x23_0000;
const SF_FORMAT_PCM_16: c_int = 0x0002;
const SF_FORMAT_PCM_24: c_int = 0x0003;
const SF_FORMAT_VORBIS: c_int = 0x0060;
const SF_FORMAT_MPEG_LAYER_III: c_int = 0x0082;

const SFM_WRITE: c_int = 0x20;

const SFC_SET_COMPRESSION_LEVEL: c_int = 0x1301;
const SFC_SET_BITRATE_MODE: c_int = 0x1305;

const SF_BITRATE_MODE_CONSTANT: c_int = 0;
const SF_BITRATE_MODE_VARIABLE: c_int = 2;

const SF_STR_TITLE: c_int = 0x01;
const SF_STR_SOFTWARE: c_int = 0x03;
const SF_STR_ARTIST: c_int = 0x04;

/// Windows opens through `sf_wchar_open`: `sf_open` reads its path in the ANSI code page there.
#[cfg(not(windows))]
type PathChar = c_char;
#[cfg(windows)]
type PathChar = u16;

type SfOpen = unsafe extern "C" fn(*const PathChar, c_int, *mut SfInfo) -> *mut c_void;
type SfClose = unsafe extern "C" fn(*mut c_void) -> c_int;
type SfFormatCheck = unsafe extern "C" fn(*const SfInfo) -> c_int;
type SfCommand = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, c_int) -> c_int;
type SfSetString = unsafe extern "C" fn(*mut c_void, c_int, *const c_char) -> c_int;
type SfWritefFloat = unsafe extern "C" fn(*mut c_void, *const f32, SfCount) -> SfCount;
type SfWritefInt = unsafe extern "C" fn(*mut c_void, *const c_int, SfCount) -> SfCount;
type SfStrerror = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type SfVersionString = unsafe extern "C" fn() -> *const c_char;

/// What libsndfile encodes for Export, with the settings each one needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Flac16,
    Flac24,
    Mp3Cbr320,
    Mp3V0,
    Mp3V2,
    OggQ8,
    OggQ5,
}

impl Encoding {
    pub fn extension(self) -> &'static str {
        match self {
            Encoding::Flac16 | Encoding::Flac24 => "flac",
            Encoding::Mp3Cbr320 | Encoding::Mp3V0 | Encoding::Mp3V2 => "mp3",
            Encoding::OggQ8 | Encoding::OggQ5 => "ogg",
        }
    }

    /// Integer depth the caller quantises to itself (FLAC); `None` for the
    /// lossy encoders, which take float.
    pub fn integer_bits(self) -> Option<u32> {
        match self {
            Encoding::Flac16 => Some(16),
            Encoding::Flac24 => Some(24),
            _ => None,
        }
    }

    pub fn is_mp3(self) -> bool {
        self.extension() == "mp3"
    }

    fn format(self) -> c_int {
        match self {
            Encoding::Flac16 => SF_FORMAT_FLAC | SF_FORMAT_PCM_16,
            Encoding::Flac24 => SF_FORMAT_FLAC | SF_FORMAT_PCM_24,
            Encoding::Mp3Cbr320 | Encoding::Mp3V0 | Encoding::Mp3V2 => {
                SF_FORMAT_MPEG | SF_FORMAT_MPEG_LAYER_III
            }
            Encoding::OggQ8 | Encoding::OggQ5 => SF_FORMAT_OGG | SF_FORMAT_VORBIS,
        }
    }
}

/// The whole FFI surface, resolved once at load.
pub struct Sndfile {
    _lib: libloading::Library,
    open: SfOpen,
    close: SfClose,
    format_check: SfFormatCheck,
    command: SfCommand,
    set_string: SfSetString,
    writef_float: SfWritefFloat,
    writef_int: SfWritefInt,
    strerror: SfStrerror,
    version_string: SfVersionString,
}

/// The process-wide library, loaded on first use; the `Err` is the reason
/// it is missing.
pub fn library() -> &'static Result<Sndfile, String> {
    static LIB: OnceLock<Result<Sndfile, String>> = OnceLock::new();
    LIB.get_or_init(|| {
        let names =
            crate::platform::dylib::file_names(crate::platform::os::Os::CURRENT, "sndfile", 1);
        let exe = cfg!(windows).then(crate::platform::process::own_executable);
        let exe = exe.and_then(Result::ok);
        Sndfile::load(&candidates(exe.as_deref().and_then(Path::parent), &names))
    })
}

/// Where the library may be, in order: beside the executable (`None` where that is no
/// custom), then wherever the system's own search finds the bare name.
fn candidates(exe_dir: Option<&Path>, names: &[String]) -> Vec<PathBuf> {
    let beside = exe_dir
        .into_iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)));
    beside.chain(names.iter().map(PathBuf::from)).collect()
}

/// `path` as `SfOpen` takes it, NUL-terminated.
#[cfg(not(windows))]
fn c_path(path: &Path) -> Result<CString, String> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| "the file name contains a NUL".to_string())
}

#[cfg(windows)]
fn c_path(path: &Path) -> Result<Vec<u16>, String> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err("the file name contains a NUL".to_string());
    }
    wide.push(0);
    Ok(wide)
}

/// Whether `encoding` can be written at `rate` and `channels`, and if not,
/// why. Takes the load result so a test can hand it a failed one.
pub fn availability(
    lib: &Result<Sndfile, String>,
    encoding: Encoding,
    rate: u32,
    channels: u16,
) -> Result<(), String> {
    let sf = lib
        .as_ref()
        .map_err(|e| format!("libsndfile is not installed ({e})"))?;
    if encoding.is_mp3() && !sf.has_mp3() {
        return Err(format!(
            "libsndfile {} cannot write MP3 (needs 1.1)",
            sf.version()
        ));
    }
    if sf.format_ok(encoding.format(), rate, channels) {
        Ok(())
    } else {
        Err(format!(
            "libsndfile {} cannot write {} at {rate} Hz",
            sf.version(),
            encoding.extension().to_uppercase()
        ))
    }
}

impl Sndfile {
    /// The first of `names` that opens is the one used: when it lacks a function, that is the
    /// reason given, not a later name's "not found".
    pub fn load(names: &[PathBuf]) -> Result<Self, String> {
        let mut lib = Err("no library name for this system".to_string());
        for name in names {
            // SAFETY: libsndfile has no load-time side effects beyond its deps'.
            lib = unsafe { libloading::Library::new(name) }.map_err(|e| {
                // On Windows the error itself names only the call; the system's text is its source.
                match std::error::Error::source(&e) {
                    Some(why) => format!("{}: {why}", name.display()),
                    None => e.to_string(),
                }
            });
            if lib.is_ok() {
                break;
            }
        }
        let lib = lib?;
        macro_rules! sym {
            ($n:literal) => {
                // SAFETY: the declared type is the documented C signature.
                *unsafe { lib.get(concat!($n, "\0").as_bytes()) }
                    .map_err(|e| format!("{}: {e}", $n))?
            };
        }
        Ok(Self {
            #[cfg(not(windows))]
            open: sym!("sf_open"),
            #[cfg(windows)]
            open: sym!("sf_wchar_open"),
            close: sym!("sf_close"),
            format_check: sym!("sf_format_check"),
            command: sym!("sf_command"),
            set_string: sym!("sf_set_string"),
            writef_float: sym!("sf_writef_float"),
            writef_int: sym!("sf_writef_int"),
            strerror: sym!("sf_strerror"),
            version_string: sym!("sf_version_string"),
            _lib: lib,
        })
    }

    /// The library's own version number, such as `1.2.2`.
    pub fn version(&self) -> String {
        // SAFETY: returns a static NUL-terminated string.
        let full = unsafe { CStr::from_ptr((self.version_string)()) }.to_string_lossy();
        full.trim_start_matches("libsndfile-").to_string()
    }

    /// MP3 arrived in 1.1.0.
    fn has_mp3(&self) -> bool {
        let version = self.version();
        let mut parts = version
            .split(['.', '-'])
            .map(|p| p.parse::<u32>().unwrap_or(0));
        let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        (major, minor) >= (1, 1)
    }

    fn format_ok(&self, format: c_int, rate: u32, channels: u16) -> bool {
        let info = SfInfo {
            samplerate: rate as c_int,
            channels: channels as c_int,
            format,
            ..Default::default()
        };
        // SAFETY: `info` is a valid SF_INFO for the call.
        unsafe { (self.format_check)(&info) != 0 }
    }

    fn error_text(&self, handle: *mut c_void) -> String {
        // SAFETY: a null handle asks for the last global error.
        unsafe { CStr::from_ptr((self.strerror)(handle)) }
            .to_string_lossy()
            .into_owned()
    }

    /// Opens `path` for writing `encoding`. Tags are set here, before the
    /// first write (the encoders read them when the first frame arrives);
    /// the encoder settings go compression level first, then bitrate mode,
    /// which resets the level.
    pub fn create(
        &self,
        path: &Path,
        encoding: Encoding,
        rate: u32,
        channels: u16,
        tags: &Tags,
    ) -> Result<Writer<'_>, String> {
        let mut info = SfInfo {
            samplerate: rate as c_int,
            channels: channels as c_int,
            format: encoding.format(),
            ..Default::default()
        };
        let c_path = c_path(path)?;
        // SAFETY: valid path and SF_INFO.
        let handle = unsafe { (self.open)(c_path.as_ptr(), SFM_WRITE, &mut info) };
        if handle.is_null() {
            return Err(self.error_text(std::ptr::null_mut()));
        }
        let mut writer = Writer {
            sf: self,
            handle,
            channels: channels as usize,
        };
        let (level, mode) = match encoding {
            Encoding::Mp3Cbr320 => (Some(0.0), Some(SF_BITRATE_MODE_CONSTANT)),
            Encoding::Mp3V0 => (Some(0.0), Some(SF_BITRATE_MODE_VARIABLE)),
            Encoding::Mp3V2 => (Some(0.2), Some(SF_BITRATE_MODE_VARIABLE)),
            // Vorbis quality is 1 - level.
            Encoding::OggQ8 => (Some(0.2), None),
            Encoding::OggQ5 => (Some(0.5), None),
            Encoding::Flac16 | Encoding::Flac24 => (None, None),
        };
        if let Some(level) = level {
            writer.command(SFC_SET_COMPRESSION_LEVEL, level)?;
        }
        if let Some(mode) = mode {
            writer.command(SFC_SET_BITRATE_MODE, mode)?;
        }
        // A format without a comment field (or an empty value) just
        // refuses; the audio doesn't need the tag.
        for (kind, text) in [
            (SF_STR_TITLE, tags.title),
            (SF_STR_ARTIST, tags.artist),
            (SF_STR_SOFTWARE, tags.software),
        ] {
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                if let Ok(c) = CString::new(text.replace('\0', "")) {
                    // SAFETY: valid handle and string.
                    unsafe { (self.set_string)(handle, kind, c.as_ptr()) };
                }
            }
        }
        Ok(writer)
    }
}

/// Title, artist and writing software of a file.
#[derive(Clone, Copy, Default)]
pub struct Tags<'a> {
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub software: Option<&'a str>,
}

/// An encoder being written to. Dropping it without `finish` closes it
/// and leaves a file the caller deletes.
pub struct Writer<'a> {
    sf: &'a Sndfile,
    handle: *mut c_void,
    channels: usize,
}

impl Writer<'_> {
    fn command(&mut self, cmd: c_int, value: impl Into<CommandValue>) -> Result<(), String> {
        let ok = match value.into() {
            CommandValue::Double(mut v) => {
                // SAFETY: the data pointer and its size agree.
                unsafe {
                    (self.sf.command)(self.handle, cmd, &mut v as *mut c_double as *mut c_void, 8)
                }
            }
            CommandValue::Int(mut v) => {
                // SAFETY: as above.
                unsafe {
                    (self.sf.command)(self.handle, cmd, &mut v as *mut c_int as *mut c_void, 4)
                }
            }
        };
        // sf_command returns SF_TRUE (1) for success on these commands.
        if ok != 0 {
            Ok(())
        } else {
            Err(format!("libsndfile refused setting {cmd:#x}"))
        }
    }

    /// Interleaved floats (full scale 1.0), for the lossy encoders.
    pub fn write_float(&mut self, interleaved: &[f32]) -> Result<(), String> {
        let frames = (interleaved.len() / self.channels) as SfCount;
        // SAFETY: the slice holds `frames` whole frames.
        let n = unsafe { (self.sf.writef_float)(self.handle, interleaved.as_ptr(), frames) };
        self.check_written(n, frames)
    }

    /// Interleaved integers already shifted to the top of the i32 (FLAC).
    pub fn write_int_left_justified(&mut self, interleaved: &[i32]) -> Result<(), String> {
        let frames = (interleaved.len() / self.channels) as SfCount;
        // SAFETY: as in `write_float`.
        let n = unsafe { (self.sf.writef_int)(self.handle, interleaved.as_ptr(), frames) };
        self.check_written(n, frames)
    }

    /// A short count is the failure; `sf_strerror` alone can still say
    /// "No Error." after one.
    fn check_written(&self, written: SfCount, wanted: SfCount) -> Result<(), String> {
        if written == wanted {
            return Ok(());
        }
        let text = self.sf.error_text(self.handle);
        Err(format!(
            "encoder wrote {written} of {wanted} frames ({})",
            if text.contains("No Error") {
                "disk full or write refused"
            } else {
                text.as_str()
            }
        ))
    }

    /// Flushes the encoder and closes the file; the return value is the
    /// only place a failing final flush (the MP3 tail, a full disk) shows.
    pub fn finish(mut self) -> Result<(), String> {
        let handle = std::mem::replace(&mut self.handle, std::ptr::null_mut());
        // SAFETY: valid handle, closed exactly once.
        let code = unsafe { (self.sf.close)(handle) };
        if code == 0 {
            Ok(())
        } else {
            Err(format!("closing the file failed (libsndfile error {code})"))
        }
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: valid handle, not closed yet.
            unsafe { (self.sf.close)(self.handle) };
        }
    }
}

enum CommandValue {
    Double(c_double),
    Int(c_int),
}

impl From<f64> for CommandValue {
    fn from(v: f64) -> Self {
        CommandValue::Double(v)
    }
}

impl From<c_int> for CommandValue {
    fn from(v: c_int) -> Self {
        CommandValue::Int(v)
    }
}

/// libsndfile writes ID3v2 only for fields past ID3v1's 30 characters, so
/// an MP3 gets its tag from here: an ID3v2.3 block (TIT2, TPE1, TSSE) in
/// front of the audio, with any ID3v2 block libsndfile did write removed
/// so there is only one. The LAME info frame stays the first thing in the
/// audio data.
pub fn prepend_id3v2(path: &Path, tags: &Tags) -> std::io::Result<()> {
    use crate::platform::fs::{write_atomic_with, Durability};
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut tag = Vec::new();
    for (id, text) in [
        (b"TIT2", tags.title),
        (b"TPE1", tags.artist),
        (b"TSSE", tags.software),
    ] {
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            continue;
        };
        // Encoding 1: UTF-16 with a byte order mark, any text fits.
        let mut body = vec![1u8, 0xFF, 0xFE];
        for unit in text.replace('\0', "").encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        body.extend_from_slice(&[0, 0]);
        tag.extend_from_slice(id);
        tag.extend_from_slice(&(body.len() as u32).to_be_bytes());
        tag.extend_from_slice(&[0, 0]);
        tag.extend_from_slice(&body);
    }
    if tag.is_empty() {
        return Ok(());
    }
    let mut header = *b"ID3\x03\x00\x00\0\0\0\0";
    let size = tag.len() as u32;
    for (i, byte) in header[6..].iter_mut().enumerate() {
        *byte = ((size >> (7 * (3 - i))) & 0x7F) as u8;
    }

    let mut src = std::fs::File::open(path)?;
    let mut lead = [0u8; 10];
    let mut skip = 0u64;
    if src.read_exact(&mut lead).is_ok() && &lead[..3] == b"ID3" {
        let n = lead[6..10]
            .iter()
            .fold(0u64, |a, &b| (a << 7) | (b & 0x7F) as u64);
        skip = 10 + n;
    }
    src.seek(SeekFrom::Start(skip))?;
    write_atomic_with(path, Durability::Synced, |staged| {
        let mut out = std::io::BufWriter::new(std::fs::File::create(staged)?);
        out.write_all(&header)?;
        out.write_all(&tag)?;
        std::io::copy(&mut src, &mut out)?;
        out.flush()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_library_makes_every_encoding_unavailable_with_a_reason() {
        let lib = Sndfile::load(&["libsndfile-not-there.so.9".into()]);
        assert!(lib.is_err());
        for encoding in [Encoding::Flac24, Encoding::Mp3V0, Encoding::OggQ8] {
            let reason = availability(&lib, encoding, 48_000, 2).unwrap_err();
            assert!(reason.contains("not installed"), "{reason}");
        }
    }

    #[test]
    fn the_installed_library_offers_the_export_encodings() {
        let lib = library();
        if lib.is_err() {
            eprintln!("skipped: no libsndfile on this machine");
            return;
        }
        for encoding in [
            Encoding::Flac16,
            Encoding::Flac24,
            Encoding::Mp3Cbr320,
            Encoding::Mp3V0,
            Encoding::Mp3V2,
            Encoding::OggQ8,
            Encoding::OggQ5,
        ] {
            let ok = availability(lib, encoding, 48_000, 2);
            // A build without LAME or Vorbis is a valid machine; it says why.
            assert!(
                ok.is_ok() || ok.as_ref().unwrap_err().contains("cannot"),
                "{ok:?}"
            );
        }
    }

    #[test]
    fn the_library_is_looked_for_beside_the_executable_then_by_bare_name() {
        let found = candidates(Some(Path::new("app")), &["a".into(), "b".into()]);
        assert_eq!(found, ["app/a", "app/b", "a", "b"].map(PathBuf::from));
    }

    #[cfg(windows)]
    #[test]
    fn a_library_without_the_wide_open_is_refused_by_that_name() {
        let lib = Sndfile::load(&["kernel32.dll".into(), "not-there.dll".into()]);
        assert!(lib.is_err_and(|why| why.contains("sf_wchar_open")));
    }

    #[test]
    fn a_file_name_outside_the_ansi_code_page_is_written_as_named() {
        let Ok(sf) = library() else {
            eprintln!("skipped: no libsndfile on this machine");
            return;
        };
        let dir = test_tmp::TestDir::new("sndfile_wide_name");
        let path = dir.join("é漢.flac");
        let out = sf.create(&path, Encoding::Flac16, 48_000, 1, &Tags::default());
        let mut out = out.unwrap();
        out.write_int_left_justified(&[1 << 16; 480]).unwrap();
        out.finish().unwrap();
        assert!(std::fs::read(&path).unwrap().starts_with(b"fLaC"));
    }

    #[test]
    fn the_id3_block_replaces_one_libsndfile_wrote_and_keeps_the_audio() {
        let dir = std::env::temp_dir().join(format!("sndfile_id3_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp3");
        let mut bytes = b"ID3\x03\x00\x00\0\0\0\x05HELLO".to_vec();
        bytes.extend_from_slice(b"AUDIO");
        std::fs::write(&path, &bytes).unwrap();
        let tags = Tags {
            title: Some("T"),
            ..Default::default()
        };
        prepend_id3v2(&path, &tags).unwrap();
        let out = std::fs::read(&path).unwrap();
        assert_eq!(&out[..3], b"ID3");
        assert!(out.ends_with(b"AUDIO"));
        assert_eq!(out.windows(3).filter(|w| w == b"ID3").count(), 1);
        assert!(!out.windows(5).any(|w| w == b"HELLO"));
        std::fs::remove_dir_all(dir).ok();
    }
}
