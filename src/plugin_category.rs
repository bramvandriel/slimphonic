//! What kind of instrument a plugin is, for the Browser's Instruments tab groups. Pure: no
//! egui, no settings. Resolution, first hit wins: the user's override, the catalogue's curated
//! row (`manifest::PluginCategoryRow`), then the plugin's own metadata (CLAP features, VST3
//! sub-categories), then Other. Metadata only ever tells the role (drums, sampler, keys)
//! reliably, so the synthesis method comes from curation; a bare "synthesizer" is Other.

use crate::AnyPluginInfo;

/// One Instruments-tab group; mutually exclusive, the first rule that fits wins: one
/// instrument family (Drums, Keys) whatever the engine, then recordings (Sampler), then a
/// patchable environment or plugin host (Modular), then the primary synthesis method, then
/// Other (no single method dominates, or nothing known).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum PluginCategory {
    Subtractive,
    Wavetable,
    Fm,
    Additive,
    Physical,
    Keys,
    Sampler,
    Drums,
    Modular,
    Other,
}

impl PluginCategory {
    /// Every category in Browser order.
    pub(crate) const ALL: [PluginCategory; 10] = [
        PluginCategory::Subtractive,
        PluginCategory::Wavetable,
        PluginCategory::Fm,
        PluginCategory::Additive,
        PluginCategory::Physical,
        PluginCategory::Keys,
        PluginCategory::Sampler,
        PluginCategory::Drums,
        PluginCategory::Modular,
        PluginCategory::Other,
    ];

    /// `ALL`'s labels, the Instruments tab's group headers in order.
    pub(crate) const LABELS: [&'static str; 10] = {
        let mut labels = [""; 10];
        let mut i = 0;
        while i < labels.len() {
            labels[i] = Self::ALL[i].label();
            i += 1;
        }
        labels
    };

    /// The stable id the catalogue and the settings file use.
    pub(crate) fn id(self) -> &'static str {
        match self {
            PluginCategory::Subtractive => "subtractive",
            PluginCategory::Wavetable => "wavetable",
            PluginCategory::Fm => "fm",
            PluginCategory::Additive => "additive",
            PluginCategory::Physical => "physical",
            PluginCategory::Keys => "keys",
            PluginCategory::Sampler => "sampler",
            PluginCategory::Drums => "drums",
            PluginCategory::Modular => "modular",
            PluginCategory::Other => "other",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            PluginCategory::Subtractive => "Subtractive and Virtual Analog",
            PluginCategory::Wavetable => "Wavetable",
            PluginCategory::Fm => "FM",
            PluginCategory::Additive => "Additive and spectral",
            PluginCategory::Physical => "Physical modelling",
            PluginCategory::Keys => "Keys and organs",
            PluginCategory::Sampler => "Samplers",
            PluginCategory::Drums => "Drums",
            PluginCategory::Modular => "Modular",
            PluginCategory::Other => "Other",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<PluginCategory> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    /// Position in `ALL`, for grouping.
    pub(crate) fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|&c| c == self)
            .unwrap_or(Self::ALL.len() - 1)
    }
}

/// One Effects-tab group. A CLAP feature maps to one (`clap_host::category_group_label`); VST3
/// and LADSPA effects start in Other, and the user can re-file any non-bundled effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum EffectGroup {
    Reverb,
    Delay,
    EqAndFilters,
    Dynamics,
    Distortion,
    Modulation,
    PitchAndTime,
    Vocal,
    UtilityAndMixing,
    Other,
}

impl EffectGroup {
    /// Every group in Browser order.
    pub(crate) const ALL: [EffectGroup; 10] = [
        EffectGroup::Reverb,
        EffectGroup::Delay,
        EffectGroup::EqAndFilters,
        EffectGroup::Dynamics,
        EffectGroup::Distortion,
        EffectGroup::Modulation,
        EffectGroup::PitchAndTime,
        EffectGroup::Vocal,
        EffectGroup::UtilityAndMixing,
        EffectGroup::Other,
    ];

