use super::*;
use sample_asset::NormalizeMode;

/// A folder of its own for one test, removed with everything in it when the test ends,
/// passed or failed.
struct Rig {
    dir: PathBuf,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_slice_export_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig { dir }
    }

    fn samples(&self) -> PathBuf {
        self.dir.join("samples")
    }

    /// A source file `name` outside the samples folder.
    fn source(&self, name: &str, channels: u16, rate: u32, data: &[f32]) -> PathBuf {
        let path = self.dir.join(name);
        wav_writer::write_wav_f32(&path, channels, rate, data).unwrap();
        path
    }

    fn export(&self, source: &Path, edits: SampleEdits, slices: &[SliceSpan]) -> SliceFiles {
        export_slices(&SliceExport {
            source: source.to_path_buf(),
            edits,
            slices: slices.to_vec(),
            samples: self.samples(),
        })
        .unwrap()
    }

    /// Every name in the samples folder, sorted.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.samples())
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn read(path: &Path) -> audio_decode::DecodedAudio {
    audio_decode::decode_mono_or_stereo(path).unwrap()
}

/// Slice `number` (from 1) from `start` to `end`, forward.
fn span(number: usize, start: f32, end: f32) -> SliceSpan {
    SliceSpan {
        start,
        end,
        reverse: false,
        number,
    }
}

/// A stereo source of `frames` frames whose left and right never repeat a value, plus 0.25 of
/// DC on the left.
fn stereo_ramp(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let x = i as f32 / frames as f32;
            [0.25 + 0.5 * x, -0.5 * x]
        })
        .collect()
}

/// The frames the plugin's fades leave alone in a slice of `len` frames at `rate`.
fn untouched(len: usize, rate: u32) -> std::ops::Range<usize> {
    let fade = |secs: f32| (secs * rate as f32).round() as usize;
    fade(sample_asset::SLICE_FADE_IN_SECS)..len - fade(sample_asset::SLICE_FADE_OUT_SECS)
}

#[test]
fn each_slice_is_a_file_holding_exactly_its_frames_with_the_samplers_edits() {
    let rig = Rig::new("frames");
    let (frames, rate) = (4800usize, 48_000u32);
    let data = stereo_ramp(frames);
    let source = rig.source("loop.wav", 2, rate, &data);
    let edits = SampleEdits {
        swap_stereo: true,
        remove_dc_offset: true,
        // The whole-sample Reverse plays in Playback mode only: a slice file ignores it.
        reverse: true,
        normalize: Some(NormalizeMode::Peak { target_dbfs: -0.1 }),
        ..SampleEdits::default()
    };
    let out = rig.export(&source, edits, &[span(1, 0.0, 0.25), span(2, 0.25, 1.0)]);
    assert_eq!(out.skipped, 0);
    assert_eq!(out.files.len(), 2);

    // The edits worked out by hand: swap, the per-channel mean off, then the peak to -0.1 dB.
    let mean =
        |ch: usize| (0..frames).map(|i| data[i * 2 + ch] as f64).sum::<f64>() / frames as f64;
    let (mean_l, mean_r) = (mean(0) as f32, mean(1) as f32);
    let centred = |i: usize, ch: usize| {
        let src = 1 - ch;
        data[i * 2 + src] - if src == 0 { mean_l } else { mean_r }
    };
    let peak = (0..frames)
        .flat_map(|i| [centred(i, 0).abs(), centred(i, 1).abs()])
        .fold(0.0f32, f32::max);
    let gain = 10f32.powf(-0.1 / 20.0) / peak;

    for (file, (first, len)) in out.files.iter().zip([(0usize, 1200usize), (1200, 3600)]) {
        let got = read(&file.path);
        assert_eq!((got.channels, got.sample_rate), (2, rate));
        assert_eq!(got.samples.len(), len * 2, "{}", file.path.display());
        for i in untouched(len, rate) {
            for ch in 0..2 {
                let want = centred(first + i, ch) * gain;
                let have = got.samples[i * 2 + ch];
                assert!(
                    (have - want).abs() < 1e-5,
                    "frame {i} ch {ch}: {have} vs {want}"
                );
            }
        }
    }
}

