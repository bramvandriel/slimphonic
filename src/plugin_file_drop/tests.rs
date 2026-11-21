use super::*;

#[test]
fn a_sample_beats_a_preset_and_a_preset_beats_the_plugin() {
    for kind in [
        FileKind::Audio,
        FileKind::Midi,
        FileKind::Kit,
        FileKind::Other,
    ] {
        for takes_samples in [false, true] {
            for takes_midi in [false, true] {
                for our_preset in [false, true] {
                    let wanted = if kind == FileKind::Audio && takes_samples {
                        DropUse::Sample
                    } else if kind == FileKind::Midi && takes_midi {
                        DropUse::Midi
                    } else if our_preset {
                        DropUse::OurPreset
                    } else {
                        DropUse::Plugin
                    };
                    assert_eq!(
                        drop_use(kind, takes_samples, takes_midi, our_preset),
                        wanted,
                        "{kind:?} {takes_samples} {takes_midi} {our_preset}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_empty_slot_and_the_sampler_take_samples_and_nothing_else_does() {
    assert!(takes_dropped_samples(&InstrumentSlot::Empty));
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = app.add_track_with_clap_plugin(
        &crate::plugin_library::bundled_clap("slimphonic_triadic_synth", "triadic_synth.clap"),
        "com.slimphonic.triadic_synth",
        "Synth",
    );
    assert!(!takes_dropped_samples(&app.tracks[synth].slot));
    let sampler = app.add_track(crate::InstrumentKind::Sampler);
    assert!(takes_dropped_samples(&app.tracks[sampler].slot));
}

#[test]
fn each_answer_of_the_plugin_has_its_line() {
    let path = Path::new("/kits/Upright Piano.sfz");
    assert_eq!(
        offer_line("Sforzando", path, &FileLoad::Loaded),
        (
            Severity::Info,
            "Loaded Upright Piano.sfz into Sforzando.".to_string()
        )
    );
    assert_eq!(
        offer_line(
            "Sforzando",
            path,
            &FileLoad::Refused(Some("no regions".to_string()))
        ),
        (
            Severity::Warn,
            "Sforzando did not load Upright Piano.sfz: no regions".to_string()
        )
    );
    assert_eq!(
        offer_line("Sforzando", path, &FileLoad::Refused(None)).1,
        "Sforzando did not load Upright Piano.sfz."
    );
    assert_eq!(
        offer_line("Vital", path, &FileLoad::Unsupported),
        (
            Severity::Warn,
            "Vital did not take Upright Piano.sfz, a kit file (.sfz, .idf): it has no way to \
             load a dropped file; use its own open or import."
                .to_string()
        )
    );
    assert_eq!(
        offer_line(
            "Surge XT",
            path,
            &FileLoad::NotOffered("it lists only .fxp, .h2p files".to_string())
        ),
        (
            Severity::Warn,
            "Upright Piano.sfz was not offered to Surge XT: it lists only .fxp, .h2p files."
                .to_string()
        )
    );
    assert_eq!(
        offer_line("Vital", Path::new("/a/notes.txt"), &FileLoad::Unsupported).1,
        "Vital did not take notes.txt: it has no way to load a dropped file; use its own open \
         or import."
    );
}

fn tone() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test_fixtures/tone.wav")
}

/// An empty track's window takes a dropped sample as today: it becomes the Sampler with the
/// sample. Of several samples only the first loads, the rest named; a kit file beside them is
/// offered (the empty slot has no plugin) and gets its line.
#[test]
fn audio_on_an_empty_instrument_loads_the_sampler_and_only_the_first_sample() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_empty_instrument_track();
        let id = app.tracks[idx].id;
        let second = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test_fixtures/tone.flac");
        app.drop_files_on_plugin_window(
            DropWindow::Instrument(id),
            vec![tone(), PathBuf::from("/kits/Kit.sfz"), second],
        );
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("the Sampler loads");
        };
        assert_eq!(handle.plugin_id(), crate::BUNDLED_SAMPLER_ID);
        assert_eq!(*handle.sample_path.lock_ignore_poison(), Some(tone()));
        let text = app.status.text().unwrap_or_default().to_string();
        assert!(
            text.starts_with("The empty slot did not take Kit.sfz, a kit file (.sfz, .idf):"),
            "{text}"
        );
        assert!(
            text.ends_with("Only the first sample loads; left out: tone.flac."),
            "{text}"
        );
    });
}

