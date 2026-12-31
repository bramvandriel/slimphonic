use super::*;

/// Parses `text` and checks the writer's text parses back to the same
/// instrument, so every fixture below is also a round-trip case.
fn parsed(text: &str) -> SfzInstrument {
    let mut first = parse(text).unwrap();
    let mut again = parse(&write(&first)).unwrap();
    first.unsupported.clear();
    again.unsupported.clear();
    assert_eq!(again, first, "written text:\n{}", write(&first));
    parse(text).unwrap()
}

fn regions(text: &str) -> Vec<SfzRegion> {
    parsed(text).regions
}

/// A directory of its own under the temp dir, removed when dropped.
fn temp_dir(name: &str) -> test_tmp::TestDir {
    test_tmp::TestDir::new(&format!("sfz_{name}"))
}

#[test]
fn parses_a_single_plain_region() {
    let r = regions("<region> sample=kick.wav key=36");
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].sample, "kick.wav");
    assert_eq!(r[0].lokey, Some(36));
    assert_eq!(r[0].hikey, Some(36));
    assert_eq!(r[0].pitch_keycenter, Some(36));
    assert_eq!((r[0].lovel, r[0].hivel), (0, 127));
}

#[test]
fn group_opcodes_apply_to_every_region_under_it() {
    let r = regions(
        "<group> group=1 off_by=2
         <region> sample=hat_closed.wav key=42
         <region> sample=hat_closed2.wav key=42 lovel=64",
    );
    assert_eq!(r.len(), 2);
    for region in &r {
        assert_eq!((region.group, region.off_by), (1, 2));
    }
    assert_eq!(r[1].lovel, 64);
}

#[test]
fn a_region_opcode_overrides_the_group_default() {
    let r = regions("<group> volume=-3 <region> sample=a.wav key=36 volume=-6");
    assert_eq!(r[0].volume_db, -6.0);
}

#[test]
fn a_new_group_replaces_the_previous_ones_defaults() {
    let r = regions(
        "<group> group=1 <region> sample=a.wav key=36
         <group> group=2 <region> sample=b.wav key=38",
    );
    assert_eq!((r[0].group, r[1].group), (1, 2));
}

#[test]
fn global_master_and_group_stack_and_a_new_master_clears_the_group() {
    let r = regions(
        "<global> volume=-6
         <master> pan=50
         <group> seq_length=2
         <region> sample=a.wav key=36 seq_position=2
         <master> pan=-50
         <region> sample=b.wav key=38",
    );
    assert_eq!((r[0].volume_db, r[0].pan, r[0].seq_length), (-6.0, 50.0, 2));
    assert_eq!(
        (r[1].volume_db, r[1].pan, r[1].seq_length),
        (-6.0, -50.0, 1)
    );
}

#[test]
fn control_sets_the_sample_folder_and_the_key_offsets() {
    let r = regions(
        r"<control> default_path=Samples\Kick\ note_offset=1 octave_offset=-1
          <region> sample=hit.wav key=48",
    );
    assert_eq!(r[0].sample, "Samples/Kick/hit.wav");
    assert_eq!(r[0].lokey, Some(37));
}

#[test]
fn line_and_block_comments_are_stripped() {
    let r = regions(
        "<region> sample=a.wav key=36 // a comment, not an opcode
         // <region> sample=commented_out.wav key=99
         /* <region> sample=blocked.wav
            key=98 */ <region> sample=b.wav key=37",
    );
    let samples: Vec<_> = r.iter().map(|r| r.sample.as_str()).collect();
    assert_eq!(samples, ["a.wav", "b.wav"]);
}

#[test]
fn unsupported_opcodes_are_counted_by_their_numbered_name() {
    let i = parsed(
        "<region> sample=a.wav key=36 pitcheg_start=0.1 lfo1_count=3\n         <region> sample=b.wav key=37 lfo2_count=4",
    );
    assert_eq!(i.regions.len(), 2);
    assert_eq!(i.unsupported.get("pitcheg_start"), Some(&1));
    assert_eq!(i.unsupported.get("lfoN_count"), Some(&2));
}

#[test]
fn round_robin_random_and_trigger_are_read() {
    let r = regions(
        "<region> sample=a.wav key=36 seq_length=4 seq_position=3 lorand=0.25 hirand=0.5
         <region> sample=b.wav key=36 trigger=release_key",
    );
    assert_eq!((r[0].seq_length, r[0].seq_position), (4, 3));
    assert_eq!((r[0].lorand, r[0].hirand), (0.25, 0.5));
    assert_eq!(r[0].trigger, Trigger::Attack);
    assert_eq!(r[1].trigger, Trigger::ReleaseKey);
}

#[test]
fn controller_ranges_and_their_starting_values() {
    let i = parsed(
        "<control> set_cc4=100 set_hdcc7=0.5
         <region> sample=open.wav key=46 locc4=90 hicc4=127
         <region> sample=closed.wav key=46 hicc4=10",
    );
    assert_eq!(i.cc_default(4), 100);
    assert_eq!(i.cc_default(7), 64);
    assert_eq!(i.cc_default(1), 0);
    assert_eq!(
        i.regions[0].cc_ranges,
        [CcRange {
            cc: 4,
            lo: 90.0,
            hi: 127.0
        }]
    );
    assert_eq!(
        i.regions[1].cc_ranges,
        [CcRange {
            cc: 4,
            lo: 0.0,
            hi: 10.0
        }]
    );
}

#[test]
fn the_velocity_curve_follows_sfz() {
    let plain = SfzRegion::default();
    assert_eq!(plain.velocity_gain(127), 1.0);
    // Squared by default.
    assert!((plain.velocity_gain(64) - (64.0f32 / 127.0).powi(2)).abs() < 1e-6);
    let flat = regions("<region> sample=a.wav amp_veltrack=0").remove(0);
    assert_eq!(flat.velocity_gain(1), 1.0);
    let half = regions("<region> sample=a.wav amp_veltrack=50").remove(0);
    assert!((half.velocity_gain(0) - 0.5).abs() < 1e-6);
    // A point at 64 makes the curve linear on both sides of it.
    let curved = regions("<region> sample=a.wav amp_velcurve_64=1").remove(0);
    assert_eq!(curved.velocity_gain(64), 1.0);
    assert_eq!(curved.velocity_gain(100), 1.0);
    assert!((curved.velocity_gain(32) - 0.5).abs() < 1e-6);
}

#[test]
fn pitch_gain_offset_and_end() {
    let r = regions(
        "<region> sample=a.wav lokey=40 hikey=44 pitch_keycenter=42 tune=-20 transpose=1
          volume=-6 amplitude=50 offset=100 offset_random=20 end=999
         <region> sample=b.wav key=40 end=-1",
    );
    assert!(r[0].covers_key(44) && !r[0].covers_key(45));
    assert_eq!(r[0].cents_for_key(42), 80.0);
    assert_eq!(r[0].cents_for_key(44), 280.0);
    assert!((r[0].gain_db() - (-6.0 - 6.0206)).abs() < 1e-3);
    assert_eq!(
        (r[0].offset, r[0].offset_random, r[0].end),
        (100, 20, Some(999))
    );
    assert!(r[1].disabled);
}

#[test]
fn controller_modulations_evaluate_at_the_starting_values() {
    let i = parsed(
        "<control> set_cc30=127 set_cc31=0 set_cc41=64
         <curve> curve_index=7 v000=1 v127=0
         <global> group_volume=-3 master_amplitude=50
         <region> sample=close.wav key=36 amplitude_cc30=100 tune_oncc41=200 pan_oncc41=-50 width=0 width_oncc30=100
         <region> sample=room.wav key=36 amplitude_oncc31=100
         <region> sample=curved.wav key=36 volume_oncc31=-12 volume_curvecc31=7
         <region> sample=curve_only.wav key=36 amplitude_curvecc31=4",
    );
    let mods: Vec<StaticMods> = i.regions.iter().map(|r| i.static_mods(r)).collect();
    assert_eq!(mods[0].amplitude, 1.0);
    assert_eq!((i.regions[0].width, mods[0].width), (0.0, 100.0));
    assert!((mods[0].tune_cents - 200.0 * 64.0 / 127.0).abs() < 1e-3);
    assert!((mods[0].pan + 50.0 * 64.0 / 127.0).abs() < 1e-3);
    assert_eq!(
        mods[1].amplitude, 0.0,
        "a mic fader at 0 silences its region"
    );
    // The file's curve 7 is 1 at a controller value of 0.
    assert_eq!(mods[2].volume_db, -12.0);
    assert_eq!(
        mods[3].amplitude, 1.0,
        "a curve with no amount moves nothing"
    );
    assert!((i.regions[0].gain_db() - (-3.0 - 6.0206)).abs() < 1e-3);
}

#[test]
fn the_amplitude_envelope_with_its_controller_modulations() {
    let i = parsed(
        "<control> set_cc4=127
         <region> sample=a.wav key=42 ampeg_attack=0.01 ampeg_decay=0.5 ampeg_sustain=20
           ampeg_release=0.3 ampeg_decay_oncc4=1.5
         <region> sample=b.wav key=42",
    );
    let env = i.envelope(&i.regions[0]).unwrap();
    assert_eq!(
        (env.attack, env.hold, env.sustain, env.release),
        (0.01, 0.0, 20.0, 0.3)
    );
    assert!((env.decay - 2.0).abs() < 1e-6);
    assert_eq!(
        i.envelope(&i.regions[1]),
        None,
        "no ampeg opcode, no envelope of its own"
    );
}

#[test]
fn a_start_delay_with_its_controller() {
    let i = parsed(
        "<control> set_cc20=127
         <region> sample=room.wav key=36 delay=0.01 delay_random=0.002 delay_cc20=0.02
           ampeg_delay=0.005",
    );
    let r = &i.regions[0];
    assert_eq!((r.delay, r.delay_random), (0.01, 0.002));
    assert!((i.static_mods(r).delay - 0.02).abs() < 1e-6);
    assert_eq!(i.envelope(r).unwrap().delay, 0.005);
}

