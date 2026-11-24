//! Pins what the single graph paints, shape for shape.

use super::polish_tests::graph_frame;
use super::*;

/// FNV-1a over the `{:?}` of every shape the graph paints, in paint order, for each Display
/// mode: positions, colours, strokes, meshes and text all count. (FNV-1a is stable across
/// Rust versions, unlike `DefaultHasher`.)
fn graph_shape_hash() -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for mode in [
        DisplayMode::Curve,
        DisplayMode::Histogram,
        DisplayMode::Heatmap,
    ] {
        for shape in graph_frame(mode) {
            hash = format!("{shape:?}").bytes().fold(hash, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
        }
    }
    hash
}

#[test]
fn the_single_graph_draws_the_same_shapes() {
    assert_eq!(graph_shape_hash(), 12_187_650_919_297_347_960);
}
