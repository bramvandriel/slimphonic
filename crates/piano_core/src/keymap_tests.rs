use crate::keymap::{plan, ratio, stretch_cents};
use crate::test_support::ToneSet;
use crate::unison::{self, detune_cents};

/// A set whose roots carry their own deviations, so the stretch is not flat.
fn stretched() -> std::sync::Arc<crate::SoundSet> {
    let mut tones = ToneSet::new(48_000, 2, 4, 2);
    tones.cents = vec![-6.0, 1.5, 4.0, 9.0];
    tones.load(|m| {
        for (r, root) in m.roots.iter_mut().enumerate() {
            root.midi = 36 + 3 * r as u8;
        }
    })
}

#[test]
fn the_ratio_is_what_the_notes_and_the_unison_formulas_gave() {
    let set = stretched();
    let host = 44_100.0;
    let rate = f64::from(set.sample_rate) / host;
    let own = plan(&set, host);
    let unisons = unison::plan(&set, &own, host);
    for key in 0..128u8 {
        let k = f64::from(key);
        let root = &set.roots[own[usize::from(key)].root];
        let semitones =
            k - f64::from(root.midi) + (stretch_cents(&set, k) - f64::from(root.cents)) / 100.0;
        let old_note = 2f64.powf(semitones / 12.0) * rate;
        assert_eq!(own[usize::from(key)].ratio, old_note, "key {key}");
        if let Some(plan) = unisons[usize::from(key)] {
            let root = &set.roots[plan.root];
            let semitones = k - f64::from(root.midi)
                + (stretch_cents(&set, k) - f64::from(root.cents)) / 100.0
                + detune_cents(key) / 100.0;
            let old_unison = 2f64.powf(semitones / 12.0) * rate;
            assert_eq!(plan.ratio, old_unison, "key {key}");
            assert_eq!(
                plan.ratio,
                ratio(&set, key, plan.root, detune_cents(key), host)
            );
        }
    }
}