#[test]
fn keyswitches_and_off_modes() {
    let r = regions(
        "<group> sw_default=24 sw_lokey=24 sw_hikey=25
         <region> sample=a.wav key=36 sw_last=24 off_mode=normal
         <region> sample=b.wav key=36 sw_last=25 off_mode=time off_time=0.1",
    );
    assert!(r[0].plays_at_start() && !r[1].plays_at_start());
    assert_eq!(r[0].off_mode, OffMode::Normal);
    assert_eq!((r[1].off_mode, r[1].off_time), (OffMode::Time, 0.1));
}

#[test]
fn envelope_shapes_fill_in_arias_defaults() {
    let i = parsed(
        "<region> sample=a.wav key=36 ampeg_decay=0.5 ampeg_decay_shape=4
         <region> sample=b.wav key=36 ampeg_decay=0.5",
    );
    let shaped = i.envelope(&i.regions[0]).unwrap();
    assert_eq!(shaped.shapes, Some([0.0, 4.0, DEFAULT_FALL_SHAPE]));
    assert_eq!(i.envelope(&i.regions[1]).unwrap().shapes, None);
    assert!(!i.unsupported.contains_key("ampeg_decay_shape"));
}

#[test]
fn filters_and_eq_bands_with_their_controller_modulations() {
    let i = parsed(
        "<control> set_cc20=127
         <region> sample=a.wav key=36 fil_type=hpf_2p cutoff=200 resonance=3 fil_veltrack=1200
           cutoff_cc20=1200 fil2_type=lpf_1p_sv cutoff2=8000 eq1_freq=100 eq1_bw=2 eq1_gain=-6
           eq2_gain_oncc20=4 fil_keytrack=100 fil_keycenter=c3",
    );
    let r = &i.regions[0];
    assert_eq!(r.filters[0].kind, FilterType::HighPass2);
    assert_eq!(
        (r.filters[0].cutoff, r.filters[0].resonance),
        (Some(200.0), 3.0)
    );
    assert_eq!(
        (
            r.filters[0].veltrack,
            r.filters[0].keytrack,
            r.filters[0].keycenter
        ),
        (1200.0, 100.0, 48)
    );
    assert_eq!(r.filters[1].kind, FilterType::LowPass1);
    assert_eq!(r.filters[1].cutoff, Some(8000.0));
    assert_eq!((r.eq[0].freq, r.eq[0].bw, r.eq[0].gain), (100.0, 2.0, -6.0));
    assert_eq!(r.eq[2].freq, 5000.0, "SFZ's default band frequencies");
    let mods = i.static_mods(r);
    assert_eq!(mods.cutoff_cents[0], 1200.0);
    assert_eq!(mods.eq_gain_db[1], 4.0);
    // The `_sv` type plays as the plain one, and says so.
    assert!(
        i.unsupported.keys().eq(["filN_type"]),
        "{:?}",
        i.unsupported
    );
}

#[test]
fn builtin_curves() {
    let i = SfzInstrument::default();
    assert_eq!(i.curve(0, 127), 1.0);
    assert_eq!(i.curve(1, 0), -1.0);
    assert_eq!(i.curve(2, 0), 1.0);
    assert_eq!(i.curve(4, 127), 1.0);
}

#[test]
fn labels_come_from_the_region_and_the_nearest_header() {
    let r = regions(
        "<global> global_label=Kit <group> group_label=Snare <region> sample=a.wav key=38
         <region> sample=b.wav key=38 region_label=Rim",
    );
    assert_eq!(r[0].group_label.as_deref(), Some("Snare"));
    assert_eq!(r[0].region_label, None);
    assert_eq!(r[1].region_label.as_deref(), Some("Rim"));
}

#[test]
fn note_names_resolve_to_the_same_midi_number_as_this_apps_own_convention() {
    // "C4 = middle C = 60" — see `piano_roll::note_name`'s own doc comment.
    assert_eq!(parse_key("c4"), Some(60));
    assert_eq!(parse_key("C4"), Some(60));
    assert_eq!(parse_key("C#4"), Some(61));
    assert_eq!(parse_key("Db4"), Some(61));
    assert_eq!(parse_key("C-1"), Some(0));
    assert_eq!(parse_key("60"), Some(60));
}

#[test]
fn sample_paths_with_spaces_are_kept_intact() {
    let r = regions("<region> sample=My Kick Drum.wav key=36 lovel=1");
    assert_eq!(r[0].sample, "My Kick Drum.wav");
    assert_eq!(r[0].lovel, 1);
    let r = regions("<region> sample=Full  G4.wav \t key=36");
    assert_eq!(
        (r[0].sample.as_str(), r[0].lokey),
        ("Full  G4.wav", Some(36))
    );
}

#[test]
fn empty_or_malformed_text_produces_no_regions_rather_than_failing() {
    assert!(regions("").is_empty());
    assert!(regions("this isn't sfz at all, just some prose").is_empty());
}

#[test]
fn defines_are_substituted_as_whole_names() {
    let r = regions(
        "#define $KICK_KEY 36
         #define $v5 20
         #define $v51h 90
         #define $SAMPLE_DIR samples/kick
         <region> sample=$SAMPLE_DIR/hit.wav key=$KICK_KEY lovel=$v5 hivel=$v51h amp_velcurve_$v51h=1",
    );
    assert_eq!(r[0].sample, "samples/kick/hit.wav");
    assert_eq!((r[0].lokey, r[0].hikey), (Some(36), Some(36)));
    assert_eq!((r[0].lovel, r[0].hivel), (20, 90));
    assert_eq!(r[0].amp_velcurve, [(90, 1.0)]);
    // The longest defined name that starts at the `$`.
    let r = regions(
        "#define $MIC top
         #define $ART ord
         #define $VEL1 soft
         #define $THE-ONE 40
         <region> sample=$MIC_$ART_$VEL1_eight$NONE.wav key=$THE-ONE",
    );
    assert_eq!(r[0].sample, "top_ord_soft_eight$NONE.wav");
    assert_eq!(r[0].lokey, Some(40));
}

#[test]
fn a_macro_redefined_partway_through_only_affects_lines_after_it() {
    // The Tchimera kit redefines `$SAMPLE_DIR` per drum-type file; an
    // earlier version let the first definition win everywhere, so most
    // pads silently failed to load.
    let r = regions(
        "#define $SAMPLE_DIR samples/kick
<region>
sample=$SAMPLE_DIR/kick_hit.wav
key=36

#define $SAMPLE_DIR samples/snare
<region>
sample=$SAMPLE_DIR/snare_hit.wav
key=38
",
    );
    assert_eq!(r[0].sample, "samples/kick/kick_hit.wav");
    assert_eq!(r[1].sample, "samples/snare/snare_hit.wav");
}

#[test]
fn include_pulls_in_another_files_own_content() {
    let dir = temp_dir("include");
    std::fs::write(dir.join("kick.sfz"), "<region> sample=kick.wav key=36").unwrap();
    std::fs::write(dir.join("main.sfz"), "#include \"kick.sfz\"").unwrap();
    let r = parse_file(&dir.join("main.sfz")).unwrap().regions;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].sample, "kick.wav");
}

#[test]
fn include_and_define_compose_the_way_the_real_tchimera_kit_uses_them() {
    let dir = temp_dir("compose");
    std::fs::create_dir_all(dir.join("sfz")).unwrap();
    std::fs::write(dir.join("keymap.sfz"), "#define $KICK_KEY 36").unwrap();
    std::fs::write(
        dir.join("sfz").join("kick_hit.sfz"),
        "<region>\nsample=$SAMPLE_DIR/hit.wav\nhivel=127",
    )
    .unwrap();
    std::fs::write(
        dir.join("kick.sfz"),
        "#include \"keymap.sfz\"\n#define $SAMPLE_DIR samples/kick\n<group>\nkey=$KICK_KEY\n#include \"sfz/kick_hit.sfz\"",
    )
    .unwrap();
    let r = parse_file(&dir.join("kick.sfz")).unwrap().regions;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].sample, "samples/kick/hit.wav");
    assert_eq!(
        r[0].lokey,
        Some(36),
        "the <group>'s key= applies to the included region"
    );
}

#[test]
fn a_directive_works_anywhere_in_a_line_and_not_in_a_comment() {
    let dir = temp_dir("inline_directives");
    dir.file("k.txt", "sample=$KEY.wav");
    dir.file(
        "a.sfz",
        "<region> #define $KEY 21 lokey=$KEY hikey=22 #include \"k.txt\"\n\
         <region>#include \"k.txt\" key=$KEY #define $KEY 30 lovel=2\n\
         #define $THE-FILE \"k.txt\"\n<region> #include $THE-FILE lovel=3\n\
         //<region> #include \"k.txt\"\n/*\n#define $KEY 40\n*/<region> sample=C#3 $KEY.wav\n",
    );
    let r = parse_file(&dir.join("a.sfz")).unwrap().regions;
    let got: Vec<_> = r.iter().map(|r| (r.sample.as_str(), r.lokey)).collect();
    assert_eq!(
        got,
        [
            ("21.wav", Some(21)),
            ("21.wav", Some(21)),
            ("30.wav", None),
            ("C#3 30.wav", None)
        ]
    );
    assert_eq!((r[0].hikey, r[1].lovel, r[2].lovel), (Some(22), 2, 3));
}

#[test]
fn a_value_is_the_number_it_starts_with() {
    let r = regions(
        "<region> sample=a.wav hikey=72offset=320 pan=50ampeg_hold=0.2 volume=-1.6.\n\
           note_polyphony=0 seq_length=2.0 amplitude=inf",
    );
    assert_eq!(
        (r[0].hikey, r[0].pan, r[0].volume_db),
        (Some(72), 50.0, -1.6)
    );
    assert_eq!(r[0].note_polyphony, Some(1));
    assert_eq!((r[0].seq_length, r[0].amplitude), (2, 100.0));
}

#[test]
fn parse_file_on_a_missing_top_level_file_reports_an_error() {
    assert!(parse_file(Path::new("/nonexistent/does/not/exist.sfz")).is_err());
}

#[test]
fn parse_file_tolerates_a_missing_nested_include_and_latin1_bytes() {
    let dir = temp_dir("missing_include");
    let mut text = b"#include \"does_not_exist.sfz\"\n// caf\xe9\n".to_vec();
    text.extend_from_slice(b"<region> sample=kick.wav key=36");
    std::fs::write(dir.join("main.sfz"), text).unwrap();
    let r = parse_file(&dir.join("main.sfz")).unwrap().regions;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].sample, "kick.wav");
}

