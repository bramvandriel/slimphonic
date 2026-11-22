use crate::cli::Args;
use crate::encode::Codec;
use crate::mda::*;
use crate::set::{entries, Kind};
use piano_core::manifest::Manifest;
use test_tmp::TestDir;

/// Six keygroups of two roots (60 and 67); group 4 is a ghost of group 3. Each group's samples
/// are a sine of its own frequency.
const GROUPS: &[(usize, usize, usize)] = &[
    (0, 80, 30),
    (80, 150, 30),
    (150, 230, 40),
    (230, 300, 30),
    (230, 300, 30),
    (300, 400, 40),
];

fn array() -> Vec<i16> {
    let mut v = Vec::new();
    for &(pos, end, _) in GROUPS {
        if pos == v.len() {
            let hz = 400.0 + 37.0 * v.len() as f32;
            v.extend((0..end - pos).map(|i| {
                (12_000.0 * (std::f32::consts::TAU * hz * i as f32 / 32_000.0).sin()) as i16
            }));
        }
    }
    v
}

fn header(values: &[i16]) -> String {
    let list: Vec<String> = values.iter().map(i16::to_string).collect();
    format!("short epianoData[] = {{\n{},\n}};\n", list.join(","))
}

fn table_json(sha: &str, groups: &[(usize, usize, usize)]) -> String {
    let groups: Vec<String> = groups
        .iter()
        .map(|(p, e, l)| format!(r#"{{"pos":{p},"end":{e},"loop_len":{l}}}"#))
        .collect();
    format!(
        r#"{{"header":"mdaEPianoData.h","header_sha256":"{sha}","upstream_commit":"abc123",
        "switches":[48,80],"keys":[{{"root":60,"high":65}},{{"root":67,"high":127}}],
        "groups":[{}]}}"#,
        groups.join(",")
    )
}

/// A source folder holding `text` as the header, and the table pinning that text's sha256.
fn source(dir: &TestDir, text: &str, groups: &[(usize, usize, usize)]) -> (Args, Table) {
    let src = dir.join("mdaEPiano");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("mdaEPianoData.h"), text).unwrap();
    let sha = sha256_hex(text.as_bytes());
    let table = serde_json::from_str(&table_json(&sha, groups)).unwrap();
    let args = Args {
        source: src,
        out: dir.join("out"),
        layers: None,
        length: None,
        codec: Codec::Wav,
        root_step: None,
        borrow_noises: None,
        noise_source: None,
        allow_in_repo: false,
    };
    (args, table)
}

fn built(dir: &TestDir) -> Manifest {
    let (args, table) = source(dir, &header(&array()), GROUPS);
    build(&args, "electric".into(), &table).unwrap().0
}

#[test]
fn a_header_parses_to_its_samples_and_a_table_to_roots_layers_and_loops() {
    let values = array();
    assert_eq!(parse_header(&header(&values)).unwrap(), values);
    let dir = TestDir::new("mda_build");
    let m = built(&dir);
    assert_eq!(m.kind, piano_core::manifest::SetKind::Electric);
    assert_eq!(m.roots.iter().map(|r| r.midi).collect::<Vec<_>>(), [60, 67]);
    assert!(m.roots.iter().all(|r| r.samples.len() == 3));
    let pre = u64::from(m.pre_roll_frames);
    let s = &m.roots[0].samples[2];
    let lp = s.loop_points.unwrap();
    assert_eq!((s.frames, lp.start, lp.end), (pre + 80, pre + 40, pre + 80));
    assert!(lp.seam_mismatch.is_finite());
    assert_eq!(
        m.layers
            .iter()
            .map(|l| l.velocity_centre)
            .collect::<Vec<_>>(),
        [25, 65, 104]
    );
}

#[test]
fn a_ghost_keygroup_shares_its_originals_file() {
    let dir = TestDir::new("mda_ghost");
    let m = built(&dir);
    let top = &m.roots[1].samples;
    assert_eq!(top[0].file, top[1].file);
    assert_ne!(top[0].file, top[2].file);
    let files = std::fs::read_dir(dir.join("out")).unwrap().count();
    assert_eq!(files, 5 + 1, "five distinct samples and the manifest");
}

#[test]
fn mdas_decay_is_one_time_constant_at_its_default_setting() {
    let dir = TestDir::new("mda_decay");
    let d = built(&dir).roots[0].samples[0].decay.unwrap();
    // exp(1 - 0.03 * 60 + 2 * 0.5) at key 60.
    assert_eq!(
        (d.a, d.tau1_secs, d.tau2_secs),
        (1.0, d.tau1_secs, d.tau1_secs)
    );
    assert!((d.tau1_secs - 0.2f32.exp()).abs() < 1e-4, "{d:?}");
}