/// The Sampler's window takes a dropped sample in place of the one it plays.
#[test]
fn audio_on_the_sampler_s_window_loads_as_its_sample() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let id = app.tracks[idx].id;
        app.drop_files_on_plugin_window(DropWindow::Instrument(id), vec![tone()]);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("the Sampler stays");
        };
        assert_eq!(handle.plugin_id(), crate::BUNDLED_SAMPLER_ID);
        assert_eq!(*handle.sample_path.lock_ignore_poison(), Some(tone()));
    });
}

/// What the installed CLAP plugins make of a dropped file, for the record: each plugin in
/// `~/.clap`, `/usr/lib/clap` and `/usr/local/lib/clap` listed through the probe child and
/// loaded in a host child (a crash takes only the child), with whether it answers
/// `clap.preset-load` and what it says it opens (the answer for a file of no kind); then the file at `SLIMPHONIC_DROP_PROBE_FILE`, when set, handed to
/// every plugin that does. Run once by hand:
/// `SLIMPHONIC_DROP_PROBE_FILE=<file> cargo test installed_clap_plugins_and_dropped_files --
/// --ignored --nocapture --test-threads=1`.
#[test]
#[ignore]
fn installed_clap_plugins_and_dropped_files() {
    use crate::plugin_format::HostedKind;
    use crate::plugin_sandbox::{instantiate_effect, instantiate_instrument, Hosting};
    use crate::web_catalog::probe::{probe, ProbeResult};
    let file = std::env::var_os("SLIMPHONIC_DROP_PROBE_FILE").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".clap"));
    let dirs = home
        .into_iter()
        .chain(["/usr/lib/clap", "/usr/local/lib/clap"].map(PathBuf::from));
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.retain(|p| crate::file_kind::has_extension(p, &["clap"]));
        paths.sort();
        for path in paths {
            let plugins = match probe(&path) {
                ProbeResult::Ok(plugins) => plugins,
                other => {
                    eprintln!("[drop-probe] {}: {other}", path.display());
                    continue;
                }
            };
            for plugin in plugins {
                let source = crate::plugin_source::PluginSource::clap(&path, &plugin.id);
                let loaded = match plugin.kind {
                    HostedKind::Instrument => instantiate_instrument(
                        &source,
                        &plugin.name,
                        48_000,
                        None,
                        None,
                        Hosting::Sandboxed,
                        Some(256),
                    )
                    .map(|i| (i.facts, i.native_gui)),
                    kind => instantiate_effect(
                        &source,
                        &plugin.name,
                        48_000,
                        None,
                        if kind == HostedKind::MidiEffect {
                            crate::effects::EffectRole::Midi
                        } else {
                            crate::effects::EffectRole::Audio
                        },
                        Hosting::Sandboxed,
                        Some(256),
                    )
                    .map(|i| (i.facts, i.native_gui)),
                };
                match loaded {
                    Ok((facts, gui)) => {
                        // The gated answer, in the child: a file named for no kind shows what
                        // the plugin says it opens; the real file is offered only when the
                        // plugin declares it.
                        let (kinds, answer) = match gui {
                            Some(mut gui) if facts.loads_files => (
                                format!("\t{:?}", gui.load_file(Path::new("probe.__none__"))),
                                file.as_ref()
                                    .map(|f| format!("\t{:?}", gui.load_file(f)))
                                    .unwrap_or_default(),
                            ),
                            _ => (String::new(), String::new()),
                        };
                        eprintln!(
                            "[drop-probe] {}\t{:?}\tpreset-load: {}{kinds}{answer}",
                            plugin.name, plugin.kind, facts.loads_files
                        );
                    }
                    Err(e) => eprintln!("[drop-probe] {}: did not load: {e}", plugin.name),
                }
            }
        }
    }
}
