//! Extension ids both ways: the draft ids the host answers as aliases of
//! the stable ones, and the draft ids it looks a plugin's extensions up
//! under (`query_ext_any`).

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;

/// A draft id whose structs are identical to the stable id's answers the
/// same host extension; `clap.track-info.draft/0`, whose struct differs,
/// answers nothing.
#[test]
fn draft_host_ids_alias_the_stable_extension() {
    for (stable, draft) in [
        (&b"clap.preset-load/2"[..], &b"clap.preset-load.draft/2"[..]),
        (b"clap.voice-info", b"clap.voice-info.draft/0"),
        (b"clap.track-info/1", b"clap.track-info.draft/1"),
    ] {
        let answer = offered_extension(stable);
        assert!(!answer.is_null(), "{}", String::from_utf8_lossy(stable));
        assert_eq!(
            offered_extension(draft),
            answer,
            "{}",
            String::from_utf8_lossy(draft)
        );
    }
    assert!(offered_extension(b"clap.track-info.draft/0").is_null());
}

/// The extensions a plugin may expose under a draft id only (BYOD's
/// preset-load, CHOW Tape Model's context menu, OctaSine's voice info)
/// are found under either id, and absent when the plugin has neither.
#[test]
fn plugin_extensions_are_found_under_their_draft_ids() {
    let found = |answers: &[&'static CStr]| {
        let state = Arc::new(FakeState::default());
        *state.answers.lock_ignore_poison() = answers.to_vec();
        let core = FakeFactory::new(state).load("Fake").expect("loads");
        [
            core.context_menu_ext.is_some(),
            core.preset_load_ext.is_some(),
            core.voice_info_ext.is_some(),
        ]
    };
    assert_eq!(found(&[]), [false; 3]);
    assert_eq!(
        found(&[
            c"clap.context-menu.draft/0",
            c"clap.preset-load.draft/2",
            c"clap.voice-info.draft/0",
        ]),
        [true; 3]
    );
    assert_eq!(
        found(&[
            c"clap.context-menu/1",
            c"clap.preset-load/2",
            c"clap.voice-info",
        ]),
        [true; 3]
    );
}
