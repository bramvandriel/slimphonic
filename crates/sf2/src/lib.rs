//! A SoundFont 2 file, read from the 2.04 specification: [`Sf2::open`] reads
//! its tables (never the sounds), [`Sf2::preset`] resolves one preset into
//! zones, [`Sf2::read`] fetches one sound. The file is untrusted.

#[cfg(any(test, feature = "fixture"))]
pub mod fixture;
mod regions;
mod resolve;

pub use regions::{regions, RegionSet};
pub use resolve::{generator, Modulator, Preset, Zone, MAX_ZONES};

use resolve::Level;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use wav_meta::riff::{chunks_between, Chunk};

/// Bags, generators and instruments are reached by 16-bit indices: a longer
/// table is nonsense, and not worth the memory.
const MAX_RECORDS: usize = 65_537;
/// The preset number that asks for a file's first preset; no bank and program make it.
pub const FIRST: u32 = u32::MAX;
/// The most of the tables a fingerprint reads; real ones are under a megabyte.
const MAX_TABLES: u64 = 64 << 20;

/// What the file says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub name: String,
    pub author: String,
    pub copyright: String,
    pub comment: String,
    /// The file carries 24-bit data (`sm24`), which is not used.
    pub ignored_24bit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetHeader {
    pub name: String,
    /// 128 is percussion.
    pub bank: u16,
    pub program: u16,
    /// Its zones in `pbag`, as the file says: checked when resolved.
    bags: (u16, u16),
}

