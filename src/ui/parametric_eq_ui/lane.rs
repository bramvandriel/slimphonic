//! One graph of the EQ panel: the single graph, or the Mid or Side half of a split one, and
//! what it hears of the bands.

use super::*;

/// Which graph: the single one, or the Mid or Side half of a split one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lane {
    Whole,
    Mid,
    Side,
}

impl Lane {
    /// The graph's place in a slot's memory and in its token ids: the single graph and the
    /// Mid half are 0, so a graph that splits keeps its tokens' identity.
    pub(super) fn index(self) -> usize {
        usize::from(self == Lane::Side)
    }

    /// The heading over a half; `None` is the single graph, the one with zone pills.
    pub(super) fn title(self) -> Option<&'static str> {
        match self {
            Lane::Whole => None,
            Lane::Mid => Some("Mid"),
            Lane::Side => Some("Side"),
        }
    }

    /// Whether a band with this Channel value (0 Stereo, 1 Mid, 2 Side) is heard here.
    pub(super) fn hears(self, channel: f32) -> bool {
        match self {
            Lane::Whole => true,
            Lane::Mid => channel == 0.0 || channel == 1.0,
            Lane::Side => channel == 0.0 || channel == 2.0,
        }
    }

    /// The control whose gain this graph adds to its curve.
    pub(super) fn gain_control(self) -> Option<usize> {
        match self {
            Lane::Whole => None,
            Lane::Mid => Some(PARAM_MID_GAIN_INDEX),
            Lane::Side => Some(PARAM_SIDE_GAIN_INDEX),
        }
    }
}

/// The analyzer data one graph draws.
#[derive(Default)]
pub(super) struct LaneAnalyzer<'a> {
    pub(super) spectrum_pre: Option<&'a [f32]>,
    pub(super) spectrum_post: Option<&'a [f32]>,
    pub(super) heatmap: Option<&'a HeatmapHistory>,
}

/// What one graph draws of its own: bands, analyzer data, and what it hears of the bands:
/// the single graph all of them, a split half those whose Channel reaches it (Stereo, and
/// Mid or Side) plus its own Mid or Side Gain.
pub(super) struct GraphLane<'a> {
    pub(super) lane: Lane,
    pub(super) bands: &'a [BandValues; BAND_COUNT],
    pub(super) spectrum_pre: Option<&'a [f32]>,
    pub(super) spectrum_post: Option<&'a [f32]>,
    pub(super) heatmap: Option<&'a HeatmapHistory>,
    /// The bands in this graph: a band outside it has no token and no curve.
    pub(super) hears: [bool; BAND_COUNT],
    /// Added to the curve (and the tokens, which sit on it), dB.
    pub(super) gain_db: f32,
}

impl<'a> GraphLane<'a> {
    pub(super) fn new(
        lane: Lane,
        bands: &'a [BandValues; BAND_COUNT],
        controls: &[EffectControl],
        analyzer: LaneAnalyzer<'a>,
    ) -> Self {
        Self {
            lane,
            bands,
            spectrum_pre: analyzer.spectrum_pre,
            spectrum_post: analyzer.spectrum_post,
            heatmap: analyzer.heatmap,
            hears: std::array::from_fn(|band| {
                lane.hears(
                    band_control(controls, band, SLOT_CHANNEL)
                        .shown_value()
                        .round(),
                )
            }),
            gain_db: lane
                .gain_control()
                .map_or(0.0, |i| controls[i].shown_value()),
        }
    }
}
