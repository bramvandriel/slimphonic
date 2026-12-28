//! Tests: what a derive build holds (asset, band copies, time map) pinned bit for bit, a row per
//! kind of request. Per system: the maths library rounds the last bit differently.
// LINUX-CHECK: the two rows with Keep onsets on hold no Linux value (`NO_PIN`): a fresh reader
// checks what this code builds for them (ratio 1500; ratio 853 with tune -300), then pins it.

use super::*;
use crate::derive::*;
use crate::slice_play_tests::{hash, pin};
use sample_asset::{NormalizeMode, SampleEdits};

/// A row with no pinned value on this system: built, not compared.
const NO_PIN: u64 = 0;

#[test]
fn every_kind_of_build_holds_its_pinned_bits() {
    let _serial = handoff_tests::SERIAL.lock();
    // Decaying noise bursts, each channel its own, on a DC offset; far enough apart that the
    // stretcher keeps their onsets.
    let mut seed = 7u32;
    let data = (0..48_000).map(|i| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
        0.05 + noise * (1.0 - (i / 2 % 8_000) as f32 / 8_000.0).powi(4)
    });
    let source = SampleAsset::new(2, 48_000, data.collect());
    let (one, band) = (RATIO_ONE, Some(4_000.0));
    // Reverse, swap, remove DC, normalize; then ratio, keep onsets, tune, cutoff, Slicer mode;
    // then the Linux and the Windows value.
    #[rustfmt::skip]
    let rows = [
        ((false, false, false, 0), (one, false, None, None, false), pin(0x1ee4_8ece_dcf7_bc0b, 0xe900_6aff_2864_e96d)),
        ((true, false, false, 0), (one, false, None, None, false), pin(0x1529_278b_c85a_4d0b, 0x61a2_d944_5173_7b95)),
        ((false, true, false, 0), (one, false, None, None, false), pin(0xd9c0_5f85_7822_cd8f, 0xc841_6a12_dbaf_2355)),
        ((false, false, true, 0), (one, false, None, None, false), pin(0x3f0f_b5a0_d12d_b69c, 0xf360_dcab_0a65_ae2a)),
        ((false, false, false, 1), (one, false, None, None, false), pin(0xc13e_391a_46b3_76b1, 0x339b_b378_295b_f0e0)),
        ((false, false, false, 2), (one, false, None, None, false), pin(0xad1d_4098_587d_30c7, 0xcdee_1c34_8d0d_a80c)),
        ((true, false, true, 2), (one, false, None, None, false), pin(0xaeec_b66a_2079_af66, 0xeb43_55e2_1da8_0cdd)),
        ((false, false, false, 0), (853, false, None, None, false), pin(0x4ca2_8f8c_1c91_d2d5, 0xb3de_83b8_db2d_bc0b)),
        ((false, false, false, 0), (1500, true, None, None, false), pin(NO_PIN, 0x75b9_5ec0_4a01_4f61)),
        ((false, false, false, 0), (one, false, Some(700), None, false), pin(0x4ba8_7e24_5e5c_ceb6, 0x22ee_d9e1_83ca_120f)),
        ((false, true, true, 1), (853, true, Some(-300), None, false), pin(NO_PIN, 0x89c2_64a6_5bc8_e568)),
        ((false, false, false, 0), (one, false, None, band, false), pin(0xf4b9_d423_b3f5_6a5c, 0xbc74_02a2_412a_21d0)),
        ((false, false, false, 0), (one, false, None, None, true), pin(0xdaf9_e8e6_402d_1817, 0x919f_ad9e_1aed_a41b)),
        ((false, false, false, 0), (853, false, None, band, true), pin(0xad12_d3d3_99b4_1da5, 0x9509_c577_e3c2_6717)),
        // Reverse with a stretch, and with band copies.
        ((true, false, false, 0), (853, false, None, None, false), pin(0xfc7e_b16d_016e_c350, 0x4590_32df_e1a7_23ac)),
        ((true, false, false, 0), (one, false, None, band, false), pin(0x2ac3_50c3_2ebf_dfda, 0x4555_2637_a44c_24b7)),
    ];
    for (edits, (ratio_q, keep_onsets, tune_cents, cutoff_hz, slicer_mode), pinned) in rows {
        let request = DeriveRequest {
            generation: 0,
            toggles: SampleEdits {
                reverse: edits.0,
                swap_stereo: edits.1,
                remove_dc_offset: edits.2,
                normalize: NormalizeMode::from_index(edits.3),
            },
            cutoff_hz,
            ratio_q,
            keep_onsets,
            tune_cents,
            slicer_mode,
        };
        let built = build_derived(request, &source, &|| false).unwrap();
        let mut all = built.asset.raw_data().to_vec();
        if let Some(band) = &built.band {
            all.extend([&band.left, &band.right].iter().flat_map(|b| b.raw_data()));
        }
        let knots = built.map.iter().flat_map(|m| m.knots());
        all.extend(knots.flat_map(|k| [k.0 as f32, k.1 as f32]));
        all.push(built.sample_frames as f32);
        if pinned != NO_PIN {
            assert_eq!(hash(&all), pinned, "{request:?}: {:#018x}", hash(&all));
        }
    }
}
