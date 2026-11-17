//! Test-only: download names, kinds and the path check.

use super::names::{
    archive_kind, archive_stem, clean_file_name, download_kind, is_mac_junk, path_is_inside,
    DownloadKind,
};
use crate::names::MAX_NAME_BYTES;
use crate::web_catalog::manifest::Archive;

#[test]
fn a_suggested_name_keeps_only_its_last_component() {
    assert_eq!(clean_file_name("kick.wav"), "kick.wav");
    assert_eq!(clean_file_name("../../etc/passwd"), "passwd");
    assert_eq!(clean_file_name("C:\\Users\\x\\snare.wav"), "snare.wav");
    assert_eq!(clean_file_name("packs/"), "download");
}

#[test]
fn control_and_format_characters_and_leading_dots_go() {
    assert_eq!(clean_file_name("evil\u{202E}vaw.exe"), "evilvaw.exe");
    // A control character marks its place as a forbidden one does; a format character is
    // invisible, so it goes.
    assert_eq!(clean_file_name("a\u{0007}b\u{200B}c.wav"), "a_bc.wav");
    assert_eq!(clean_file_name(".hidden.wav"), "hidden.wav");
    assert_eq!(clean_file_name(" . .wav"), "wav");
    assert_eq!(clean_file_name("Kick [Dry].wav"), "Kick [Dry].wav");
}

#[test]
fn empty_dot_and_dot_dot_become_download() {
    for s in ["", ".", "..", "   ", "\u{202E}", "/"] {
        assert_eq!(clean_file_name(s), "download", "{s:?}");
    }
}

#[test]
fn a_long_name_is_cut_on_a_character_boundary_keeping_the_extension() {
    let long = format!("{}.wav", "é".repeat(300));
    let cleaned = clean_file_name(&long);
    assert!(cleaned.len() <= MAX_NAME_BYTES, "{}", cleaned.len());
    assert!(cleaned.ends_with(".wav"));
    assert!(cleaned.trim_end_matches(".wav").chars().all(|c| c == 'é'));
}

#[test]
fn a_download_is_a_sound_an_archive_or_other() {
    assert_eq!(download_kind("Kick.WAV"), DownloadKind::Sound);
    assert_eq!(download_kind("loop.flac"), DownloadKind::Sound);
    assert_eq!(
        download_kind("Pack.ZIP"),
        DownloadKind::Archive(Archive::Zip)
    );
    assert_eq!(
        download_kind("a.tar.xz"),
        DownloadKind::Archive(Archive::TarXz)
    );
    assert_eq!(download_kind("a.tgz"), DownloadKind::Archive(Archive::Tgz));
    assert_eq!(
        download_kind("a.7z"),
        DownloadKind::Archive(Archive::SevenZ)
    );
    assert_eq!(download_kind("readme.pdf"), DownloadKind::Other);
    assert_eq!(download_kind("plugin.deb"), DownloadKind::Other);
    assert_eq!(archive_kind("x.rar"), None);
}

#[test]
fn an_archive_unpacks_into_its_stem() {
    assert_eq!(archive_stem("808 Pack.zip"), "808 Pack");
    assert_eq!(archive_stem("drums.tar.gz"), "drums");
    assert_eq!(archive_stem(".zip"), "zip");
}

#[test]
fn mac_litter_is_recognised_anywhere_in_a_member_path() {
    assert!(is_mac_junk("__MACOSX/kick.wav"));
    assert!(is_mac_junk("Pack/__MACOSX/._kick.wav"));
    assert!(is_mac_junk("Pack/._kick.wav"));
    assert!(is_mac_junk("Pack/.DS_Store"));
    assert!(!is_mac_junk("Pack/kick.wav"));
    assert!(!is_mac_junk("Pack/a._b.wav"));
}

#[test]
fn a_reported_path_is_believed_only_inside_its_folder() {
    let dir = std::env::temp_dir().join(format!("online_names_inside_{}", std::process::id()));
    let site = dir.join("Splice");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("kick.wav"), b"x").unwrap();
    std::fs::write(dir.join("outside.wav"), b"x").unwrap();
    assert!(path_is_inside(&site.join("kick.wav"), &site));
    assert!(!path_is_inside(&site.join("../outside.wav"), &site));
    assert!(!path_is_inside(&site.join("missing.wav"), &site));
    assert!(
        !path_is_inside(&site, &site),
        "a folder is not a downloaded file"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("outside.wav"), site.join("link.wav")).unwrap();
        assert!(!path_is_inside(&site.join("link.wav"), &site));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn characters_windows_refuses_become_underscores_and_trailing_dots_go() {
    assert_eq!(
        clean_file_name("a<b>c:d\"e|f?g*h.wav"),
        "a_b_c_d_e_f_g_h.wav"
    );
    assert_eq!(clean_file_name("kick.wav. . "), "kick.wav");
    assert_eq!(clean_file_name("..."), "download");
    assert_eq!(clean_file_name("???"), "___");
    assert_eq!(clean_file_name(" . "), "download");
}

#[test]
fn windows_device_names_get_a_prefix_whatever_the_case_or_extension() {
    assert_eq!(clean_file_name("CON.wav"), "_CON.wav");
    assert_eq!(clean_file_name("nul"), "_nul");
    assert_eq!(clean_file_name("Com1.txt"), "_Com1.txt");
    assert_eq!(clean_file_name("lpt9"), "_lpt9");
    assert_eq!(clean_file_name("CONSOLE.wav"), "CONSOLE.wav");
    assert_eq!(clean_file_name("con_x.wav"), "con_x.wav");
    assert_eq!(clean_file_name("COM0.wav"), "COM0.wav");
}

#[test]
fn a_library_called_con_or_with_a_colon_gets_a_folder_name_that_works_everywhere() {
    use super::names::folder_name;
    assert_eq!(folder_name("Con"), "_Con");
    assert_eq!(folder_name("A:B"), "A_B");
    assert_eq!(folder_name("Splice"), "Splice");
    assert_eq!(
        folder_name("AC/DC"),
        "AC_DC",
        "a library name is never cut to its last part"
    );
}

#[test]
fn the_extension_survives_a_long_reserved_name() {
    let long = format!("{}.wav", "x".repeat(400));
    let cleaned = clean_file_name(&long);
    assert!(cleaned.len() <= MAX_NAME_BYTES && cleaned.ends_with(".wav"));
}

#[test]
fn only_an_audio_file_is_a_sound() {
    for name in ["Loop.AIF", "hit.m4a", "pad.Ogg"] {
        assert_eq!(download_kind(name), DownloadKind::Sound, "{name}");
    }
    for name in ["riff.mid", "Kit.sfz", "names.idf", "kick.wav.part"] {
        assert_eq!(download_kind(name), DownloadKind::Other, "{name}");
    }
}
