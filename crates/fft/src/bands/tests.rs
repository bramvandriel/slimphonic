use super::*;

const SR: f32 = 48_000.0;
const SHORT: usize = 8192;
const LONG: usize = 32_768;

fn tone(hz: f32, len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / SR).sin())
        .collect()
}

#[test]
fn a_1_khz_tone_peaks_in_the_1_khz_bin() {
    let samples = tone(1_000.0, LONG);
    let analysis = BandAnalysis::new(&BandPlan::new(SHORT, LONG), &samples, LONG, SR).unwrap();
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
    let samples = vec![0.0f32; LONG];
    let analysis = BandAnalysis::new(&BandPlan::new(SHORT, LONG), &samples, LONG, SR).unwrap();
    for hz in [30.0, 500.0, 1_000.0, 15_000.0] {
        assert!((analysis.level_db_at(hz) + 120.0).abs() < 1e-3, "{hz} Hz");
    }
}

#[test]
fn too_few_samples_give_no_analysis() {
    let samples = vec![0.0f32; LONG];
    assert!(BandAnalysis::new(&BandPlan::new(SHORT, LONG), &samples, SHORT - 1, SR).is_none());
}

#[test]
fn a_shorter_plan_reads_a_tones_level_the_same() {
    let plan = BandPlan::new(4096, 16_384);
    // The short FFT's worth alone, then the long one's, which tells 120 Hz from 100.
    for (hz, n) in [(1_000.0, 4096), (100.0, 16_384)] {
        let analysis = BandAnalysis::new(&plan, &tone(hz, 16_384), n, SR).unwrap();
        let (level, beside) = (analysis.level_db_at(hz), analysis.level_db_at(hz * 1.2));
        assert!(level.abs() < 0.1, "{hz} Hz reads {level} dB");
        assert!(beside < level - 20.0, "beside {hz} Hz: {beside} dB");
    }
    // A longer buffer reads as the long FFT's worth that ends at `n`.
    let buffer = tone(100.0, 20_000);
    let [inside, exact] = [(&buffer[..], 18_000), (&buffer[1_616..18_000], 16_384)]
        .map(|(samples, n)| BandAnalysis::new(&plan, samples, n, SR).unwrap());
    assert_eq!(inside.level_db_at(120.0), exact.level_db_at(120.0));
}