#[test]
fn a_reversed_slice_is_written_back_to_front() {
    let rig = Rig::new("reverse");
    let (frames, rate) = (4800usize, 48_000u32);
    let data = stereo_ramp(frames);
    let source = rig.source("loop.wav", 2, rate, &data);
    let reversed = SliceSpan {
        reverse: true,
        ..span(2, 0.5, 1.0)
    };
    let out = rig.export(
        &source,
        SampleEdits::default(),
        &[span(1, 0.0, 0.5), reversed],
    );
    let got = read(&out.files[1].path);
    let len = 2400;
    for i in untouched(len, rate) {
        let src = 2400 + len - 1 - i;
        assert_eq!(got.samples[i * 2], data[src * 2], "frame {i}");
        assert_eq!(got.samples[i * 2 + 1], data[src * 2 + 1], "frame {i}");
    }
}

#[test]
fn the_slice_fades_ramp_its_first_and_last_frames_with_no_step() {
    let rig = Rig::new("fades");
    let rate = 48_000u32;
    let source = rig.source("ones.wav", 1, rate, &vec![1.0; 4800]);
    let out = rig.export(&source, SampleEdits::default(), &[span(1, 0.0, 0.5)]);
    let got = read(&out.files[0].path).samples;
    let fade = |secs: f32| (secs * rate as f32).round() as usize;
    let (fade_in, fade_out) = (
        fade(sample_asset::SLICE_FADE_IN_SECS),
        fade(sample_asset::SLICE_FADE_OUT_SECS),
    );
    assert_eq!(got[0], 0.0, "starts from silence");
    assert!(
        got[got.len() - 1] <= 1.0 / fade_out as f32 + 1e-6,
        "ends at silence"
    );
    assert_eq!(got[fade_in], 1.0);
    assert_eq!(got[got.len() - fade_out - 1], 1.0);
    // No step larger than the steeper fade's own slope, anywhere, the edges into silence too.
    let slope = 1.0 / fade_in.min(fade_out) as f32 + 1e-6;
    let padded: Vec<f32> = [0.0].iter().chain(&got).chain(&[0.0]).copied().collect();
    for pair in padded.windows(2) {
        assert!((pair[1] - pair[0]).abs() <= slope, "step {pair:?}");
    }
}

#[test]
fn a_mono_source_gives_mono_files_and_a_stereo_one_stereo_at_their_own_rate() {
    let rig = Rig::new("channels");
    let mono = rig.source("mono.wav", 1, 22_050, &vec![0.5; 2205]);
    let stereo = rig.source("stereo.wav", 2, 44_100, &vec![0.5; 2 * 4410]);
    let out = rig.export(&mono, SampleEdits::default(), &[span(1, 0.0, 1.0)]);
    let got = read(&out.files[0].path);
    assert_eq!(
        (got.channels, got.sample_rate, got.samples.len()),
        (1, 22_050, 2205)
    );
    let out = rig.export(&stereo, SampleEdits::default(), &[span(1, 0.0, 1.0)]);
    let got = read(&out.files[0].path);
    assert_eq!(
        (got.channels, got.sample_rate, got.samples.len()),
        (2, 44_100, 2 * 4410)
    );
}

#[test]
fn slice_files_are_named_after_the_sample_and_a_taken_name_gets_a_suffix() {
    let rig = Rig::new("names");
    let source = rig.source("Amen break.wav", 1, 48_000, &vec![0.5; 4800]);
    let slices = [span(1, 0.0, 0.5), span(2, 0.5, 1.0)];
    let first = rig.export(&source, SampleEdits::default(), &slices);
    assert_eq!(
        first.files[0].path,
        rig.samples().join("Amen break slice 01.wav")
    );
    assert_eq!(
        first.files[1].path,
        rig.samples().join("Amen break slice 02.wav")
    );
    let again = rig.export(&source, SampleEdits::default(), &slices);
    assert_eq!(
        again.files[0].path,
        rig.samples().join("Amen break slice 01 (2).wav")
    );
    assert_eq!(
        rig.names(),
        [
            "Amen break slice 01 (2).wav",
            "Amen break slice 01.wav",
            "Amen break slice 02 (2).wav",
            "Amen break slice 02.wav"
        ]
    );
}

