use super::*;
use test_tmp::TestDir;

#[test]
fn a_file_the_bin_does_not_take_stays_or_comes_back_and_no_link_is_left() {
    let new_place = PathBuf::from(r"C:\$Recycle.Bin\S-1\$Rabc.wav");
    let in_use = "kick.wav was not deleted: it is in use or protected";
    let in_use = TrashError::Failed(in_use.to_string());
    let no_bin = TrashError::NoBin;
    let to_bin = Ok(Deleted::To(new_place.clone()));
    let nowhere = Ok(Deleted::Nowhere);
    let broken = Err("broken".to_string());
    // The case, whether links work, what the shell says, whether it removed the file, the answer.
    let rows = [
        ("no links", false, &to_bin, true, Err(&no_bin)),
        ("refused", true, &Ok(Deleted::Refused), false, Err(&no_bin)),
        ("recycled", true, &to_bin, true, Ok(&new_place)),
        ("locked", true, &nowhere, false, Err(&in_use)),
        ("too large", true, &nowhere, true, Err(&no_bin)),
        ("error, file lost", true, &broken, true, Err(&no_bin)),
    ];
    for (case, links, said, removes, expected) in rows {
        let dir = TestDir::new("slim_recycle");
        let file = dir.file("kick.wav", b"content");
        let link = |from: &Path, to: &Path| {
            assert!(
                to.to_string_lossy().contains(".kick.wav."),
                "names its file"
            );
            match links {
                true => std::fs::hard_link(from, to),
                false => Err(io::ErrorKind::Unsupported.into()),
            }
        };
        let answer = put_by(&file, link, |file| {
            if removes {
                std::fs::remove_file(file).unwrap();
            }
            said.clone()
        });
        assert_eq!(answer.as_ref(), expected, "{case}");
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, usize::from(expected.is_err()), "{case}");
        if expected.is_err() {
            assert_eq!(std::fs::read(&file).unwrap(), b"content", "{case}");
        }
    }
}

#[test]
fn a_folder_that_may_not_be_written_offers_no_delete_for_good() {
    let refuse = |_: &Path, _: &Path| Err(io::ErrorKind::PermissionDenied.into());
    let answer = put_by(Path::new("kick.wav"), refuse, |_| unreachable!());
    assert!(matches!(answer, Err(TrashError::Failed(_))), "{answer:?}");
}

#[test]
fn a_recycled_file_is_known_by_its_place_and_name() {
    let bin = r"C:\$Recycle.Bin\S-1-5";
    let other_case = r"d:\$RECYCLE.BIN\S-1-5";
    let rows = [
        (bin, "$RA1B2.wav", Some("$IA1B2.wav")),
        (other_case, "$RA1B2.WAV", Some("$IA1B2.WAV")),
        (bin, "kick.wav", None),
        (r"C:\Samples\Drums", "kick.wav", None),
        (r"C:\Samples\Drums", "$RA1B2.wav", None),
    ];
    for (dir, name, record) in rows {
        let file = Path::new(dir).join(name);
        let record = record.map(|name| Path::new(dir).join(name));
        assert_eq!(record_file(&file), record);
    }
}