    /// `ALL`'s labels, the Effects tab's group headers in order.
    pub(crate) const LABELS: [&'static str; 10] = {
        let mut labels = [""; 10];
        let mut i = 0;
        while i < labels.len() {
            labels[i] = Self::ALL[i].label();
            i += 1;
        }
        labels
    };

    /// The stable id the settings file uses.
    pub(crate) fn id(self) -> &'static str {
        match self {
            EffectGroup::Reverb => "reverb",
            EffectGroup::Delay => "delay",
            EffectGroup::EqAndFilters => "eq-and-filters",
            EffectGroup::Dynamics => "dynamics",
            EffectGroup::Distortion => "distortion",
            EffectGroup::Modulation => "modulation",
            EffectGroup::PitchAndTime => "pitch-and-time",
            EffectGroup::Vocal => "vocal",
            EffectGroup::UtilityAndMixing => "utility-and-mixing",
            EffectGroup::Other => "other",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            EffectGroup::Reverb => "Reverb",
            EffectGroup::Delay => "Delay",
            EffectGroup::EqAndFilters => "EQ and filters",
            EffectGroup::Dynamics => "Dynamics",
            EffectGroup::Distortion => "Distortion",
            EffectGroup::Modulation => "Modulation",
            EffectGroup::PitchAndTime => "Pitch and time",
            EffectGroup::Vocal => "Vocal",
            EffectGroup::UtilityAndMixing => "Utility and mixing",
            EffectGroup::Other => "Other",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<EffectGroup> {
        Self::ALL.into_iter().find(|g| g.id() == id)
    }

    /// Position in `ALL`, for grouping.
    pub(crate) fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|&g| g == self)
            .unwrap_or(Self::ALL.len() - 1)
    }
}

/// What a source says, in the order the rules are tried (first match wins).
enum Says {
    Clap(&'static [&'static str]),
    Vst3(&'static str),
}

const METADATA_RULES: &[(Says, PluginCategory)] = &[
    (Says::Clap(&["drum", "drum-machine"]), PluginCategory::Drums),
    (Says::Vst3("drum"), PluginCategory::Drums),
    (
        Says::Clap(&["sampler", "granular"]),
        PluginCategory::Sampler,
    ),
    (Says::Vst3("sampler"), PluginCategory::Sampler),
    (
        Says::Clap(&["piano", "organ", "keys", "electric piano"]),
        PluginCategory::Keys,
    ),
    (Says::Vst3("piano"), PluginCategory::Keys),
    (
        Says::Clap(&[
            "physical modeling",
            "physical modelling",
            "physical-modeling",
            "physical-modelling",
        ]),
        PluginCategory::Physical,
    ),
    (Says::Clap(&["wavetable"]), PluginCategory::Wavetable),
    (Says::Clap(&["fm", "phase modulation"]), PluginCategory::Fm),
    (
        Says::Clap(&["additive", "spectral"]),
        PluginCategory::Additive,
    ),
    (Says::Clap(&["modular"]), PluginCategory::Modular),
    (
        Says::Clap(&["virtual analog", "analog", "subtractive"]),
        PluginCategory::Subtractive,
    ),
];

/// The category a plugin's own metadata implies: CLAP features (free text, matched whole and
/// case-insensitively) and VST3 sub-categories (`|`-separated tokens such as
/// "Fx|Instrument|Synth|Stereo"; tokens no rule names are ignored).
pub(crate) fn from_metadata(clap_features: &[String], vst3_subcategories: &str) -> PluginCategory {
    let features: Vec<String> = clap_features.iter().map(|f| f.to_lowercase()).collect();
    let tokens: Vec<String> = vst3_subcategories
        .split('|')
        .map(|t| t.trim().to_lowercase())
        .collect();
    METADATA_RULES
        .iter()
        .find(|(says, _)| match says {
            Says::Clap(values) => features.iter().any(|f| values.contains(&f.as_str())),
            Says::Vst3(token) => tokens.iter().any(|t| t == token),
        })
        .map_or(PluginCategory::Other, |(_, category)| *category)
}

/// `from_metadata` for a scanned plugin (a format with neither, LADSPA, is Other).
pub(crate) fn metadata_category(plugin: &AnyPluginInfo) -> PluginCategory {
    from_metadata(plugin.features(), plugin.sub_categories().unwrap_or(""))
}