#[test]
fn a_hundred_slices_or_more_number_with_three_digits() {
    assert_eq!(slice_file_stem("kick", 7, 99), "kick slice 07");
    assert_eq!(slice_file_stem("kick", 99, 99), "kick slice 99");
    assert_eq!(slice_file_stem("kick", 7, 100), "kick slice 007");
    assert_eq!(slice_file_stem("kick", 128, 128), "kick slice 128");
}

#[test]
fn the_namer_keeps_a_free_name_and_numbers_a_taken_one_from_two() {
    let rig = Rig::new("namer");
    let samples = rig.samples();
    std::fs::create_dir_all(&samples).unwrap();
    assert_eq!(
        crate::project::free_sample_path(&samples, "kick", "wav"),
        samples.join("kick.wav")
    );
    std::fs::write(samples.join("kick.wav"), b"x").unwrap();
    std::fs::write(samples.join("kick (2).wav"), b"x").unwrap();
    assert_eq!(
        crate::project::free_sample_path(&samples, "kick", "wav"),
        samples.join("kick (3).wav")
    );
    // A name that came from elsewhere is made safe to write, a separator kept as `_`
    // rather than the name cut to its last part (`names::file_stem`).
    assert_eq!(
        crate::project::free_sample_path(&samples, "a/b: c", "wav"),
        samples.join("a_b_ c.wav")
    );
}

#[test]
fn a_slice_with_no_frame_is_skipped_and_counted() {
    let rig = Rig::new("empty");
    let source = rig.source("loop.wav", 1, 48_000, &vec![0.5; 4800]);
    let out = rig.export(
        &source,
        SampleEdits::default(),
        &[span(1, 0.0, 0.5), span(2, 0.5, 0.5), span(3, 0.5, 1.0)],
    );
    assert_eq!(out.skipped, 1);
    let indices: Vec<usize> = out.files.iter().map(|f| f.index).collect();
    assert_eq!(indices, [0, 2]);
    assert_eq!(rig.names(), ["loop slice 01.wav", "loop slice 03.wav"]);
}

#[test]
fn a_failed_write_leaves_no_file_of_the_export_behind() {
    let rig = Rig::new("fails");
    let source = rig.source("loop.wav", 1, 48_000, &vec![0.5; 4800]);
    let export = SliceExport {
        source,
        edits: SampleEdits::default(),
        slices: vec![span(1, 0.0, 0.25), span(2, 0.25, 0.5), span(3, 0.5, 1.0)],
        samples: rig.samples(),
    };
    let calls = std::cell::Cell::new(0);
    let result = export_slices_with(&export, |tmp, channels, rate, data| {
        calls.set(calls.get() + 1);
        if calls.get() == 3 {
            // Half a file on disk, then the error.
            std::fs::write(tmp, b"RIFF")?;
            return Err(io::Error::other("disk full"));
        }
        wav_writer::write_wav_f32(tmp, channels, rate, data)
    });
    let error = result.unwrap_err();
    assert!(
        error.contains("loop slice 03.wav") && error.contains("disk full"),
        "{error}"
    );
    assert_eq!(
        rig.names(),
        Vec::<String>::new(),
        "no slice and no temporary file left"
    );
}

#[test]
fn an_unreadable_source_is_an_error_that_names_it() {
    let rig = Rig::new("unreadable");
    let source = rig.dir.join("not audio.wav");
    std::fs::write(&source, b"not a wav file at all").unwrap();
    let error = export_slices(&SliceExport {
        source,
        edits: SampleEdits::default(),
        slices: vec![span(1, 0.0, 1.0)],
        samples: rig.samples(),
    })
    .unwrap_err();
    assert!(error.contains("not audio.wav"), "{error}");
    assert_eq!(rig.names(), Vec::<String>::new());
}

/// A file is named by its slice's number in the Sampler, so slices switched off leave gaps.
#[test]
fn a_file_takes_its_slices_number_in_the_sampler() {
    let rig = Rig::new("numbers");
    let source = rig.source("loop.wav", 1, 48_000, &vec![0.5; 4800]);
    rig.export(
        &source,
        SampleEdits::default(),
        &[span(1, 0.0, 0.25), span(3, 0.5, 0.75), span(4, 0.75, 1.0)],
    );
    assert_eq!(
        rig.names(),
        [
            "loop slice 01.wav",
            "loop slice 03.wav",
            "loop slice 04.wav"
        ]
    );
}
