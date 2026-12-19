//! Deleting a sample file moves it to the wastebasket: refused while the song uses the file,
//! and left alone when the wastebasket cannot take it.

use super::rename_undo_tests::rig;

#[test]
fn a_file_the_song_uses_is_not_deleted() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_used");
        // The song's own copy, and a clip whose file lies outside the song's folder.
        r.app.create_sample_instance(0, &r.wav.clone(), 0.0);
        let steps = r.app.undo.undo_stack.len();
        for file in [r.file.clone(), r.wav.clone()] {
            let refused = r.app.delete_sample_file(&file).unwrap_err();
            assert!(
                refused.ends_with("is used in this song: not deleted"),
                "{refused}"
            );
            assert!(file.exists() && r.app.undo.undo_stack.len() == steps);
        }
    });
}

#[test]
fn a_wastebasket_that_cannot_be_written_leaves_the_file_and_the_history() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_blocked");
        let unused = r.file.with_file_name("unused.wav");
        std::fs::write(&unused, b"x").unwrap();
        // A file where the wastebasket's folder should be.
        let trash = crate::settings::trash_home().unwrap();
        std::fs::write(&trash, b"in the way").unwrap();
        assert!(r.app.delete_sample_file(&unused).is_err());
        assert!(unused.exists() && r.app.undo.undo_stack.is_empty());
    });
}
