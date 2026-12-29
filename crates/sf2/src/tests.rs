use super::*;
use test_tmp::TestDir;

pub(crate) const KEYS: u16 = 43;
pub(crate) const VELS: u16 = 44;
pub(crate) const INSTRUMENT: u16 = 41;
pub(crate) const SAMPLE: u16 = 53;

/// A zone's generators and modulators.
#[derive(Clone, Default)]
pub(crate) struct Bag(pub Vec<(u16, u16)>, pub Vec<[u16; 5]>);

pub(crate) fn bag(gens: &[(u16, i32)]) -> Bag {
    Bag(gens.iter().map(|&(g, v)| (g, v as u16)).collect(), vec![])
}

pub(crate) const fn range(lo: u8, hi: u8) -> i32 {
    u16::from_le_bytes([lo, hi]) as i32
}

/// The file every test builds, from its parts.
pub(crate) struct Font {
    /// Name, bank, program, zones; in file order.
    pub presets: Vec<(&'static str, u16, u16, Vec<Bag>)>,
    pub instruments: Vec<Vec<Bag>>,
    /// Frames, type, link; each 100 frames of its own number, looped 10..90.
    pub samples: Vec<(u32, u16, u16)>,
    pub version: u16,
}

fn chunk(id: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = [id, &(data.len() as u32).to_le_bytes(), data].concat();
    out.resize(out.len() + data.len() % 2, 0);
    out
}

fn list(kind: &[u8], chunks: &[Vec<u8>]) -> Vec<u8> {
    chunk(b"LIST", &[kind.to_vec(), chunks.concat()].concat())
}

fn name(n: &str) -> [u8; 20] {
    let mut out = [0; 20];
    out[..n.len()].copy_from_slice(n.as_bytes());
    out
}

fn words(w: &[u16]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The `bag`, `mod` and `gen` tables of `owners`, and each owner's first bag.
fn tables(owners: &[&Vec<Bag>]) -> (Vec<u16>, [Vec<u8>; 3]) {
    let (mut firsts, mut bags, mut mods, mut gens) = (vec![], vec![], vec![], vec![]);
    for zones in owners {
        firsts.push((bags.len() / 4) as u16);
        for Bag(g, m) in zones.iter() {
            bags.extend(words(&[(gens.len() / 4) as u16, (mods.len() / 10) as u16]));
            g.iter().for_each(|&(o, a)| gens.extend(words(&[o, a])));
            m.iter().for_each(|m| mods.extend(words(m)));
        }
    }
    firsts.push((bags.len() / 4) as u16);
    bags.extend(words(&[(gens.len() / 4) as u16, (mods.len() / 10) as u16]));
    mods.extend([0; 10]);
    gens.extend([0; 4]);
    (firsts, [bags, mods, gens])
}

impl Font {
    pub fn bytes(&self) -> Vec<u8> {
        let owners: Vec<_> = self.presets.iter().map(|p| &p.3).collect();
        let (pfirst, [pbag, pmod, pgen]) = tables(&owners);
        let (ifirst, [ibag, imod, igen]) = tables(&self.instruments.iter().collect::<Vec<_>>());
        let mut phdr = vec![];
        for (i, &first) in pfirst.iter().enumerate() {
            let (n, bank, program) = self
                .presets
                .get(i)
                .map_or(("EOP", 0, 0), |p| (p.0, p.1, p.2));
            phdr.extend(name(n));
            phdr.extend(words(&[program, bank, first]));
            phdr.extend([0; 12]);
        }
        let inst: Vec<u8> = ifirst
            .iter()
            .flat_map(|&first| [name("i").to_vec(), words(&[first])].concat())
            .collect();
        let (mut shdr, mut smpl) = (vec![], vec![]);
        for (i, &(frames, kind, link)) in self.samples.iter().enumerate() {
            let start = (smpl.len() / 2) as u32;
            smpl.extend((0..frames).flat_map(|_| (i as i16).to_le_bytes()));
            shdr.extend(name("s"));
            for v in [start, start + frames, start + 10, start + 90, 22_050] {
                shdr.extend(v.to_le_bytes());
            }
            shdr.extend([64, (-3i8) as u8]);
            shdr.extend(words(&[link, kind]));
        }
        shdr.extend([0; 46]);
        let info = [
            chunk(b"ifil", &words(&[self.version, 4])),
            chunk(b"INAM", b"Two\0"),
            chunk(b"IENG", b"Ren\xe9\0"),
            chunk(b"ICOP", b"CC0\0"),
            chunk(b"ICMT", b"hi\0"),
        ];
        let pdta = [
            (b"phdr", phdr),
            (b"pbag", pbag),
            (b"pmod", pmod),
            (b"pgen", pgen),
            (b"inst", inst),
            (b"ibag", ibag),
            (b"imod", imod),
            (b"igen", igen),
            (b"shdr", shdr),
        ]
        .map(|(id, data)| chunk(id, &data));
        let body = [
            b"sfbk".to_vec(),
            list(b"INFO", &info),
            list(b"sdta", &[chunk(b"smpl", &smpl), chunk(b"sm24", &[0; 4])]),
            list(b"pdta", &pdta),
        ]
        .concat();
        chunk(b"RIFF", &body)
    }
}

/// Two presets; "Keys" has a global zone at both levels, a split and a layer.
fn font() -> Font {
    let global = |gens| bag(gens);
    Font {
        presets: vec![
            ("Drums", 128, 0, vec![bag(&[(INSTRUMENT, 1)])]),
            (
                "Keys",
                0,
                5,
                vec![
                    global(&[(17, 100), (48, 30), (54, 1)]),
                    bag(&[(KEYS, range(0, 72)), (48, 50), (INSTRUMENT, 0)]),
                    bag(&[
                        (KEYS, range(70, 127)),
                        (VELS, range(0, 99)),
                        (INSTRUMENT, 1),
                    ]),
                ],
            ),
        ],
        instruments: vec![
            vec![
                global(&[(48, 100), (34, -600), (54, 1)]),
                bag(&[(KEYS, range(0, 59)), (SAMPLE, 0)]),
                bag(&[(KEYS, range(60, 127)), (34, 1200), (SAMPLE, 1)]),
                bag(&[(KEYS, range(60, 127)), (VELS, range(64, 127)), (SAMPLE, 2)]),
            ],
            vec![bag(&[(SAMPLE, 3)])],
        ],
        samples: vec![(100, 4, 1), (100, 2, 0), (100, 1, 0), (100, 1, 0)],
        version: 2,
    }
}

pub(crate) fn open(dir: &TestDir, bytes: &[u8]) -> Result<Sf2, String> {
    Sf2::open(&dir.file("f.sf2", bytes))
}

#[test]
fn a_preset_is_every_pair_of_zones_with_the_instrument_absolute_and_the_preset_added() {
    let dir = TestDir::new("sf2");
    let sf2 = open(&dir, &font().bytes()).unwrap();
    let names: Vec<_> = sf2
        .presets()
        .iter()
        .map(|p| (p.name.as_str(), p.bank, p.program))
        .collect();
    assert_eq!(names, [("Keys", 0, 5), ("Drums", 128, 0)]);
    let info = Info {
        name: "Two".into(),
        author: "Ren\u{e9}".into(),
        copyright: "CC0".into(),
        comment: "hi".into(),
        ignored_24bit: true,
    };
    assert_eq!(sf2.info(), &info);
    let s = &sf2.samples()[0];
    assert_eq!(
        (s.rate, s.original_key, s.correction, s.loop_frames),
        (22_050, 64, -3, (10, 90))
    );

    let preset = sf2.preset(0).unwrap();
    // Sample, keys, velocities, attenuation, attack, pan, sample modes.
    let found: Vec<_> = preset
        .zones
        .iter()
        .map(|z| {
            let gens = [
                generator::ATTENUATION,
                generator::VOLUME_ENV + 1,
                generator::PAN,
                generator::SAMPLE_MODES,
            ];
            (z.sample, z.keys, z.velocities, gens.map(|g| z.values[g]))
        })
        .collect();
    assert_eq!(
        found,
        [
            (0, (0, 59), (0, 127), [150, -600, 100, 1]),
            (1, (60, 72), (0, 127), [150, 1200, 100, 1]),
            (2, (60, 72), (64, 127), [150, -600, 100, 1]),
            (3, (70, 127), (0, 99), [30, -12_000, 100, 0]),
        ]
    );
    let defaults = &preset.zones[3].values;
    assert_eq!(defaults[generator::FILTER_CUTOFF], 13_500);
    assert_eq!(defaults[generator::SCALE_TUNING], 100);
    assert_eq!(defaults[generator::ROOT_KEY], -1);
}

#[test]
fn instrument_modulators_replace_equal_defaults_and_preset_ones_add() {
    // Source, destination, amount, amount source; linear.
    let m = |src, dest, amount: i16, by| [src, dest, amount as u16, by, 0];
    let mut f = font();
    f.instruments[1][0].1 = vec![
        m(0x0502, 48, 7, 0),  // replaces velocity to attenuation
        m(0x0502, 17, 11, 0), // another destination: added
        m(0x0081, 6, 1, 0),   // replaced by the next one
        m(0x0081, 6, 2, 0),
        m(0x020E, 52, 100, 0x0010), // replaces the pitch wheel's
        m(0x0102, 8, 0, 0x0D02),    // switches velocity to cutoff off
        m(0x0002, 0, 500, 0),       // to an address offset: handed over
    ];
    f.presets[0].3[0].1 = vec![m(0x0502, 48, 3, 0), m(0x0003, 8, -20, 0)];
    let dir = TestDir::new("sf2");
    let sf2 = open(&dir, &f.bytes()).unwrap();
    let mods = &sf2.preset(1).unwrap().zones[0].modulators;
    let found: Vec<_> = mods
        .iter()
        .map(|m| (m.source, m.dest, m.amount, m.amount_source))
        .collect();
    assert_eq!(
        found,
        [
            (0x0502, 48, 10, 0),
            (0x000D, 6, 50, 0),
            (0x0081, 6, 2, 0),
            (0x0587, 48, 960, 0),
            (0x028A, 17, 500, 0),
            (0x058B, 48, 960, 0),
            (0x00DB, 16, 200, 0),
            (0x00DD, 15, 200, 0),
            (0x020E, 52, 100, 0x0010),
            (0x0502, 17, 11, 0),
            (0x0102, 8, 0, 0x0D02),
            (0x0002, 0, 500, 0),
            (0x0003, 8, -20, 0),
        ]
    );
}

#[test]
fn a_preset_reads_only_its_own_sounds_with_their_offsets_and_loops() {
    let dir = TestDir::new("sf2");
    type Gens = &'static [(u16, i32)];
    // Sample 3's header loop, the zone's offsets, then start, end and loop.
    let cases: [(&str, (i32, i32), Gens, _); 5] = [
        (
            "moved",
            (10, 90),
            &[(0, 5), (1, -5), (2, 2), (3, -2)],
            (5, 95, Some((12, 88))),
        ),
        (
            "ends a frame past the sound",
            (10, 101),
            &[],
            (0, 100, Some((10, 100))),
        ),
        (
            "begins before the zone",
            (10, 90),
            &[(0, 20)],
            (20, 100, Some((10, 90))),
        ),
        (
            "begins before the sound",
            (-5, 90),
            &[(2, 8)],
            (0, 100, Some((3, 90))),
        ),
        ("nothing left", (50, 50), &[], (0, 100, None)),
    ];
    for (what, (from, to), offsets, expected) in cases {
        let mut f = font();
        f.instruments[1] = vec![bag(&[offsets, &[(SAMPLE, 3)]].concat())];
        let mut bytes = f.bytes();
        let header = bytes.windows(4).position(|w| w == b"shdr").unwrap() + 8 + 3 * 46;
        for (at, frame) in [(28, from), (32, to)] {
            bytes[header + at..][..4].copy_from_slice(&(300 + frame).to_le_bytes());
        }
        let mut sf2 = open(&dir, &bytes).unwrap();
        let preset = sf2.preset(1).unwrap();
        let z = &preset.zones[0];
        assert_eq!((z.start, z.end, z.loop_frames), expected, "{what}");
        assert_eq!((preset.zones.len(), z.sample, preset.skipped), (1, 3, 0));
        assert_eq!(sf2.read(z.sample).unwrap(), vec![3; 100]);
    }
}

#[test]
fn a_broken_table_is_an_error_of_the_file_or_of_the_preset_that_needs_it() {
    // What is broken, and what opening and preset 0 ("Keys") then say.
    type Break = fn(&mut Font);
    let cases: [(&str, Break); 6] = [
        ("instrument past the end", |f| {
            f.presets[1].3[1] = bag(&[(INSTRUMENT, 9)])
        }),
        ("sound past the end", |f| {
            f.instruments[0][1] = bag(&[(SAMPLE, 4)])
        }),
        ("too many modulators", |f| {
            f.instruments[1][0].1 = vec![[0x0002, 48, 1, 0, 0]; 2100]
        }),
        ("too many zones", |f| {
            f.instruments[1] = vec![bag(&[(SAMPLE, 3)]); 1000];
            f.presets[1].3 = vec![bag(&[(INSTRUMENT, 1)]); 65];
        }),
        ("too much work", |f| {
            // No pair overlaps, so no zone comes of the millions of them.
            f.instruments[1] = vec![bag(&[(KEYS, range(0, 1)), (SAMPLE, 3)]); 3000];
            f.presets[1].3 = vec![bag(&[(KEYS, range(5, 6)), (INSTRUMENT, 1)]); 1500];
        }),
        ("SF3", |f| f.version = 3),
    ];
    let dir = TestDir::new("sf2");
    for (what, broken) in cases {
        let mut f = font();
        broken(&mut f);
        match open(&dir, &f.bytes()) {
            Ok(sf2) => assert!(sf2.preset(0).is_err(), "{what}"),
            Err(e) => assert!(what == "SF3" && e.contains("SF3"), "{what}: {e}"),
        }
    }
    let mut f = font();
    f.samples[0].1 = 0x11; // a compressed sound under version 2
    assert!(open(&dir, &f.bytes()).unwrap_err().contains("SF3"));
}

#[test]
fn sounds_in_rom_or_outside_the_file_are_left_out_and_rates_are_bounded() {
    let dir = TestDir::new("sf2");
    let mut f = font();
    f.samples[2].1 = 0x8001; // in ROM
    let mut bytes = f.bytes();
    let shdr = bytes.windows(4).position(|w| w == b"shdr").unwrap() + 8;
    // Sample 3's end, past the sample data.
    bytes[shdr + 3 * 46 + 24..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes[shdr + 36..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes[shdr + 46 + 36..][..4].copy_from_slice(&0u32.to_le_bytes());
    let mut sf2 = open(&dir, &bytes).unwrap();
    let preset = sf2.preset(0).unwrap();
    let used: Vec<_> = preset.zones.iter().map(|z| z.sample).collect();
    assert_eq!((used, preset.skipped), (vec![0, 1], 2));
    assert!(sf2.read(2).is_err() && sf2.read(3).is_err() && sf2.read(99).is_err());
    let rates = [sf2.samples()[0].rate, sf2.samples()[1].rate];
    assert_eq!(rates, [384_000, 400]);
}

#[test]
fn a_cut_or_lying_file_is_an_error_or_a_smaller_answer() {
    let dir = TestDir::new("sf2");
    let good = font().bytes();
    let try_all = |bytes: &[u8]| {
        let Ok(mut sf2) = open(&dir, bytes) else {
            return;
        };
        for i in 0..=sf2.presets().len() {
            let _ = sf2.preset(i);
        }
        for i in 0..=sf2.samples().len() {
            let _ = sf2.read(i);
        }
    };
    for cut in (0..good.len()).step_by(good.len() / 100) {
        try_all(&good[..cut]);
    }
    // Every word of the tables in turn says something absurd: a size, an index
    // past the end, a bag that goes backward.
    let pdta = good.windows(4).position(|w| w == b"pdta").unwrap() - 8;
    for at in (pdta..good.len() - 2).step_by(2) {
        for lie in [[0xff, 0xff], [0, 0], [1, 0]] {
            let mut bytes = good.clone();
            bytes[at..at + 2].copy_from_slice(&lie);
            try_all(&bytes);
        }
    }
    // A table with more records than an index reaches.
    let mut f = font();
    f.presets[0].3[0].0 = vec![(48, 0); 70_000];
    assert!(open(&dir, &f.bytes()).unwrap_err().contains("pgen"));
}