#[test]
fn the_cc0_body_percussion_kit_parses_completely() {
    // sfzinstruments/body_percussion (CC0), its .sfz files only.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/body_percussion/Programs");
    let mut files = 0;
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sfz") {
            continue;
        }
        files += 1;
        let i = parse_file(&path).unwrap();
        assert!(!i.regions.is_empty(), "{}", path.display());
        for r in &i.regions {
            assert!(
                !r.sample.is_empty() && r.lokey.is_some(),
                "{}: {r:?}",
                path.display()
            );
        }
    }
    assert!(files > 0);
}

#[test]
fn an_include_of_a_device_or_fifo_is_refused_without_reading_it() {
    let dir = temp_dir("device");
    std::fs::write(
        dir.join("main.sfz"),
        "#include \"/dev/zero\"\n<region> sample=a.wav key=36",
    )
    .unwrap();
    let r = parse_file(&dir.join("main.sfz")).unwrap().regions;
    assert_eq!(r.len(), 1);
    assert!(parse_file(Path::new("/dev/zero")).is_err());

    // A FIFO nobody writes to would block an open forever.
    let fifo = dir.join("pipe.sfz");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if made.is_ok_and(|s| s.success()) {
        std::fs::write(
            dir.join("main.sfz"),
            "#include \"pipe.sfz\"\n<region> sample=a.wav key=36",
        )
        .unwrap();
        assert_eq!(parse_file(&dir.join("main.sfz")).unwrap().regions.len(), 1);
        assert!(parse_file(&fifo).is_err());
    }
}

#[test]
fn a_file_crafted_to_cost_time_or_memory_stops_at_a_budget() {
    // `$B{n}` is 8 << n bytes.
    let doubled = |steps: usize| -> String {
        let next = |i| format!("#define $B{} $B{i}$B{i}\n", i + 1);
        format!(
            "#define $B0 xxxxxxxx\n{}",
            (0..steps).map(next).collect::<String>()
        )
    };
    let long = "x".repeat(100_000);
    let regions = "<region> key=1\n".repeat(700);
    for (text, refused) in [
        (doubled(40), Some("expands past")),
        // One line naming a megabyte macro two hundred times.
        (doubled(17) + &"$B17 ".repeat(200), Some("expands past")),
        (
            format!("<group> group_label={long}\n{regions}"),
            Some("headers repeat"),
        ),
        (
            format!("<control> default_path={long}/\n{regions}"),
            Some("headers repeat"),
        ),
        // Empty includes, ten in each of eight levels.
        ("#include \"main.sfz\"\n".repeat(10), Some("expands past")),
        (
            "#include \"empty.sfz\"\n".repeat(100_000),
            Some("expands past"),
        ),
        // Curves past index 255 are dropped, not stored.
        (
            (0..1_000)
                .map(|i| format!("<curve> curve_index={i}\n"))
                .collect(),
            None,
        ),
        // Many comments and not one block: quick, not refused.
        ("//x\n".repeat(150_000), None),
    ] {
        let dir = temp_dir("crafted");
        dir.file("empty.sfz", "");
        let parsed = parse_file(&dir.file("main.sfz", &text));
        match refused {
            Some(why) => assert!(parsed.unwrap_err().contains(why), "{why}"),
            None => assert!(parsed.unwrap().curves.len() <= 256),
        }
    }
}

#[test]
fn a_macro_works_in_an_include_name_and_may_change_between_includes() {
    let dir = temp_dir("include_macro");
    lay_out(
        &dir,
        &[
            (
                "main.sfz",
                "#define $DIR inc\n#define $N a\n#include \"$DIR/$N.txt\"\n\
                 #define $N b\n#include \"$DIR/$N.txt\"\n<region> sample=$SET.wav",
            ),
            ("inc/a.txt", "<region> sample=a.wav"),
            ("inc/b.txt", "#define $SET late\n<region> sample=b.wav"),
        ],
    );
    let regions = parse_file(&dir.join("main.sfz")).unwrap().regions;
    let samples: Vec<_> = regions.iter().map(|r| r.sample.as_str()).collect();
    assert_eq!(samples, ["a.wav", "b.wav", "late.wav"]);
}

/// `files` (path below `dir`, text) written with their folders.
fn lay_out(dir: &test_tmp::TestDir, files: &[(&str, &str)]) {
    for (name, text) in files {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        dir.file(name, text);
    }
}

fn needs_of(path: std::path::PathBuf) -> Needs {
    needs(&path, None, &["wav"]).unwrap()
}

