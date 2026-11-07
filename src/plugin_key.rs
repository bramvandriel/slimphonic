//! The one stable identity of a plugin across formats and install paths: what the settings
//! and the catalogue's Editor-hidden list name a plugin by. Printed as `clap:<id>`,
//! `vst3:<32 lowercase hex>` or `ladspa:<UniqueID>`; `parse` and `Display` are the only
//! places that syntax exists, each format's id rule in its `plugin_format::FormatSpec` (the
//! catalogue repo's validator mirrors them).

use std::fmt;

use crate::platform::os::Os;
use crate::plugin_format::{spec_for_prefix, PluginFormat};

/// A plugin's format and its id in that format's own spelling (`FormatSpec::
/// canonical_key_id`): a CLAP plugin id, a VST3 class id as 32 lowercase hex digits, a
/// LADSPA UniqueID in decimal.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct PluginKey {
    pub format: PluginFormat,
    pub id: String,
}

impl PluginKey {
    pub(crate) fn new(format: PluginFormat, id: impl Into<String>) -> PluginKey {
        PluginKey {
            format,
            id: id.into(),
        }
    }

    pub(crate) fn parse(text: &str) -> Option<PluginKey> {
        let (prefix, rest) = text.split_once(':')?;
        let spec = spec_for_prefix(Os::CURRENT, prefix)?;
        Some(PluginKey::new(spec.format, (spec.canonical_key_id)(rest)?))
    }
}

impl fmt::Display for PluginKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.format.spec().key_prefix, self.id)
    }
}

/// A VST3 class id as the catalogue and the keys write it: 32 lowercase hex digits of its
/// canonical form, so one plugin has one key on every system (Windows lays the bytes out
/// differently, `vst3_abi::canonical`).
pub(crate) fn vst3_class_id_hex(class_id: &[u8; 16]) -> String {
    vst3_abi::canonical(*class_id)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyPluginInfo;
    use std::sync::Arc;

    #[test]
    // Linux only: LADSPA exists on Linux only (docs/windows-port.md, decision 3).
    #[cfg(target_os = "linux")]
    fn the_three_forms_round_trip() {
        for text in [
            "clap:com.slimphonic.compressor",
            "vst3:00112233445566778899aabbccddeeff",
            "ladspa:2601",
        ] {
            let key = PluginKey::parse(text).unwrap();
            assert_eq!(key.to_string(), text);
        }
        assert_eq!(
            PluginKey::parse("ladspa:2601"),
            Some(PluginKey::new(PluginFormat::Ladspa, "2601"))
        );
        assert_eq!(
            PluginKey::parse("ladspa:007").unwrap().to_string(),
            "ladspa:7"
        );
    }

    #[test]
    fn junk_is_rejected() {
        for text in [
            "",
            "clap:",
            "clap",
            "ladspa:",
            "ladspa:abc",
            "ladspa:-1",
            "ladspa:99999999999999999999999",
            "vst3:ABCDEF",
            "vst3:00112233445566778899AABBCCDDEEFF",
            "vst3:00112233445566778899aabbccddeeffaa",
            "lv2:thing",
            "clap:a\nb",
        ] {
            assert_eq!(PluginKey::parse(text), None, "{text:?}");
        }
        let long = format!("clap:{}", "x".repeat(300));
        assert_eq!(PluginKey::parse(&long), None);
    }

    #[test]
    fn a_plugin_names_its_key_whatever_its_path() {
        let clap = |path: &str| {
            AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
                path: path.into(),
                plugin_id: "com.slimphonic.delay".into(),
                ..Default::default()
            }))
        };
        assert_eq!(
            clap("/usr/lib/clap/a.clap").key(),
            clap("/home/u/.clap/a.clap").key()
        );
        assert_eq!(clap("/x").key().to_string(), "clap:com.slimphonic.delay");
        let ladspa = AnyPluginInfo::from_arc(Arc::new(crate::ladspa::LadspaPluginInfo {
            path: "/usr/lib/ladspa/caps.so".into(),
            index: 3,
            unique_id: 2601,
            label: "CabinetIII".into(),
            name: "C* CabinetIII".into(),
            maker: String::new(),
            audio_in_count: 1,
            audio_out_count: 1,
            control_count: 0,
        }));
        assert_eq!(ladspa.key(), PluginKey::new(PluginFormat::Ladspa, "2601"));
        let mut id = [0u8; 16];
        id[0] = 0xab;
        id[15] = 0x01;
        let vst3 = AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/x.vst3".into(),
            // `id` is the text form; the plugin hands the host this system's layout of it.
            class_id: vst3_abi::from_canonical(id),
            name: "V".into(),
            is_instrument: false,
            sub_categories: String::new(),
            replaces: Vec::new(),
        }));
        assert_eq!(
            vst3.key().to_string(),
            "vst3:ab000000000000000000000000000001"
        );
    }

    /// The real descriptor read reports the spec's UniqueID and Label, not a position.
    #[test]
    fn a_scanned_ladspa_plugin_carries_its_unique_id() {
        let found = crate::ladspa::scan_plugins();
        for p in &found {
            assert!(p.unique_id != 0 && !p.label.is_empty(), "{}", p.name);
        }
        let caps = std::path::Path::new("/usr/lib/ladspa/caps.so");
        if caps.exists() {
            let ids: Vec<u64> = crate::ladspa::plugins_in_file(caps)
                .expect("caps loads")
                .iter()
                .map(|p| p.unique_id)
                .collect();
            assert!(ids.contains(&1769) && ids.contains(&2601), "{ids:?}");
        }
    }
}
