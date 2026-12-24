//! The starter pack with a zip made here and a stand-in `curl`: no network, no real `~/Samples`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{Ended, Pack, StarterPackView, NAME};
use crate::web_catalog::download::sha256_file;
use crate::web_catalog::tools::Tool;
use crate::web_catalog::tools_tests::FakeTools;
use crate::SlimphonicApp;
use test_tmp::TestDir;

pub(crate) struct Rig {
    pub(crate) app: SlimphonicApp,
    tmp: TestDir,
    _curl: FakeTools,
}

impl Rig {
    /// An app whose pack is `zip` and whose Samples folder is its own. `before` runs in the
    /// stand-in `curl` with `$out` the file it writes and `$zip` what the server has.
    pub(crate) fn new(zip: &[u8], before: &str) -> Rig {
        let tmp = TestDir::new("starter_pack");
        let served = tmp.file("served.zip", zip);
        let script = format!(
            "out=\"\"\nzip='{}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; \
             shift; done\n{before}\necho \"200 https://github.com/a/b\"",
            served.display()
        );
        let curl = FakeTools::new().script(Tool::Curl, &script);
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.sample_libraries.clear();
        app.starter_pack.samples = tmp.join("Samples");
        app.starter_pack.tool_path = Some(curl.path_env());
        app.starter_pack.pack = Some(Pack {
            url: "https://github.com/a/b.zip",
            size: zip.len() as u64,
            sha256: sha256_file(&served).unwrap().leak(),
        });
        Rig {
            app,
            tmp,
            _curl: curl,
        }
    }

    fn folder(&self) -> PathBuf {
        self.tmp.join("Samples").join(NAME)
    }

    fn part(&self) -> PathBuf {
        self.tmp.join(format!("Samples/.incoming/{NAME}.zip.part"))
    }

    fn wait(&mut self, until: impl Fn(&Rig) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !until(self) {
            assert!(Instant::now() < end, "the download does not end");
            std::thread::sleep(Duration::from_millis(5));
            self.app.poll_starter_pack();
        }
    }

    pub(crate) fn finish(&mut self) {
        self.wait(|rig| {
            !matches!(
                rig.app.starter_pack_view(),
                Some(StarterPackView::Downloading { .. } | StarterPackView::Unpacking)
            )
        });
    }

    fn listed(&self) -> Vec<(String, PathBuf)> {
        let libraries = self.app.sample_libraries.iter();
        libraries
            .map(|l| (l.name.clone(), l.root.clone()))
            .collect()
    }

    fn status(&self) -> &str {
        self.app.status.text().unwrap_or("")
    }
}

/// A zip of `names`, each holding its own name as its bytes.
fn zip_of(names: &[&str]) -> Vec<u8> {
    let dir = TestDir::new("starter_pack_zip");
    let files: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
    for name in names {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        dir.file(name, name);
    }
    let zip = dir.join("made.zip");
    project_package::write(&zip, dir.path(), &files).unwrap();
    std::fs::read(zip).unwrap()
}

/// `bytes` with every `from` replaced by `to`, of the same length.
fn patched(mut bytes: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    for i in 0..=bytes.len() - from.len() {
        if &bytes[i..i + from.len()] == from.as_bytes() {
            bytes[i..i + from.len()].copy_from_slice(to.as_bytes());
        }
    }
    bytes
}

pub(crate) const SERVE: &str = "cp \"$zip\" \"$out\"";

pub(crate) fn good() -> Vec<u8> {
    zip_of(&["Pack/Kicks/Kick.wav", "Pack/Read me.txt"])
}

#[test]
fn a_download_places_the_pack_whole_without_its_top_folder_and_lists_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new(&good(), SERVE);
        rig.app.press_starter_pack();
        rig.finish();
        assert!(
            rig.folder().join("Kicks/Kick.wav").is_file(),
            "{}",
            rig.status()
        );
        assert!(rig.folder().join("Read me.txt").is_file());
        assert_eq!(rig.listed(), [(NAME.to_string(), rig.folder())]);
        assert_eq!(rig.app.browser_selection.sample, Some(rig.folder()));
        assert_eq!(rig.app.starter_pack_view(), Some(StarterPackView::Listed));
        assert_eq!(
            crate::settings::load_sample_libraries()[0].path,
            rig.folder()
        );
        let incoming = rig.tmp.join("Samples/.incoming");
        assert_eq!(std::fs::read_dir(incoming).unwrap().count(), 0);
    });
}

