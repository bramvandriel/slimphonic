//! The one stable identity of a plugin across formats and install paths: what the settings
//! and the catalogue's Editor-hidden list name a plugin by. Printed as `clap:<id>`,
//! `vst3:<32 lowercase hex>` or `ladspa:<UniqueID>`; `parse` and `Display` are the only
//! places that syntax exists (the catalogue repo's validator mirrors it).

use std::fmt;

use crate::AnyPluginInfo;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum PluginKey {
    Clap(String),
    /// Lowercase hex of the 16-byte class id.
    Vst3(String),
    Ladspa(u64),
}

/// Longest CLAP id a key accepts; a hand-edited settings file or manifest is untrusted.
const MAX_CLAP_ID: usize = 256;

impl PluginKey {
    pub(crate) fn parse(text: &str) -> Option<PluginKey> {
        let (format, rest) = text.split_once(':')?;
        match format {
            "clap" => (!rest.is_empty()
                && rest.len() <= MAX_CLAP_ID
                && !rest.chars().any(char::is_control))
            .then(|| PluginKey::Clap(rest.to_string())),
            "vst3" => (rest.len() == 32
                && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| PluginKey::Vst3(rest.to_string())),
            "ladspa" => {
                if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                rest.parse().ok().map(PluginKey::Ladspa)
            }
            _ => None,
        }
    }
}

impl fmt::Display for PluginKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginKey::Clap(id) => write!(f, "clap:{id}"),
            PluginKey::Vst3(hex) => write!(f, "vst3:{hex}"),
            PluginKey::Ladspa(id) => write!(f, "ladspa:{id}"),
        }
    }
}

/// A VST3 class id as the catalogue and the keys write it: 32 lowercase hex digits.
pub(crate) fn vst3_class_id_hex(class_id: &[u8; 16]) -> String {
    class_id.iter().map(|b| format!("{b:02x}")).collect()
}

impl AnyPluginInfo {
    pub(crate) fn key(&self) -> PluginKey {
        match self {
            AnyPluginInfo::Ladspa(p) => PluginKey::Ladspa(p.unique_id),
            AnyPluginInfo::Clap(p) => PluginKey::Clap(p.plugin_id.clone()),
            AnyPluginInfo::Vst3(p) => PluginKey::Vst3(vst3_class_id_hex(&p.class_id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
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
            Some(PluginKey::Ladspa(2601))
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
            AnyPluginInfo::Clap(Arc::new(crate::clap_host::ClapPluginInfo {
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
        let ladspa = AnyPluginInfo::Ladspa(Arc::new(crate::ladspa::LadspaPluginInfo {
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
        assert_eq!(ladspa.key(), PluginKey::Ladspa(2601));
        let mut id = [0u8; 16];
        id[0] = 0xab;
        id[15] = 0x01;
        let vst3 = AnyPluginInfo::Vst3(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/x.vst3".into(),
            class_id: id,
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
                .iter()
                .map(|p| p.unique_id)
                .collect();
            assert!(ids.contains(&1769) && ids.contains(&2601), "{ids:?}");
        }
    }
}