/// The files' paths below the instrument's top folder.
fn below(needs: &Needs, files: &[NeededFile]) -> Vec<String> {
    files
        .iter()
        .map(|f| f.path.strip_prefix(&needs.top).unwrap())
        .map(|p| p.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_named_sound_is_found_across_backslashes_case_and_parent_folders() {
    let dir = temp_dir("names");
    let outside = dir.join("Lib/Samples/Kick.WAV");
    let absolute = outside.to_str().unwrap();
    for (written, found) in [
        ("..\\Samples\\Kick.WAV", true),
        ("../samples/kick.wav", true),
        ("./../programs/../SAMPLES/KICK.wav", true),
        ("../Samples/snare.wav", false),
        ("../Samples/notes.txt", false),
        (absolute, false),
        (r"C:\x.wav", false),
        (r"\\server\share\x.wav", false),
    ] {
        let text = format!("<region> sample={written}\n<region> sample=*sine");
        lay_out(
            &dir,
            &[
                ("Lib/Programs/a.sfz", &text),
                ("Lib/Samples/Kick.WAV", "1234"),
                ("Lib/Samples/notes.txt", "x"),
            ],
        );
        let n = needs_of(dir.join("Lib/Programs/a.sfz"));
        if found {
            assert_eq!(below(&n, &n.sounds), ["Samples/Kick.WAV"], "{written}");
            assert_eq!(n.sounds[0].size, 4);
            assert_eq!(n.top, dir.join("Lib"));
            assert!(n.missing.is_empty());
        } else {
            assert!(n.sounds.is_empty(), "{written}");
            assert_eq!(n.missing, [written.replace('\\', "/")]);
            assert_eq!(n.top, dir.join("Lib/Programs"));
        }
    }
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_out_of_the_folder_is_not_followed() {
    let dir = temp_dir("link");
    lay_out(
        &dir,
        &[
            ("in/a.sfz", "<region> sample=out.wav"),
            ("elsewhere/b.wav", "x"),
        ],
    );
    std::os::unix::fs::symlink(dir.join("elsewhere/b.wav"), dir.join("in/out.wav")).unwrap();
    let n = needs_of(dir.join("in/a.sfz"));
    assert!(n.sounds.is_empty());
    assert_eq!(n.missing, ["out.wav"]);

    // A whole folder the user linked into a library stays in the library.
    lay_out(
        &dir,
        &[
            ("disk/kit/a.sfz", "<region> sample=b.wav"),
            ("disk/kit/b.wav", "x"),
        ],
    );
    std::os::unix::fs::symlink(dir.join("disk/kit"), dir.join("in/kit")).unwrap();
    let n = needs(&dir.join("in/kit/a.sfz"), Some(&dir.join("in")), &["wav"]).unwrap();
    assert_eq!(n.sounds.len(), 1);
}

#[cfg(unix)]
#[test]
fn a_relative_path_still_finds_an_include_above_it() {
    let dir = temp_dir("relative");
    lay_out(
        &dir,
        &[("a/main.sfz", ""), ("i.txt", "<region> sample=b.wav key=1")],
    );
    let under_root = |p: std::path::PathBuf| p.to_str().unwrap()[1..].to_string();
    // More `..` than the folder is deep: they stop at the root.
    let above = "../".repeat(dir.join("a").components().count());
    dir.file(
        "a/main.sfz",
        format!("#include \"{above}{}\"", under_root(dir.join("i.txt"))),
    );
    let to_root = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
    let relative = to_root + &under_root(dir.join("a/main.sfz"));
    let regions = parse_file(Path::new(&relative)).unwrap().regions;
    assert_eq!(regions.len(), 1);
}

#[test]
fn a_top_folder_at_a_drive_the_home_folder_or_above_the_library_is_refused() {
    let home = Some(Path::new("/home/me"));
    let library = Some(Path::new("/home/me/lib"));
    for (top, limit, refused) in [
        ("/", None, true),
        ("/home", None, true),
        // A kit lying in the home folder itself.
        ("/home/me", None, false),
        ("/home/me/lib", library, false),
        ("/home/me/lib/piano", library, false),
        ("/home/me/music", library, true),
        ("/home/me/music", None, false),
        ("/mnt/usb", None, false),
    ] {
        let top = Path::new(top);
        let why = needs::refusal(top, top, home, limit);
        assert_eq!(why.is_some(), refused, "{top:?} {limit:?}");
    }
    let dir = temp_dir("limit");
    lay_out(
        &dir,
        &[("lib/a.sfz", "<region> sample=../b.wav"), ("b.wav", "x")],
    );
    let path = dir.join("lib/a.sfz");
    assert!(needs(&path, Some(&dir.join("lib")), &["wav"]).is_err());
    assert!(needs(&path, Some(dir.path()), &["wav"]).is_ok());
}

#[test]
fn a_list_plays_the_attack_sound_of_middle_c_or_the_nearest_key() {
    let dir = temp_dir("preview");
    for sound in ["low", "c", "high", "release", "soft"] {
        dir.file(format!("{sound}.wav"), "x");
    }
    for (instrument, expected) in [
        // A piano: the region that covers middle C, at velocity 100.
        (
            "<region> sample=low.wav lokey=36 hikey=59
             <region> sample=soft.wav lokey=60 hikey=72 hivel=63
             <region> sample=c.wav lokey=60 hikey=72 lovel=64",
            "c.wav",
        ),
        (
            "<region> sample=release.wav key=60 trigger=release
             <region> sample=c.wav key=60",
            "c.wav",
        ),
        // Only the default key switch's region sounds.
        (
            "<global> sw_default=25
             <region> sample=low.wav key=60 sw_last=24
             <region> sample=high.wav key=60 sw_last=25",
            "high.wav",
        ),
        // Else the nearest key, a sound that is not there passed over.
        (
            "<region> sample=gone.wav key=60
             <region> sample=low.wav key=40
             <region> sample=high.wav key=70",
            "high.wav",
        ),
        // A region that names its keys before one that names none, a pedal noise say.
        (
            "<region> sample=soft.wav
             <region> sample=c.wav key=60",
            "c.wav",
        ),
    ] {
        let path = dir.file("a.sfz", instrument);
        assert_eq!(
            needs_of(path).preview,
            Some(dir.join(expected)),
            "{instrument}"
        );
    }
}

#[test]
fn the_fingerprint_follows_the_files_not_the_place() {
    let dir = temp_dir("fingerprint");
    lay_out(
        &dir,
        &[
            ("one/a.sfz", "<region> sample=s/b.wav"),
            ("one/s/b.wav", "1234"),
        ],
    );
    let before = needs_of(dir.join("one/a.sfz")).fingerprint;
    assert_eq!(before.len(), 64);
    std::fs::rename(dir.join("one"), dir.join("two")).unwrap();
    assert_eq!(needs_of(dir.join("two/a.sfz")).fingerprint, before);
    dir.file("two/s/b.wav", "12345");
    assert_ne!(needs_of(dir.join("two/a.sfz")).fingerprint, before);
}

#[test]
fn an_included_text_file_is_needed_and_is_known_as_a_fragment() {
    let dir = temp_dir("fragment");
    lay_out(
        &dir,
        &[
            ("a.sfz", "#include \"Inc\\Keys.TXT\""),
            ("inc/keys.txt", "#include \"inc/one.sfz\""),
            ("inc/one.sfz", "<region> sample=b.wav"),
            ("b.wav", "x"),
        ],
    );
    let n = needs_of(dir.join("a.sfz"));
    assert_eq!(
        below(&n, &n.texts),
        ["a.sfz", "inc/keys.txt", "inc/one.sfz"]
    );
    assert_eq!(below(&n, &n.sounds), ["b.wav"]);
    // At any depth, so the inner file is hidden too.
    assert_eq!(
        includes(&dir.join("a.sfz")),
        [dir.join("inc/keys.txt"), dir.join("inc/one.sfz")]
    );
    assert!(is_instrument(&dir.join("a.sfz")));
    dir.file("a.sfz", "<control> default_path=s/");
    assert!(!is_instrument(&dir.join("a.sfz")));
}

#[test]
fn a_note_carries_only_our_fields_and_a_web_address_without_secrets() {
    for (note, carried) in [
        (
            r#"{"source": "https://me:pw@x/a.zip?token=1#f", "licence": "CC0", "path": "/home/me"}"#,
            Some(("https://x/a.zip", "CC0")),
        ),
        // Somebody else's `source.json`.
        (r#"{"source": "src/index.ts", "licence": "CC0"}"#, None),
        (r#"{"source": ["https://x/a.zip"]}"#, None),
        (r#"["https://x/a.zip"]"#, None),
    ] {
        let dir = temp_dir("note");
        dir.file(SOURCE_FILE, note);
        let found = source_note(&dir.join("a.sfz"));
        let found = found.map(|text| {
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text).unwrap()
        });
        let found = found.map(|map| {
            assert_eq!(map.len(), 2, "{note}");
            (map["source"].clone(), map["licence"].clone())
        });
        assert_eq!(found, carried.map(|(a, l)| (a.into(), l.into())), "{note}");
    }
}

#[test]
fn a_file_past_a_region_cap_is_refused_and_says_which() {
    let keys = |count: usize, spread: usize| -> String {
        (0..count)
            .map(|i| format!("<region> key={}\n", i % spread))
            .collect()
    };
    for (text, refused) in [
        (keys(64_000, 128), None),
        (keys(64_001, 128), Some("more than 64000 regions")),
        (keys(16_384, 1), None),
        (keys(16_385, 1), Some("regions on one key")),
        // A region that names no key sounds on every one.
        ("<region>\n".repeat(16_385), Some("regions on one key")),
    ] {
        match refused {
            Some(why) => assert!(parse(&text).unwrap_err().contains(why)),
            None => assert!(parse(&text).is_ok()),
        }
    }
}

#[test]
fn a_huge_key_number_does_not_overflow() {
    let r = regions(
        "<control> note_offset=2147483647 octave_offset=2147483647\n\
         <region> sample=a.wav key=2147483647 pitch_keycenter=c99999999999",
    );
    assert_eq!(r[0].lokey, Some(i32::MAX));
    assert_eq!(parse_key("c2147483647"), None);
    assert!(r[0].cents_for_key(i32::MIN).is_finite());
}

fn region_text(text: &str) -> String {
    write(&parsed(text))
}

#[test]
fn a_default_region_writes_only_its_sample_and_keys() {
    assert_eq!(
        region_text("<region> sample=kick.wav key=36"),
        "<region>\nsample=kick.wav key=36\n"
    );
    assert_eq!(
        region_text("<region> sample=a.wav lokey=c3 hikey=40"),
        "<region>\nsample=a.wav lokey=48 hikey=40\n"
    );
    assert_eq!(write(&SfzInstrument::default()), "");
}

#[test]
fn every_field_group_survives_a_round_trip_with_non_default_values() {
    for text in [
        "<region> sample=a.wav key=36 ampeg_delay=0.1 ampeg_attack=0.01 ampeg_hold=0.2 ampeg_decay=0.5
           ampeg_sustain=20 ampeg_release=0.3 ampeg_attack_shape=2 ampeg_release_shape=-3",
        "<region> sample=a.wav key=36 fil_type=hpf_4p cutoff=200 resonance=3 fil_keytrack=100
           fil_keycenter=48 fil_veltrack=1200 fil_gain=2 fil2_type=hsh fil2_cutoff=900",
        "<region> sample=a.wav key=36 eq1_freq=100 eq1_bw=2 eq1_gain=-6 eq2_vel2gain=3
           eq3_vel2freq=250 eq3_gain=1.5",
        "<region> sample=a.wav key=36 lovel=20 hivel=90 amp_veltrack=40 amp_velcurve_64=0.9
           amp_velcurve_10=0.1",
        "<region> sample=a.wav key=36 seq_length=4 seq_position=3 lorand=0.25 hirand=0.5
         <region> sample=b.wav key=36 locc4=90 hicc4=100 locc7=3",
        "<region> sample=a.wav key=36 group=2 off_by=3 off_mode=time off_time=0.1 polyphony=2
           note_polyphony=1 sw_last=24 sw_default=25
         <region> sample=b.wav key=36 off_mode=normal",
        "<region> sample=a.wav key=36 trigger=release",
        "<control> set_cc4=100 set_cc9=3 <curve> curve_index=8 v000=1 v064=0.2 v127=0
         <region> sample=a.wav key=36 amplitude_oncc4=50 amplitude_curvecc4=8 cutoff2_oncc9=100
           eq2_gain_curvecc4=3 ampeg_release_oncc9=0.5 width_oncc4=20 tune_curvecc9=0",
        "<region> sample=a.wav lokey=36 hikey=40 pitch_keycenter=38 tune=-20 transpose=1 pan=-30
           width=50 position=-40 ampeg_vel2decay=2 volume=-6 amplitude=50 pitch_keytrack=0 delay=0.01 delay_random=0.02
           offset=100 offset_random=20 end=999 region_label=Left tom
         <region> sample=b.wav key=40 end=-1 end=5
         <global> global_volume=-3 global_amplitude=90 <group> group_volume=2 group_label=Toms
         <region> sample=c.wav key=41 master_amplitude=10",
    ] {
        parsed(text);
    }
}

#[test]
fn a_drum_kit_is_told_by_its_name_or_by_two_different_drums_among_its_sounds() {
    let cases: &[(&str, &[&str], bool)] = &[
        ("Sams Sonor (drum kit)", &[], true),
        ("AVL Drumkits", &[], true),
        ("BigRustyKit", &[], true),
        ("jSteelDrum", &[], false),
        ("Hang D Minor", &["hang/D3.wav"], false),
        ("Tongue Drum", &[], false),
        ("Steel_Drum", &[], false),
        ("Upright Piano", &["piano/C4.wav"], false),
        (
            "Kitara Bass",
            &["E1.wav", "kick noise.wav", "bassKick.wav"],
            false,
        ),
        ("Vintage 808", &["BD_1.wav", "Snare/sn.wav"], true),
    ];
    for &(name, sounds, expected) in cases {
        assert_eq!(
            is_drum_kit(name, sounds.iter().copied()),
            expected,
            "{name}"
        );
    }
}

#[test]
fn a_written_region_carries_each_non_default_opcode_once() {
    let text = region_text("<region> sample=a.wav key=36 volume=-6 pan=20 tune=5 transpose=-2");
    assert_eq!(
        text,
        "<region>\nsample=a.wav key=36 tune=5 transpose=-2 pan=20 volume=-6\n"
    );
}

#[test]
fn sample_paths_with_spaces_round_trip_and_backslashes_become_slashes() {
    let text = region_text("<region> sample=My Kicks\\Big Kick 1.wav key=36 lovel=1");
    assert!(
        text.contains("sample=My Kicks/Big Kick 1.wav key=36 lovel=1"),
        "{text}"
    );
    assert_eq!(regions(&text)[0].sample, "My Kicks/Big Kick 1.wav");
}

#[test]
fn an_alias_is_read_as_the_name_sfizz_gives_it() {
    for (written, read) in [
        ("loopmode", "loop_mode"),
        ("offby", "off_by"),
        ("polyphony_group", "group"),
        ("gain", "volume"),
        ("gain_cc7", "volume_oncc7"),
        ("tune_oncc1", "pitch_oncc1"),
        ("cutoff1_cc1", "cutoff_oncc1"),
        ("fil1_type", "fil_type"),
        ("start_locc64", "on_locc64"),
        ("on_lorealcc4", "on_lohdcc4"),
        ("ampeg_attackcc4", "ampeg_attack_oncc4"),
        ("ampeg_release_oncc4", "ampeg_release_oncc4"),
        ("pitchlfo_depthcc1", "pitchlfo_depth_oncc1"),
        ("eq2_gaincc5", "eq2_gain_oncc5"),
        ("amplitude_curvecc4", "amplitude_curvecc4"),
        ("locc64", "locc64"),
    ] {
        let mut name = written.to_string();
        opcodes::canonicalize(&mut name);
        assert_eq!(name, read, "{written}");
    }
}

#[test]
fn each_playing_opcode_has_its_field() {
    type Check = fn(&SfzRegion) -> bool;
    let rows: [(&str, Check); 32] = [
        ("loop_mode=loop_sustain", |r| {
            r.loop_mode == Some(LoopMode::Sustain)
        }),
        ("loop_start=10 loop_end=99", |r| {
            (r.loop_start, r.loop_end) == (Some(10), Some(99))
        }),
        ("loop_crossfade=0.1", |r| r.loop_crossfade == 0.1),
        ("bend_up=1200", |r| r.bend_up == 1200.0),
        ("bend_down=-100 bend_smooth=5", |r| {
            (r.bend_down, r.bend_smooth) == (-100.0, 5.0)
        }),
        ("lobend=0 hibend=100", |r| {
            (r.lobend, r.hibend) == (Some(0.0), Some(100.0))
        }),
        ("lochanaft=1 hichanaft=9", |r| {
            (r.lochanaft, r.hichanaft) == (Some(1.0), Some(9.0))
        }),
        ("lopolyaft=1 hipolyaft=9", |r| {
            (r.lopolyaft, r.hipolyaft) == (Some(1.0), Some(9.0))
        }),
        ("loprog=2 hiprog=3", |r| (r.loprog, r.hiprog) == (2, 3)),
        ("sw_lolast=c1 sw_hilast=26", |r| {
            (r.sw_lolast, r.sw_hilast) == (Some(24), Some(26))
        }),
        ("sw_lokey=24 sw_hikey=30", |r| {
            (r.sw_lokey, r.sw_hikey) == (Some(24), Some(30))
        }),
        ("sw_down=20 sw_previous=21", |r| {
            (r.sw_down, r.sw_previous) == (Some(20), Some(21))
        }),
        ("sw_vel=previous", |r| r.sw_vel_previous),
        ("sw_label=Long bow", |r| {
            r.sw_label.as_deref() == Some("Long bow")
        }),
        ("on_locc64=126 on_hicc64=127", |r| {
            let want = CcRange {
                cc: 64,
                lo: 126.0,
                hi: 127.0,
            };
            r.on_cc == [want] && r.cc_ranges.is_empty()
        }),
        ("lohdcc4=0.5", |r| r.cc_ranges[0].lo == 63.5),
        ("sustain_cc=80 sustain_lo=20", |r| {
            (r.sustain_cc, r.sustain_lo) == (80, 20.0)
        }),
        ("sustain_sw=off", |r| !r.sustain_sw),
        ("sostenuto_sw=off", |r| !r.sostenuto_sw),
        ("note_selfmask=off", |r| !r.note_selfmask),
        ("off_shape=-10.3616", |r| r.off_shape == Some(-10.3616)),
        ("ampeg_dynamic=1", |r| r.ampeg_dynamic),
        ("rt_decay=6", |r| r.rt_decay == 6.0),
        ("amplfo_freq=5 amplfo_depth=2", |r| {
            (r.lfos[0].freq, r.lfos[0].depth) == (5.0, 2.0)
        }),
        ("pitchlfo_delay=1 pitchlfo_fade=2", |r| {
            (r.lfos[1].delay, r.lfos[1].fade) == (1.0, 2.0)
        }),
        ("fillfo_freq=3", |r| r.lfos[2].freq == 3.0),
        ("pitch_oncc1=50 pitch_stepcc1=10 pitch_smoothcc1=4", |r| {
            let m = r.mods[0];
            (m.target, m.source) == (ModTarget::Tune, Source::Cc(1))
                && (m.amount, m.step, m.smooth) == (Some(50.0), Some(10.0), Some(4.0))
        }),
        ("amp_veltrack_oncc7=30", |r| {
            r.mods[0].target == ModTarget::Veltrack
        }),
        ("amplfo_depth_oncc1=3", |r| {
            r.mods[0].target == ModTarget::LfoDepth(0)
        }),
        ("pitchlfo_depthcc1=30", |r| {
            r.mods[0].target == ModTarget::LfoDepth(1)
        }),
        ("fillfo_freq_oncc2=1", |r| {
            r.mods[0].target == ModTarget::LfoFreq(2)
        }),
        ("width=-50", |r| r.width == -50.0),
    ];
    for (text, holds) in rows {
        let i = parsed(&format!("<region> sample=a.wav {text}"));
        assert!(holds(&i.regions[0]), "{text}: {:?}", i.regions[0]);
        assert!(i.unsupported.is_empty(), "{text}: {:?}", i.unsupported);
    }
}

#[test]
fn triggers_and_controller_numbers_above_127_are_kept_as_written() {
    for (written, trigger) in [
        ("attack", Trigger::Attack),
        ("first", Trigger::First),
        ("legato", Trigger::Legato),
        ("release", Trigger::Release),
        ("release_key", Trigger::ReleaseKey),
    ] {
        let r = regions(&format!("<region> sample=a.wav trigger={written}"));
        assert_eq!(r[0].trigger, trigger, "{written}");
    }
    let i = parsed(
        "<control> set_cc300=127 set_hdcc511=1 set_cc512=5
         <region> sample=a.wav locc300=1 amplitude_oncc400=50 locc512=9",
    );
    assert_eq!(i.cc_defaults, [(300, 127.0), (511, 127.0)]);
    assert_eq!(i.regions[0].cc_ranges.len(), 1);
    assert_eq!(i.regions[0].cc_ranges[0].cc, 300);
    assert_eq!(i.regions[0].mods[0].source, Source::Cc(400));
}

#[test]
fn the_new_opcodes_inherit_down_the_headers() {
    let i = parsed(
        "<control> label_cc1=Mod wheel label_key24=Sustain
         <global> loopmode=one_shot rt_decay=3 bend_up=100
         <master> rt_decay=4 sw_default=24
         <group> bend_up=700 on_locc4=5
         <region> sample=a.wav
         <region> sample=b.wav bend_up=900 loop_mode=no_loop",
    );
    let [a, b] = &i.regions[..] else { panic!() };
    assert_eq!(
        (a.loop_mode, a.rt_decay, a.bend_up, a.sw_default),
        (Some(LoopMode::OneShot), 4.0, 700.0, Some(24))
    );
    assert_eq!((b.loop_mode, b.bend_up), (Some(LoopMode::NoLoop), 900.0));
    assert_eq!(b.on_cc[0].cc, 4);
    assert_eq!(i.cc_labels[&1], "Mod wheel");
    assert_eq!(i.key_labels[&24], "Sustain");
}

#[test]
fn a_range_reaches_to_just_under_the_next_step() {
    let i = parsed(
        "<region> sample=a.wav lovel=64 hivel=63 locc1=0 hicc1=63 lohdcc2=0.25 hihdcc2=0.3
         <region> sample=a.wav lobend=-8192 hibend=0 lochanaft=10 hichanaft=127",
    );
    let set = crate::regions(&i);
    let [a, b] = &set.regions[..] else { panic!() };
    let below_64 = (64.0f32 / 127.0).next_down();
    assert_eq!(a.velocity, 64.0 / 127.0..=below_64);
    assert_eq!(a.conditions[0], (1, 0.0..=below_64));
    // An `hd` value that is no whole step has no gap to fill.
    assert_eq!(a.conditions[1], (2, 0.25..=0.3f32 * 127.0 / 127.0));
    assert_eq!(
        b.conditions[0],
        (region_engine::BEND, -1.0..=(1.0f32 / 8191.0).next_down())
    );
    assert_eq!(
        b.conditions[1],
        (region_engine::PRESSURE, 10.0 / 127.0..=1.0)
    );
    assert_eq!(b.velocity, 0.0..=1.0);
}

#[test]
fn an_instrument_becomes_the_engines_regions() {
    let i = parsed(
        "<control> set_cc7=127 set_hdcc20=0.5
         <group> group=1 off_by=2 polyphony=3 off_time=0.2
         <region> sample=a.wav lokey=40 sw_lolast=24 sw_hilast=25 sw_label=Soft sw_default=24
         <region> sample=b.wav key=50 group=2 off_by=0 note_polyphony=1 note_selfmask=off
           trigger=first off_mode=normal
         <region> sample=a.wav end=-1 on_locc64=1
         <region> key=60",
    );
    let set = crate::regions(&i);
    let [a, b, disabled, unnamed] = &set.regions[..] else {
        panic!()
    };
    assert_eq!(set.sounds, ["a.wav", "b.wav", ""]);
    assert_eq!((a.sound.index, b.sound.index), (0, 1));
    assert_eq!(a.keys, 40..=127);
    assert_eq!(a.switches.last, Some(24..=25));
    assert_eq!(a.switches.default, Some(24));
    assert_eq!(set.switch_labels[&24], "Soft");
    assert_eq!(set.switch_labels[&25], "Soft");
    assert_eq!((a.group, a.off_by), (1, Some(2)));
    assert_eq!((a.polyphony, a.group_polyphony), (3, 3));
    assert_eq!(a.off_mode, region_engine::OffMode::Time(0.2));
    assert_eq!((b.keys.clone(), b.off_by), (50..=50, None));
    assert_eq!((b.note_polyphony, b.self_mask), (1, false));
    assert_eq!(b.trigger, Trigger::First);
    assert_eq!(b.off_mode, region_engine::OffMode::Normal);
    for silent in [disabled, unnamed] {
        assert!(silent.keys.is_empty() && silent.on_controllers.is_empty());
    }
    let mut controls = [0.0; 128];
    for &(cc, value) in &set.controls {
        controls[cc as usize] = value;
    }
    assert_eq!((controls[7], controls[10]), (1.0, 0.5));
    assert_eq!(controls[20], 0.5);
    assert!(region_engine::Bank::new(set.regions, &set.controls).is_ok());
}

#[test]
fn the_engines_region_plays_the_level_pitch_and_velocity_the_opcodes_say() {
    for text in [
        "",
        "volume=-6 amplitude=50 group_volume=2 global_amplitude=80 pan=-30 width=50 position=20",
        "pitch_keycenter=38 tune=-20 transpose=1 pitch_keytrack=50",
        "pitch_keycenter=140 tune=5 amp_veltrack=0",
        "amp_veltrack=-70",
        "amp_veltrack=40 amp_velcurve_64=0.9 amp_velcurve_10=0.1",
    ] {
        let i = parsed(&format!("<region> sample=a.wav {text}"));
        let r = &i.regions[0];
        let made = &crate::regions(&i).regions[0];
        assert_eq!(made.amp.gain_db, r.gain_db(), "{text}");
        assert_eq!(
            (made.amp.pan, made.amp.width, made.amp.position),
            (r.pan / 100.0, r.width / 100.0, r.position / 100.0),
            "{text}"
        );
        let p = &made.pitch;
        for key in [0, 38, 127] {
            let cents = (key - i32::from(p.key_center)) as f32 * p.key_track + p.tune;
            assert_eq!(cents, r.cents_for_key(key), "{text}, key {key}");
        }
        for v in [0, 1, 40, 64, 127] {
            let gain = made.amp.velocity_gain(f32::from(v) / 127.0);
            assert!(
                (gain - r.velocity_gain(v)).abs() < 1e-6,
                "{text}, velocity {v}"
            );
        }
    }
}

#[test]
fn the_envelope_delay_and_offset_reach_the_engines_region() {
    let i = parsed(
        "<region> sample=a.wav ampeg_delay=0.1 ampeg_attack=0.2 ampeg_hold=0.3 ampeg_decay=0.4
           ampeg_sustain=50 ampeg_release=0.6 ampeg_vel2delay=1 ampeg_vel2attack=2
           ampeg_vel2hold=3 ampeg_vel2decay=4 ampeg_vel2sustain=-20 ampeg_vel2release=6
           delay=0.01 delay_random=0.02 offset=100 offset_random=20
         <region> sample=a.wav",
    );
    let set = crate::regions(&i);
    let [a, b] = &set.regions[..] else { panic!() };
    let list =
        |s: &region_engine::Stages| [s.delay, s.attack, s.hold, s.decay, s.sustain, s.release];
    assert_eq!(list(&a.eg.stages), [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    assert_eq!(list(&a.eg.velocity), [1.0, 2.0, 3.0, 4.0, -0.2, 6.0]);
    assert_eq!((a.delay, a.delay_random, a.offset_random), (0.01, 0.02, 20));
    assert_eq!(a.sound.frames, 100..u64::MAX);
    let default = region_engine::Eg::default();
    assert_eq!(list(&b.eg.stages), list(&default.stages));
}

#[test]
fn a_loop_the_file_of_the_instrument_does_not_give_is_the_sound_files() {
    use region_engine::LoopMode as Mode;
    let i = parsed(
        "<region> sample=a.wav
         <region> sample=a.wav loop_start=10 loop_end=19 end=29 loop_crossfade=0.1
         <region> sample=a.wav loop_mode=no_loop
         <region> sample=a.wav trigger=release
         <region> sample=a.wav loop_mode=loop_sustain loop_end=400",
    );
    let mut set = crate::regions(&i);
    let made = |set: &crate::RegionSet, i: usize| {
        let s = &set.regions[i].sound;
        (s.loop_mode, s.loop_frames.clone())
    };
    let max = u64::MAX;
    assert_eq!(made(&set, 0), (Mode::NoLoop, 0..max));
    assert_eq!(made(&set, 1), (Mode::NoLoop, 10..20));
    assert_eq!(set.regions[1].sound.frames, 0..30);
    assert_eq!(set.regions[1].sound.loop_crossfade, 0.1);
    assert_eq!(made(&set, 3), (Mode::OneShot, 0..max));
    (0..5).for_each(|i| set.sound_read(i, 100..200));
    assert_eq!(made(&set, 0), (Mode::Continuous, 100..200));
    assert_eq!(made(&set, 1), (Mode::Continuous, 10..20));
    assert_eq!(made(&set, 2), (Mode::NoLoop, 100..200));
    assert_eq!(made(&set, 3), (Mode::Continuous, 100..200));
    assert_eq!(made(&set, 4), (Mode::Sustain, 100..401));
}

#[test]
fn a_modulation_is_a_route_in_the_engines_units_or_is_named() {
    use region_engine::Target;
    let i = parsed(
        "<curve> curve_index=8 v000=1 v127=0.5
         <region> sample=a.wav volume_oncc1=-6 amplitude_oncc2=50 pan_oncc3=40 width_oncc4=-100
           position_oncc5=30 pitch_oncc6=1200 offset_oncc7=500 offset_curvecc7=2 delay_oncc8=0.5
           ampeg_delay_oncc9=1 ampeg_attack_oncc10=2 ampeg_hold_oncc11=3 ampeg_decay_oncc12=4
           ampeg_sustain_oncc13=-50 ampeg_release_oncc14=5 ampeg_dynamic=1
           pan_curvecc3=8 volume_curvecc1=2 pan_smoothcc3=10 pan_stepcc3=20 width_curvecc20=1
           cutoff_oncc1=100 eq1_gain_oncc1=3 eq2_gain_oncc1=3 bend_up=700 bend_smooth=5",
    );
    let set = crate::regions(&i);
    let region = &set.regions[0];
    let mut got: Vec<(region_engine::Source, Target, f32)> = region
        .routes
        .iter()
        .map(|r| (r.source, r.to, r.amount))
        .collect();
    got.sort_by_key(|r| r.0);
    let cc = region_engine::Source::Cc;
    let want = [
        (1, Target::Gain, -6.0),
        (1, Target::Cutoff(0), 100.0),
        (1, Target::EqGain(0), 3.0),
        (1, Target::EqGain(1), 3.0),
        (2, Target::Amplitude, 0.5),
        (3, Target::Pan, 0.4),
        (4, Target::Width, -1.0),
        (5, Target::Position, 0.3),
        (6, Target::Pitch, 1200.0),
        (7, Target::Offset, 500.0),
        (8, Target::Delay, 0.5),
        (9, Target::EgDelay, 1.0),
        (10, Target::EgAttack, 2.0),
        (11, Target::EgHold, 3.0),
        (12, Target::EgDecay, 4.0),
        (13, Target::EgSustain, -0.5),
        (14, Target::EgRelease, 5.0),
    ];
    // A curve alone (CC 20) moves nothing.
    assert_eq!(got.len(), want.len());
    for (got, want) in got.iter().zip(want) {
        assert!(
            (got.0, got.1) == (cc(want.0), want.1) && (got.2 - want.2).abs() < 1e-6,
            "{got:?}, not {want:?}"
        );
    }
    let route = |n| region.routes.iter().find(|r| r.source == cc(n)).unwrap();
    let ends = |cc| route(cc).curve.as_ref().map(|c| (c[0], c[127]));
    assert_eq!(
        (ends(1), ends(3), ends(2), ends(7)),
        (Some((1.0, 0.0)), Some((1.0, 0.5)), None, None)
    );
    let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
    assert!(near(route(3).smooth, 0.03) && near(route(3).step, 0.2));
    assert!(region.eg.dynamic);
    assert_eq!(region.pitch.bend_up, 700.0);
    assert!(near(region.pitch.bend_smooth, 0.015));
    assert!(set.unsupported.is_empty(), "{:?}", set.unsupported);
}

#[test]
fn filters_and_lfos_become_the_engines_and_what_does_not_play_is_named() {
    use region_engine::{FilterKind, Source, Target, Wave};
    let i = parsed(
        "<region> sample=a.wav cutoff=1000 resonance=3 fil_keytrack=100 fil_keycenter=48
           fil_veltrack=1200 cutoff2=200 fil2_type=hpf_6p
           amplfo_freq=4 amplfo_delay=0.5 amplfo_fade=1 amplfo_depth=-3
           pitchlfo_depthcc1=50 pitchlfo_freqcc2=5 fillfo_freq=2 resonance_oncc3=6
         <region> sample=a.wav cutoff=500 fil_type=comb eq1_gain=3 ampeg_release_shape=0
         <region> sample=a.wav fil_type=lpf_1p
         <region> sample=a.wav fil_type=bpf_4p fil2_type=brf_1p amplfo_depthcc1=1
           amplfo_depth_smoothcc1=5 amplfo_depth_stepcc1=1",
    );
    let set = crate::regions(&i);
    let a = &set.regions[0];
    let filters = a.filters.map(|f| f.map(|f| (f.kind, f.poles, f.cutoff)));
    assert_eq!(
        filters,
        [
            Some((FilterKind::LowPass, 2, 1000.0)),
            Some((FilterKind::HighPass, 6, 200.0))
        ]
    );
    let f = a.filters[0].unwrap();
    assert_eq!(
        (f.resonance, f.key_track, f.key_center, f.vel_track),
        (3.0, 100.0, 48, 1200.0)
    );
    // The filter LFO has no depth, so there is none.
    let lfos: Vec<_> = a
        .lfos
        .iter()
        .map(|l| (l.wave, l.freq, l.delay, l.fade))
        .collect();
    assert_eq!(
        lfos,
        [(Wave::Sine, 4.0, 0.5, 1.0), (Wave::Sine, 0.0, 0.0, 0.0)]
    );
    let routes: Vec<_> = a
        .routes
        .iter()
        .map(|r| (r.source, r.also.as_ref().map(|a| a.0), r.to, r.amount))
        .collect();
    assert_eq!(
        routes,
        [
            (Source::Lfo(0), None, Target::Gain, -3.0),
            (Source::Lfo(1), Some(Source::Cc(1)), Target::Pitch, 50.0),
            (Source::Cc(2), None, Target::LfoRate(1), 5.0),
            (Source::Cc(3), None, Target::Resonance(0), 6.0),
        ]
    );
    assert_eq!(set.regions[1].filters.map(|f| f.is_some()), [false; 2]);
    assert_eq!(set.regions[2].filters.map(|f| f.is_some()), [false; 2]);
    // An unsaid resonance is sfizz's 1.
    assert_eq!(a.filters[1].unwrap().resonance, 1.0);
    let named = [
        "amplfo_depth_smoothccN",
        "amplfo_depth_stepccN",
        "filN_type",
        "fil_type",
    ];
    let mut named = named.map(String::from);
    named.sort();
    assert!(set.unsupported.keys().eq(&named), "{:?}", set.unsupported);
}

#[test]
fn the_players_own_volume_and_pan_are_added_where_asked() {
    let i = parsed("<region> sample=a.wav");
    for (volume, pan) in [(true, true), (true, false), (false, false)] {
        let mut set = crate::regions(&i);
        crate::add_player_mix(&mut set.regions, volume, pan);
        let added = |n| set.regions[0].routes.iter().any(|r| r.source == n);
        let cc = region_engine::Source::Cc;
        assert_eq!((added(cc(7)), added(cc(10))), (volume, pan));
    }
}

#[test]
fn a_file_that_names_volume_or_pan_owns_it() {
    for (text, volume, pan) in [
        ("<region> sample=a.wav", Some(100.0 / 127.0), Some(0.5)),
        (
            "<region> sample=a.wav locc7=1 pan_oncc10=1",
            Some(0.0),
            Some(0.0),
        ),
        (
            "<control> label_cc7=Mic set_cc10=127 <region> sample=a.wav",
            Some(0.0),
            Some(1.0),
        ),
        (
            "<region> sample=a.wav locc107=1 amplitude_oncc110=1",
            Some(100.0 / 127.0),
            Some(0.5),
        ),
    ] {
        let i = parsed(text);
        let set = crate::regions(&i);
        let at = |n| {
            let value = set.controls.iter().rev().find(|(cc, _)| *cc == n);
            value.map_or(0.0, |v| v.1)
        };
        assert_eq!((Some(at(7)), Some(at(10))), (volume, pan), "{text}");
        assert_eq!(
            (set.instrument.owns_cc7, set.instrument.owns_cc10),
            (volume == Some(0.0), pan != Some(0.5))
        );
    }
}

#[test]
fn an_unsupported_opcode_counts_the_regions_that_use_it() {
    let i = parsed(
        "<group> fil_random=1
         <region> sample=a.wav lfo1_count=3 lfo2_count=4
         <region> sample=b.wav",
    );
    assert_eq!(i.unsupported["fil_random"], 2);
    assert_eq!(i.unsupported["lfoN_count"], 1);
}

/// The engine playing `text`, every sound of it a value that holds (`ramp`:
/// that rises by 1e-5 a frame) for two seconds.
fn player(text: &str, ramp: bool) -> region_engine::Engine {
    player_of(text, |i| if ramp { i as f32 * 1e-5 } else { 0.5 })
}

fn player_of(text: &str, sound: impl Fn(usize) -> f32) -> region_engine::Engine {
    use region_engine::{Bank, Engine, Frames, SoundData};
    let samples: Vec<f32> = (0..96_000).map(sound).collect();
    let data = SoundData::new(Frames::Float(samples.into()), 1, 48_000).unwrap();
    let i = parsed(text);
    let set = crate::regions(&i);
    assert!(set.unsupported.is_empty(), "{:?}", set.unsupported);
    let bank = Bank::new(set.regions, &set.controls).unwrap();
    Engine::new(bank, vec![data], 48_000.0, 3)
}

fn note(e: &mut region_engine::Engine, key: u8, velocity: u8) {
    let velocity = f32::from(velocity) / 127.0;
    e.event(region_engine::Event::NoteOn {
        key,
        velocity,
        id: -1,
    });
}

fn controller(e: &mut region_engine::Engine, number: u16, value: u8) {
    let value = f32::from(value) / 127.0;
    e.event(region_engine::Event::Controller { number, value });
}

/// The left channel of the next `frames`.
fn heard(e: &mut region_engine::Engine, frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    e.render(&mut left, &mut right);
    left
}

/// What a flat sound plays at with nothing on it: centred, 3 dB down.
const FULL: f32 = 0.5 * std::f32::consts::FRAC_1_SQRT_2;

/// The pressures are 0 until a message comes, so a region's range on one chooses by it.
#[test]
fn a_range_on_a_pressure_chooses_the_region() {
    for (kind, controller_number) in [
        ("chanaft", region_engine::PRESSURE),
        ("polyaft", region_engine::POLY_PRESSURE),
    ] {
        let text = format!(
            "<region> sample=a.wav amp_veltrack=0 hi{kind}=63\n\
             <region> sample=a.wav amp_veltrack=0 lo{kind}=64 volume=-6"
        );
        let mut e = player(&text, false);
        let mut level = |pressure: Option<u8>| {
            if let Some(value) = pressure {
                controller(&mut e, controller_number, value);
            }
            note(&mut e, 60, 127);
            let level = heard(&mut e, 1_000)[900];
            e.event(region_engine::Event::AllSoundOff);
            heard(&mut e, 1_000);
            level
        };
        let soft = FULL * 10f32.powf(-6.0 / 20.0);
        for (pressure, want) in [(None, FULL), (Some(100), soft), (Some(0), FULL)] {
            let got = level(pressure);
            assert!((got - want).abs() < 1e-3, "{kind} {pressure:?}: {got}");
        }
    }
}

#[test]
fn a_crossfade_follows_its_curve_at_its_start_middle_and_end() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    // Opcodes, then (key, velocity, CC 1) and the share of full level.
    let rows = [
        (
            "xfin_lovel=20 xfin_hivel=60",
            [(60, 20, 0), (60, 40, 0), (60, 60, 0)],
            [0.0, half, 1.0],
        ),
        (
            "xfout_lokey=40 xfout_hikey=80",
            [(40, 100, 0), (60, 100, 0), (80, 100, 0)],
            [1.0, half, 0.0],
        ),
        (
            "xfin_locc1=0 xfin_hicc1=100 xf_cccurve=gain",
            [(60, 100, 0), (60, 100, 50), (60, 100, 100)],
            [0.0, 0.5, 1.0],
        ),
        (
            "xfout_locc1=20 xfout_hicc1=120",
            [(60, 100, 20), (60, 100, 70), (60, 100, 127)],
            [1.0, half, 0.0],
        ),
    ];
    for (text, at, want) in rows {
        for ((key, velocity, cc), share) in at.into_iter().zip(want) {
            let mut e = player(
                &format!("<region> sample=a.wav amp_veltrack=0 pitch_keytrack=0 {text}"),
                false,
            );
            controller(&mut e, 1, cc);
            note(&mut e, key, velocity);
            let got = heard(&mut e, 1_000)[999] / FULL;
            assert!(
                (got - share).abs() < 1e-3,
                "{text} at {key}, {velocity}, {cc}: {got}"
            );
        }
    }
}

#[test]
fn a_crossfade_by_controller_moves_a_sounding_note_without_a_step() {
    let mut e = player(
        "<region> sample=a.wav amp_veltrack=0 xfin_locc1=0 xfin_hicc1=127 xf_cccurve=gain",
        false,
    );
    note(&mut e, 60, 100);
    assert_eq!(heard(&mut e, 500)[499], 0.0);
    controller(&mut e, 1, 127);
    let after = heard(&mut e, 6_000);
    // A glide of 10 ms on top of the ramp: a value 10 ms on is on its way.
    let on_the_way = after[479] / FULL;
    assert!((0.4..0.75).contains(&on_the_way), "{on_the_way}");
    assert!((after[5_999] / FULL - 1.0).abs() < 1e-3);
    let step = after.windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(step.fold(0.0, f32::max) < 0.01);
}

#[test]
fn a_decays_shortest_time_is_one_of_the_whole_fall() {
    // To half: ln 2 of the 90 dB, so 321 frames of 4_800; no decay at all is
    // 10 ms too, 33 frames, which a stage's 1 ms makes 48.
    for (decay, frames) in [("0.1", 321), ("0", 48)] {
        let mut e = player(
            &format!("<region> sample=a.wav ampeg_decay={decay} ampeg_sustain=50"),
            false,
        );
        note(&mut e, 60, 127);
        let out = heard(&mut e, 1_000);
        let reached = out.iter().position(|x| *x <= 0.5001 * FULL).unwrap();
        // Within the two cells it is stepped and ramped in.
        assert!(reached.abs_diff(frames) <= 32, "{decay}: {reached}");
    }
}

/// The speed a ramp is read at over the 500 frames from `from` on.
fn speed_at(out: &[f32], from: usize) -> f32 {
    (out[from + 500] - out[from]) / (500.0 * 1e-5 * std::f32::consts::FRAC_1_SQRT_2)
}

#[test]
fn a_pitch_envelope_moves_the_speed_through_its_stages_and_by_velocity_and_controller() {
    let octaves = |o: f32| o.exp2();
    // Held 0.25 s, then released. Opcodes after `pitcheg_`, velocity, CC 1,
    // and the speed at frames 2_000, 6_000, 11_000 and 14_000.
    let rows: [(&str, u8, u8, [f32; 4]); 5] = [
        (
            "delay=0.1 pitcheg_hold=0.05 pitcheg_decay=0.01 pitcheg_sustain=50 pitcheg_depth=1200",
            127,
            0,
            [1.0, 2.0, octaves(0.5), 1.0],
        ),
        (
            "vel2depth=1200",
            64,
            0,
            [
                octaves(64.0 / 127.0),
                octaves(64.0 / 127.0),
                octaves(64.0 / 127.0),
                1.0,
            ],
        ),
        ("depth_oncc1=1200", 100, 127, [2.0, 2.0, 2.0, 1.0]),
        // The envelope runs on under `ampeg_delay`'s silence.
        (
            "hold=0.05 pitcheg_decay=0.01 pitcheg_sustain=50 pitcheg_depth=1200 ampeg_delay=0.1",
            127,
            0,
            [0.0, octaves(0.5), octaves(0.5), 1.0],
        ),
        (
            "depth=1200 pitcheg_delay_oncc1=0.1",
            127,
            127,
            [1.0, 2.0, 2.0, 1.0],
        ),
    ];
    for (text, velocity, cc, want) in rows {
        // A release so long that the level holds after the note-off.
        let text =
            format!("<region> sample=a.wav amp_veltrack=0 ampeg_release=10000 pitcheg_{text}");
        let mut e = player(&text, true);
        controller(&mut e, 1, cc);
        note(&mut e, 60, velocity);
        let mut out = heard(&mut e, 12_000);
        e.event(region_engine::Event::NoteOff { key: 60, id: -1 });
        out.extend(heard(&mut e, 4_000));
        for (from, want) in [2_000, 6_000, 11_000, 14_000].into_iter().zip(want) {
            let got = speed_at(&out, from);
            assert!((got - want).abs() < 2e-2, "{text} at {from}: {got}");
        }
    }
}

#[test]
fn a_filter_envelope_opens_the_filter_for_its_hold() {
    let sine = |i: usize| (i as f32 * std::f32::consts::TAU * 4_000.0 / 48_000.0).sin();
    let mut e = player_of(
        "<region> sample=a.wav cutoff=250 fileg_depth=7200 fileg_hold=0.1 fileg_decay=0.05
           fileg_sustain=0",
        sine,
    );
    note(&mut e, 60, 127);
    let out = heard(&mut e, 16_000);
    let peak = |from: usize| {
        out[from..from + 1_000]
            .iter()
            .fold(0.0f32, |m, x| m.max(x.abs()))
    };
    assert!(peak(2_000) > 0.5, "{}", peak(2_000));
    assert!(peak(14_000) < 0.02, "{}", peak(14_000));
}

#[test]
fn a_numbered_lfo_moves_what_it_names_and_another_lfos_rate() {
    let up = 1.9953;
    // A square is up for the first half of its period. Opcodes, CC 1, three
    // frames and the level at each.
    let late = [3_000, 7_500, 15_000];
    let rows = [
        ("lfo1_freq=2", 0, late, [up, up, 1.0]),
        (
            "lfo1_freq=2 lfo1_phase_oncc1=0.5",
            127,
            late,
            [1.0, 1.0, up],
        ),
        ("lfo1_freq=2 lfo1_delay_oncc1=0.1", 127, late, [1.0, up, up]),
        ("lfo1_freq_oncc1=4", 127, late, [up, 1.0, up]),
        (
            "lfo1_freq=2 lfo1_volume=0 lfo1_amplitude=50",
            0,
            late,
            [0.5, 0.5, 0.0],
        ),
        // LFO 2 adds 6 Hz to the 2 Hz of LFO 1 for its first second.
        (
            "lfo1_freq=2 lfo2_wave=3 lfo2_freq=0.5 lfo2_freq_lfo1_oncc1=6",
            127,
            [1_500, 4_500, 7_500],
            [up, 1.0, up],
        ),
    ];
    for (text, cc, frames, want) in rows {
        let mut e = player(
            &format!("<region> sample=a.wav lfo1_wave=3 lfo1_volume=6 {text}"),
            false,
        );
        controller(&mut e, 1, cc);
        note(&mut e, 60, 127);
        let out = heard(&mut e, 16_000);
        for (at, want) in frames.into_iter().zip(want) {
            let got = out[at] / FULL;
            assert!((got - want).abs() < 1e-2, "{text} at {at}: {got}");
        }
    }
}

#[test]
fn a_smoothing_or_step_that_nothing_plays_is_named() {
    let rows = [
        ("fileg_depth_oncc1=100", "fileg_depth"),
        ("pitcheg_depth_oncc1=100", "pitcheg_depth"),
        ("lfo1_volume_oncc1=3", "lfoN_volume"),
        ("amp_veltrack_oncc1=3", "amp_veltrack"),
        ("lfo1_volume=3 lfo1_phase_oncc1=1", "lfoN_phase"),
        ("pitcheg_depth=9 pitcheg_decay_oncc1=1", "pitcheg_decay"),
    ];
    for (text, name) in rows {
        let cc = text.rsplit_once(' ').map_or(text, |t| t.1);
        let what = cc.split_once("_oncc").unwrap().0;
        let i = parsed(&format!(
            "<region> sample=a.wav cutoff=500 {text} {what}_stepcc1=2"
        ));
        let named = format!("{name}_stepccN");
        let got = crate::regions(&i).unsupported;
        assert!(got.keys().eq([&named]), "{text}: {got:?}");
    }
}

#[test]
fn an_eq_band_answers_at_its_frequency_by_velocity_controller_and_lfo() {
    let rows = [
        "eq1_gain=12",
        "eq1_vel2gain=12",
        "eq1_gain_oncc1=12",
        "eq2_freq=1000 eq2_gain=12",
        "eq1_gain=6 eq2_gain=6 eq2_freq=1000",
        "lfo1_wave=3 lfo1_eq1gain=12",
    ];
    for text in rows {
        for (hz, want) in [(62.5, 1.0), (1_000.0, 3.981), (12_000.0, 1.0)] {
            let sine = |i: usize| 0.1 * (i as f32 * std::f32::consts::TAU * hz / 48_000.0).sin();
            let mut e = player_of(
                &format!("<region> sample=a.wav eq1_freq=1000 eq1_bw=1 {text}"),
                sine,
            );
            controller(&mut e, 1, 127);
            note(&mut e, 60, 127);
            let out = heard(&mut e, 12_000);
            let peak = out[8_000..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let got = peak / (0.1 * std::f32::consts::FRAC_1_SQRT_2);
            assert!((got / want - 1.0).abs() < 0.05, "{text} at {hz} Hz: {got}");
        }
    }
}

/// Where `ampeg_*_shape` or `off_shape` of `s` stands, `t` of the way.
fn shaped(t: f32, s: f32) -> f32 {
    if s == 0.0 {
        t
    } else {
        ((s * t).exp() - 1.0) / (s.exp() - 1.0)
    }
}

#[test]
fn a_shape_bends_the_attack_the_decay_the_release_and_a_chokes_fade() {
    for (s, fade) in [(-6.0, 0.1), (0.0, 0.1), (3.0, 0.1), (10.0, 0.5)] {
        // Attack to 4_800, hold to 9_600, decay of 0.1 s to a tenth.
        let mut e = player(
            &format!(
                "<region> sample=a.wav ampeg_attack=0.1 ampeg_hold=0.1 ampeg_decay=0.1
                   ampeg_sustain=10 ampeg_release=0.1 ampeg_attack_shape={s}
                   ampeg_decay_shape={s} ampeg_release_shape={s}"
            ),
            false,
        );
        note(&mut e, 60, 127);
        let mut out = heard(&mut e, 20_000);
        e.event(region_engine::Event::NoteOff { key: 60, id: -1 });
        out.extend(heard(&mut e, 4_000));
        for (at, want) in [
            (2_400, shaped(0.5, s)),
            (10_800, (1.0 - shaped(0.25, s)).max(0.1)),
            (18_000, 0.1),
            (22_400, 0.1 * (1.0 - shaped(0.5, s))),
        ] {
            let got = out[at] / FULL;
            assert!((got - want).abs() < 1e-2, "{s} at {at}: {got}, not {want}");
        }
        // A choke fading over `fade` seconds.
        let mut e = player(
            &format!(
                "<region> sample=a.wav key=60 group=1 off_by=2 off_mode=time off_time={fade}
                   off_shape={s}
                 <region> sample=a.wav key=61 group=2 volume=-144"
            ),
            false,
        );
        note(&mut e, 60, 127);
        heard(&mut e, 1_000);
        note(&mut e, 61, 127);
        let frames = (fade * 48_000.0_f32) as usize;
        let out = heard(&mut e, frames + 1_000);
        for (at, want) in [(frames / 2, 1.0 - shaped(0.5, s)), (frames + 200, 0.0)] {
            let got = out[at] / FULL;
            assert!(
                (got - want).abs() < 1e-2,
                "off {s} at {at}: {got}, not {want}"
            );
        }
    }
}

#[test]
fn amp_veltrack_by_controller_is_read_at_the_notes_start() {
    // Velocity 64 of a squared curve, tracked as much as CC 1 says.
    let squared = (64.0_f32 / 127.0).powi(2);
    for (cc, tracking) in [(0, 0.0), (127, 1.0), (64, 64.0 / 127.0)] {
        let mut e = player(
            "<region> sample=a.wav amp_veltrack=0 amp_veltrack_oncc1=100",
            false,
        );
        controller(&mut e, 1, cc);
        note(&mut e, 60, 64);
        let got = heard(&mut e, 100)[99] / FULL;
        let want = 1.0 - tracking + tracking * squared;
        assert!((got - want).abs() < 1e-3, "{cc}: {got}, not {want}");
    }
}

#[test]
fn a_random_value_stays_in_its_range_differs_per_note_and_repeats_with_the_seed() {
    // Over a ramp, frame 4_800 of the output says the speed and the start.
    let rows: [(&str, bool, f32, f32); 4] = [
        ("amp_random=6", false, FULL, FULL * 1.9953),
        ("pitch_random=1200", true, 0.048, 0.096),
        ("offset_random=1000", true, 0.048, 0.058),
        ("delay_random=0.05", true, 0.024, 0.048),
    ];
    for (text, ramp, low, high) in rows {
        let take = || {
            let mut e = player(&format!("<region> sample=a.wav {text}"), ramp);
            (0..12).map(move |_| {
                note(&mut e, 60, 127);
                let mut got = heard(&mut e, 4_801)[4_800];
                if ramp {
                    got /= std::f32::consts::FRAC_1_SQRT_2;
                }
                e.event(region_engine::Event::AllSoundOff);
                heard(&mut e, 1_000);
                got
            })
        };
        let values: Vec<f32> = take().collect();
        let within = |v: &f32| (low - 1e-4..=high + 1e-4).contains(v);
        assert!(values.iter().all(within), "{text}: {values:?}");
        let differ = values.windows(2).all(|w| (w[0] - w[1]).abs() > 1e-6);
        assert!(differ, "{text}: {values:?}");
        assert_eq!(values, take().collect::<Vec<_>>(), "{text}");
    }
}

/// A kit keeps the regions its pads' keys play at the starting key switch, each on one key; a
/// controller-started region goes to the first pad it covers.
#[test]
fn a_kit_keeps_what_its_pads_keys_play() {
    let mut instrument = parsed(
        "<region> sample=span.wav lokey=36 hikey=40\n\
         <region> sample=off.wav key=36 sw_lokey=24 sw_hikey=25 sw_last=25 sw_default=24\n\
         <region> sample=on.wav key=36 sw_lokey=24 sw_hikey=25 sw_last=24 sw_default=24\n\
         <region> sample=pedal.wav lokey=36 hikey=40 on_locc4=64\n\
         <region> sample=nobody.wav key=50\n\
         <region> sample=keyless.wav\n",
    );
    keep_kit_keys(&mut instrument, &[38, 36]);
    let kept: Vec<_> = instrument
        .regions
        .iter()
        .map(|r| (r.sample.as_str(), r.lokey, r.hikey, r.sw_last))
        .collect();
    let on = |sample, key| (sample, Some(key), Some(key), None);
    assert_eq!(
        kept,
        [
            on("span.wav", 38),
            on("pedal.wav", 38),
            on("span.wav", 36),
            on("on.wav", 36),
        ]
    );
}
