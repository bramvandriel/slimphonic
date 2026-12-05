use super::*;

const SR: f32 = 48_000.0;

fn tone(hz: f32, len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / SR).sin())
        .collect()
}

#[test]
fn a_1_khz_tone_peaks_in_the_1_khz_bin() {
    let samples = tone(1_000.0, SPECTRUM_LOW_FFT_SIZE);
    let analysis = BandAnalysis::new(&samples, samples.len(), SR).unwrap();
    let at_1k = analysis.level_db_at(1_000.0);
    for hz in [250.0, 500.0, 700.0, 1_400.0, 2_000.0, 4_000.0] {
        assert!(
            at_1k > analysis.level_db_at(hz) + 20.0,
            "{hz} Hz reads {}, 1 kHz {at_1k}",
            analysis.level_db_at(hz)
        );
    }
}

#[test]
fn silence_gives_the_floor_and_no_nan() {
    let samples = vec![0.0f32; SPECTRUM_LOW_FFT_SIZE];
    let analysis = BandAnalysis::new(&samples, samples.len(), SR).unwrap();
    for hz in [30.0, 500.0, 1_000.0, 15_000.0] {
        assert!((analysis.level_db_at(hz) + 120.0).abs() < 1e-3, "{hz} Hz");
    }
}

#[test]
fn too_few_samples_give_no_analysis() {
    let samples = vec![0.0f32; SPECTRUM_LOW_FFT_SIZE];
    assert!(BandAnalysis::new(&samples, SPECTRUM_FFT_SIZE - 1, SR).is_none());
}
