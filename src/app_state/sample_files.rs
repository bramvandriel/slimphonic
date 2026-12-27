//! What the background workers find out about the library's sample files.

use crate::{sample_analysis::SampleAnalyses, waveform_overview::WaveformOverviewWorker};

#[derive(Default)]
pub(crate) struct SampleFiles {
    /// Folds each file's waveform overview; the result lives on its library clip.
    pub(crate) overviews: WaveformOverviewWorker,
    /// The notes and chords, by file. Not saved, no undo step.
    pub(crate) analyses: SampleAnalyses,
}