#[test]
fn the_real_table_maps_33_keygroups_to_11_roots_of_3_layers_with_the_two_ghosts_shared() {
    let entry = entries()
        .unwrap()
        .into_iter()
        .find(|e| e.kind == Kind::Mda)
        .unwrap();
    let t = entry.mda.unwrap();
    assert_eq!((t.keys.len(), t.groups.len()), (11, 33));
    t.check(422_408).unwrap();
    let ghosts: Vec<usize> = (0..33).filter(|&i| t.original_of(i) != i).collect();
    assert_eq!(ghosts, [28, 31]);
    assert_eq!((t.original_of(28), t.original_of(31)), (27, 30));
    let roots: Vec<u8> = t.keys.iter().map(|k| k.root).collect();
    assert_eq!(roots, [36, 43, 48, 55, 60, 67, 72, 79, 84, 91, 96]);
}

#[test]
fn a_header_with_another_sha256_is_refused_naming_it() {
    let dir = TestDir::new("mda_sha");
    let (args, table) = source(&dir, &header(&array()), GROUPS);
    std::fs::write(args.source.join("mdaEPianoData.h"), header(&[1, 2, 3])).unwrap();
    let err = build(&args, "electric".into(), &table).unwrap_err();
    assert!(err.contains("sha256") && err.contains("abc123"), "{err}");
}

#[test]
fn a_truncated_array_is_refused_naming_it() {
    let dir = TestDir::new("mda_truncated");
    let text = header(&array());
    let cut = &text[..text.len() / 2];
    let (args, table) = source(&dir, cut, GROUPS);
    let err = build(&args, "electric".into(), &table).unwrap_err();
    assert!(err.contains("truncated"), "{err}");
}

#[test]
fn a_keygroup_pointing_past_the_array_is_refused_naming_it() {
    let dir = TestDir::new("mda_past");
    let mut groups = GROUPS.to_vec();
    groups[5] = (300, 500, 40);
    let (args, table) = source(&dir, &header(&array()), &groups);
    let err = build(&args, "electric".into(), &table).unwrap_err();
    assert!(err.contains("keygroup 5") && err.contains("past"), "{err}");
}

#[test]
fn the_built_manifest_validates_and_names_32_khz_mono() {
    let dir = TestDir::new("mda_manifest");
    built(&dir);
    let m = Manifest::read(&dir.join("out/manifest.json")).unwrap();
    assert_eq!((m.sample_rate, m.channels), (32_000, 1));
}

#[test]
fn layers_and_length_on_the_electric_source_are_refused_with_the_reason() {
    let dir = TestDir::new("mda_refuse");
    let (mut args, table) = source(&dir, &header(&array()), GROUPS);
    args.layers = Some(4);
    let err = build(&args, "electric".into(), &table).unwrap_err();
    assert!(err.contains("--layers") && err.contains("fixes"), "{err}");
    args.layers = None;
    args.length = Some(crate::cut::Length::Long);
    let err = build(&args, "electric".into(), &table).unwrap_err();
    assert!(
        err.contains("--length") && err.contains("own length"),
        "{err}"
    );
}

#[test]
fn an_electric_set_can_borrow_a_grands_noises_six_decibels_lower() {
    let dir = TestDir::new("piano_mda_borrow");
    let grand = crate::noises_tests::grand_with_noises(&dir);
    let (mut args, table) = source(&dir, &header(&array()), GROUPS);
    args.borrow_noises = Some(grand.clone());
    let m = build(&args, "electric".into(), &table).unwrap().0;
    let n = m.noises.expect("the borrowed noises");
    assert!((n.release[0].sample.gain - 0.01 * 0.501_187).abs() < 1e-6);
    assert_eq!(n.release[0].sample.file, "n_rel021.ogg");
    assert!(args.out.join("n_rel021.ogg").exists());
    assert_eq!(
        Manifest::read(&args.out.join("manifest.json"))
            .unwrap()
            .noises
            .unwrap()
            .sample_rate,
        48_000
    );
}

#[test]
fn an_electric_set_without_borrowed_noises_has_none() {
    let dir = TestDir::new("piano_mda_no_noises");
    assert!(built(&dir).noises.is_none());
}