impl PresetHeader {
    /// Bank and program as one number: what a saved state keeps to find the preset again.
    pub fn number(&self) -> u32 {
        u32::from(self.bank) << 16 | u32::from(self.program)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub name: String,
    /// Where it starts in the sample data, in frames.
    start: u32,
    /// Its length; 0 when it is in a sound card's ROM or outside the file.
    pub frames: u32,
    /// `(start, end)` from the sample's first frame, `end` not played, as the
    /// header says, so it may lie outside: [`Zone::loop_frames`] is the
    /// checked one.
    loop_frames: (i64, i64),
    pub rate: u32,
    pub original_key: u8,
    /// Cents to add on playback.
    pub correction: i8,
}

#[derive(Debug)]
pub struct Sf2 {
    file: File,
    /// Where the 16-bit sample data starts in the file.
    data: u64,
    /// Where the tables (`pdta`) lie, and their length.
    tables: (u64, u64),
    info: Info,
    presets: Vec<PresetHeader>,
    /// Each instrument's first bag, the terminal record included.
    inst: Vec<u16>,
    preset_level: Level,
    instrument_level: Level,
    samples: Vec<Sample>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Text up to its first NUL; a byte per character when it is not UTF-8.
fn text(bytes: &[u8]) -> String {
    let bytes = bytes.split(|&b| b == 0).next().unwrap_or_default();
    let s = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    s.trim().to_owned()
}

fn io(e: impl std::fmt::Display) -> String {
    format!("cannot be read: {e}")
}

/// At most `max` bytes of a chunk, whose size the walk cut to the file.
fn payload(file: &mut File, c: &Chunk, max: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0; (c.size as usize).min(max)];
    file.seek(SeekFrom::Start(c.offset)).map_err(io)?;
    file.read_exact(&mut out).map_err(io)?;
    Ok(out)
}

/// One `pdta` table of `record`-byte records.
fn table<T>(
    file: &mut File,
    chunks: &[Chunk],
    id: &[u8; 4],
    record: usize,
    parse: impl Fn(&[u8]) -> T,
) -> Result<Vec<T>, String> {
    let name = String::from_utf8_lossy(id);
    let c = chunks.iter().find(|c| &c.id == id);
    let c = c.ok_or_else(|| format!("is damaged: the {name} table is missing"))?;
    let size = c.size as usize;
    if size == 0 || !size.is_multiple_of(record) || size / record > MAX_RECORDS {
        return Err(format!("is damaged: the {name} table has a wrong size"));
    }
    Ok(payload(file, c, size)?
        .chunks_exact(record)
        .map(parse)
        .collect())
}

fn sample(b: &[u8], pool: u32) -> Sample {
    let [start, end, from, to, rate] = std::array::from_fn(|i| u32_at(b, 20 + i * 4));
    let in_file = end <= pool && u16_at(b, 44) & 0x8000 == 0;
    Sample {
        name: text(&b[..20]),
        start,
        frames: if in_file {
            end.saturating_sub(start)
        } else {
            0
        },
        loop_frames: (
            i64::from(from) - i64::from(start),
            i64::from(to) - i64::from(start),
        ),
        rate: rate.clamp(400, 384_000),
        original_key: if b[40] > 127 { 60 } else { b[40] },
        correction: b[41] as i8,
    }
}

const SF3: &str = "is an SF3 SoundFont: its Ogg Vorbis sounds are not supported";

impl Sf2 {
    pub fn open(path: &Path) -> Result<Sf2, String> {
        // Opening a FIFO would block.
        if !path.is_file() {
            return Err("is not a file".into());
        }
        let mut file = File::open(path).map_err(io)?;
        let len = file.seek(SeekFrom::End(0)).map_err(io)?;
        let mut head = [0; 12];
        file.seek(SeekFrom::Start(0)).map_err(io)?;
        if file.read_exact(&mut head).is_err() || &head[..4] != b"RIFF" || &head[8..] != b"sfbk" {
            return Err("is not a SoundFont".into());
        }

        // The three lists' own chunks.
        let (mut info_list, mut sdta, mut pdta) = (Vec::new(), Vec::new(), Vec::new());
        let mut tables = (0, 0);
        for c in chunks_between(&mut file, 12, len).map_err(io)?.list {
            if &c.id != b"LIST" || c.size < 4 {
                continue;
            }
            let mut kind = [0; 4];
            file.seek(SeekFrom::Start(c.offset)).map_err(io)?;
            file.read_exact(&mut kind).map_err(io)?;
            let end = c.offset + u64::from(c.size);
            let inner = chunks_between(&mut file, c.offset + 4, end).map_err(io)?;
            match &kind {
                b"INFO" => info_list = inner.list,
                b"sdta" => sdta = inner.list,
                b"pdta" => {
                    pdta = inner.list;
                    tables = (c.offset, u64::from(c.size));
                }
                _ => {}
            }
        }

        let mut info = Info {
            ignored_24bit: sdta.iter().any(|c| &c.id == b"sm24"),
            ..Info::default()
        };
        for c in &info_list {
            let bytes = payload(&mut file, c, 65_536)?;
            match &c.id {
                b"ifil" if bytes.starts_with(&[3, 0]) => return Err(SF3.into()),
                b"INAM" => info.name = text(&bytes),
                b"IENG" => info.author = text(&bytes),
                b"ICOP" => info.copyright = text(&bytes),
                b"ICMT" => info.comment = text(&bytes),
                _ => {}
            }
        }

        let smpl = sdta.iter().find(|c| &c.id == b"smpl");
        let (data, pool) = smpl.map_or((0, 0), |c| (c.offset, c.size / 2));

        let f = &mut file;
        let pair = |b: &[u8]| (u16_at(b, 0), u16_at(b, 2));
        let modulator = |b: &[u8]| Modulator::new(std::array::from_fn(|i| u16_at(b, i * 2)));
        let mut heads = table(f, &pdta, b"phdr", 38, |b| {
            (text(&b[..20]), u16_at(b, 20), u16_at(b, 22), u16_at(b, 24))
        })?;
        let mut presets = Vec::new();
        let mut next = heads.pop().map_or(0, |terminal| terminal.3);
        for (name, program, bank, bag) in heads.into_iter().rev() {
            // A preset with no zones is ignored; a backward one stays, to fail.
            if bag != next {
                presets.push(PresetHeader {
                    name,
                    bank,
                    program,
                    bags: (bag, next),
                });
            }
            next = bag;
        }
        // Stable after the reverse: of two with one number, the file's first leads.
        presets.reverse();
        presets.sort_by_key(|p| (p.bank, p.program));
        presets.dedup_by_key(|p| (p.bank, p.program));

        // Bit 4 of the type marks a compressed sound.
        let mut samples = table(f, &pdta, b"shdr", 46, |b| {
            (u16_at(b, 44) & 0x10 == 0).then(|| sample(b, pool))
        })?;
        samples.pop(); // the terminal record
        let samples = samples.into_iter().collect::<Option<_>>().ok_or(SF3)?;
        let mut level = |bags, gens, mods| -> Result<Level, String> {
            Ok(Level {
                bags: table(f, &pdta, bags, 4, pair)?,
                gens: table(f, &pdta, gens, 4, pair)?,
                mods: table(f, &pdta, mods, 10, modulator)?,
            })
        };
        Ok(Sf2 {
            info,
            data,
            tables,
            presets,
            preset_level: level(b"pbag", b"pgen", b"pmod")?,
            instrument_level: level(b"ibag", b"igen", b"imod")?,
            inst: table(&mut file, &pdta, b"inst", 22, |b| u16_at(b, 20))?,
            samples,
            file,
        })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// By bank, then program.
    pub fn presets(&self) -> &[PresetHeader] {
        &self.presets
    }

    /// The preset of [`PresetHeader::number`], or the first for [`FIRST`].
    pub fn find(&self, number: u32) -> Option<usize> {
        if number == FIRST {
            return (!self.presets.is_empty()).then_some(0);
        }
        self.presets.iter().position(|p| p.number() == number)
    }

    /// SHA-256, in hex, of the file's length and its tables: the presets, instruments and
    /// sound headers. The sounds themselves are not read, so no load pays for their size.
    pub fn fingerprint(&mut self) -> Result<String, String> {
        let len = self.file.metadata().map_err(io)?.len();
        let (at, size) = self.tables;
        let mut hash = Sha256::new();
        hash.update(len.to_le_bytes());
        self.file.seek(SeekFrom::Start(at)).map_err(io)?;
        let mut tables = (&self.file).take(size.min(MAX_TABLES));
        let mut part = vec![0; 1 << 16];
        loop {
            let n = tables.read(&mut part).map_err(io)?;
            if n == 0 {
                break;
            }
            hash.update(&part[..n]);
        }
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    /// What a list plays for the preset at `index`: the sound middle C starts at velocity
    /// 100, else that of the nearest key, and its rate.
    pub fn preview(&mut self, index: usize) -> Result<(Vec<i16>, u32), String> {
        let preset = self.preset(index)?;
        let zone = preset.zones.iter().min_by_key(|z| {
            let (lo, hi) = z.keys;
            let away = lo.saturating_sub(60).max(60_u8.saturating_sub(hi));
            let soft = !(z.velocities.0..=z.velocities.1).contains(&100);
            (soft, away)
        });
        let zone = zone.ok_or("it has no playable sound")?;
        let rate = self.samples.get(zone.sample).map_or(44_100, |s| s.rate);
        let mut frames = self.read(zone.sample)?;
        frames.truncate(zone.end as usize);
        frames.drain(..frames.len().min(zone.start as usize));
        Ok((frames, rate))
    }

    /// Every sound's header; [`Zone::sample`] indexes this.
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }

    /// The frames of one sound, and nothing else of the file.
    pub fn read(&mut self, sample: usize) -> Result<Vec<i16>, String> {
        let s = self.samples.get(sample).ok_or("has no such sound")?;
        if s.frames == 0 {
            return Err(format!("does not hold the sound \"{}\"", s.name));
        }
        let at = self.data + u64::from(s.start) * 2;
        let mut bytes = vec![0; s.frames as usize * 2];
        self.file.seek(SeekFrom::Start(at)).map_err(io)?;
        self.file.read_exact(&mut bytes).map_err(io)?;
        let pairs = bytes.as_chunks::<2>().0;
        Ok(pairs.iter().map(|&b| i16::from_le_bytes(b)).collect())
    }
}

#[cfg(test)]
mod regions_tests;
#[cfg(test)]
mod tests;