/// The resolution order: the user's override, the curated row, the metadata.
pub(crate) fn resolve(
    user_override: Option<PluginCategory>,
    curated: Option<PluginCategory>,
    metadata: PluginCategory,
) -> PluginCategory {
    user_override.or(curated).unwrap_or(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clap(features: &[&str]) -> PluginCategory {
        let features: Vec<String> = features.iter().map(|f| f.to_string()).collect();
        from_metadata(&features, "")
    }

    #[test]
    fn ids_round_trip_in_browser_order() {
        for c in PluginCategory::ALL {
            assert_eq!(PluginCategory::from_id(c.id()), Some(c));
            assert_eq!(PluginCategory::ALL[c.index()], c);
        }
        assert_eq!(PluginCategory::from_id("chiptune"), None);
        assert_eq!(PluginCategory::ALL.last(), Some(&PluginCategory::Other));
        assert_eq!(PluginCategory::Physical.label(), "Physical modelling");
    }

    #[test]
    fn the_clap_table() {
        use PluginCategory::*;
        let cases: &[(&[&str], PluginCategory)] = &[
            (&["instrument", "drum"], Drums),
            (&["instrument", "drum-machine", "sampler"], Drums),
            (&["instrument", "sampler"], Sampler),
            (&["instrument", "granular", "synthesizer"], Sampler),
            (&["instrument", "piano"], Keys),
            (&["instrument", "Organ"], Keys),
            (&["instrument", "electric piano"], Keys),
            (&["instrument", "keys"], Keys),
            (&["instrument", "physical modeling"], Physical),
            (&["instrument", "Physical Modelling"], Physical),
            (&["instrument", "physical-modeling"], Physical),
            (&["instrument", "physical-modelling"], Physical),
            (&["instrument", "synthesizer", "wavetable"], Wavetable),
            (&["instrument", "FM", "DX7"], Fm),
            (&["instrument", "phase modulation"], Fm),
            (&["instrument", "additive"], Additive),
            (&["instrument", "spectral"], Additive),
            (&["instrument", "modular"], Modular),
            (&["instrument", "virtual analog"], Subtractive),
            (&["instrument", "Analog"], Subtractive),
            (&["instrument", "subtractive"], Subtractive),
            // A bare "synthesizer" names no method.
            (&["instrument", "synthesizer"], Other),
            (&["instrument", "SYNTHESIZER", "stereo"], Other),
            (&["instrument"], Other),
            (&[], Other),
        ];
        for (features, want) in cases {
            assert_eq!(clap(features), *want, "{features:?}");
        }
    }

    #[test]
    fn vst3_tokens_are_matched_one_by_one() {
        use PluginCategory::*;
        // "Synth" names no method; "Fx", "Stereo" and "Mono" name nothing.
        assert_eq!(from_metadata(&[], "Fx|Instrument|Synth|Stereo"), Other);
        assert_eq!(from_metadata(&[], "Instrument|Synth|Sampler"), Sampler);
        assert_eq!(from_metadata(&[], "Instrument|Drum"), Drums);
        assert_eq!(from_metadata(&[], "Instrument|Piano"), Keys);
        assert_eq!(from_metadata(&[], "instrument|drum|synth"), Drums);
        // A whole-token match: "Drumkit" is not the token "Drum".
        assert_eq!(from_metadata(&[], "Instrument|Drumkit"), Other);
        assert_eq!(from_metadata(&[], "Fx|Stereo|Mono"), Other);
        assert_eq!(from_metadata(&[], ""), Other);
    }

    #[test]
    fn curated_beats_metadata_and_the_override_beats_both() {
        use PluginCategory::*;
        // Aeolus, a pipe organ, says "virtual analog".
        let aeolus = clap(&["instrument", "virtual analog"]);
        assert_eq!(aeolus, Subtractive);
        assert_eq!(resolve(None, Some(Keys), aeolus), Keys);
        assert_eq!(resolve(Some(Modular), Some(Keys), aeolus), Modular);
        assert_eq!(resolve(None, None, aeolus), Subtractive);
    }
}
