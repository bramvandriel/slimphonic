//! Test-only (also the `fixture` feature, for the tests of the crates that load `.sf2`
//! files): builds a small SoundFont from its parts.

pub const KEYS: u16 = 43;
pub const VELS: u16 = 44;
pub const INSTRUMENT: u16 = 41;
pub const SAMPLE: u16 = 53;

/// A zone's generators and modulators.
#[derive(Clone, Default)]
pub struct Bag(pub Vec<(u16, u16)>, pub Vec<[u16; 5]>);

pub fn bag(gens: &[(u16, i32)]) -> Bag {
    Bag(gens.iter().map(|&(g, v)| (g, v as u16)).collect(), vec![])
}

pub const fn range(lo: u8, hi: u8) -> i32 {
    u16::from_le_bytes([lo, hi]) as i32
}

/// The file every test builds, from its parts.
pub struct Font {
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
pub fn font() -> Font {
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