#[test]
fn a_bad_download_leaves_no_pack_and_says_why() {
    let wrong_sum = format!("{SERVE}\nprintf x >> \"$out\"");
    let cases: [(&str, Vec<u8>, &str); 3] = [
        ("corrupted", good(), &wrong_sum),
        (
            "UnsafeName",
            patched(zip_of(&["aa/x.wav", "Pack/y.wav"]), "aa/x", "../x"),
            SERVE,
        ),
        (
            "Corrupt",
            // The stored bytes of the one file, not its name's two places.
            {
                let mut zip = zip_of(&["Pack/Kick.wav"]);
                let at = zip.windows(13).position(|w| w == b"Pack/Kick.wav");
                let data = at.unwrap() + 13;
                let found = zip[data..].windows(13).position(|w| w == b"Pack/Kick.wav");
                zip[data + found.unwrap()] = b'p';
                zip
            },
            SERVE,
        ),
    ];
    crate::settings::with_temp_config_home(|| {
        for (why, zip, curl) in cases {
            let mut rig = Rig::new(&zip, curl);
            rig.app.press_starter_pack();
            rig.finish();
            assert!(!rig.folder().exists(), "{why}");
            assert!(rig.listed().is_empty(), "{why}");
            assert!(rig.status().contains(why), "{why}: {}", rig.status());
            let ended = &rig.app.starter_pack.ended;
            assert!(matches!(ended, Some(Ended::Failed(reason)) if reason.contains(why)));
            let incoming = rig.tmp.join("Samples/.incoming");
            assert_eq!(std::fs::read_dir(incoming).unwrap().count(), 0, "{why}");
            assert!(!rig.tmp.join("Samples/x.wav").exists());
        }
    });
}

#[test]
fn a_cancelled_download_keeps_its_part_and_the_next_one_resumes_it() {
    // The first run sends 100 bytes and hangs; a run asked to continue sends the rest.
    let curl = "if [ -f \"$out\" ]; then tail -c +101 \"$zip\" >> \"$out\"; \
                else head -c 100 \"$zip\" > \"$out\"; exec sleep 30; fi";
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new(&good(), curl);
        rig.app.press_starter_pack();
        rig.wait(|rig| {
            let view = rig.app.starter_pack_view();
            matches!(view, Some(StarterPackView::Downloading { done: 100, .. }))
        });
        rig.app.press_starter_pack();
        rig.finish();
        assert!(rig.part().is_file() && !rig.folder().exists());
        assert!(rig.listed().is_empty());
        assert_eq!(rig.app.starter_pack.ended, Some(Ended::Stopped(100)));

        rig.app.press_starter_pack();
        assert_eq!(rig.app.starter_pack.ended, None);
        rig.finish();
        assert!(
            rig.folder().join("Kicks/Kick.wav").is_file(),
            "{}",
            rig.status()
        );
    });
}

#[test]
fn a_second_window_does_not_download_over_the_first() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new(&good(), SERVE);
        let incoming = rig.tmp.join("Samples/.incoming");
        std::fs::create_dir_all(&incoming).unwrap();
        std::fs::write(
            incoming.join("install.lock"),
            std::process::id().to_string(),
        )
        .unwrap();
        rig.app.press_starter_pack();
        rig.finish();
        assert!(!rig.folder().exists());
        assert!(rig.status().contains("already"), "{}", rig.status());
    });
}

#[test]
fn a_pack_folder_that_is_there_is_only_listed() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new(&good(), "exit 1");
        std::fs::create_dir_all(rig.folder()).unwrap();
        rig.app.left_tab = crate::ui::LeftTab::Effects;
        rig.app.press_starter_pack();
        rig.finish();
        assert_eq!(rig.listed(), [(NAME.to_string(), rig.folder())]);
        assert!(rig.app.left_tab == crate::ui::LeftTab::Samples);
        rig.app.press_starter_pack();
        assert_eq!(rig.listed().len(), 1);
    });
}
