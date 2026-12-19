use super::*;
use test_tmp::TestDir;

#[test]
fn two_files_of_one_name_get_two_names_and_the_path_is_percent_encoded() {
    let dir = TestDir::new("slim_trash_names");
    let home = dir.join("Trash");
    let put_one = |n: u8| {
        let folder = dir.join(format!("d{n}/a b%é"));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("kick.wav");
        std::fs::write(&file, b"x").unwrap();
        put(&file, &home).unwrap()
    };
    let (first, second) = (put_one(1), put_one(2));
    assert_ne!(first, second);
    let info = std::fs::read_to_string(home.join("info/kick.wav.trashinfo")).unwrap();
    assert!(info.contains("/d1/a%20b%25%C3%A9/kick.wav\n"), "{info}");
    assert!(info.contains("DeletionDate="), "{info}");
}

#[test]
fn a_volumes_wastebasket_records_the_path_relative_to_its_top_folder() {
    let dir = TestDir::new("slim_trash_volume");
    std::fs::create_dir_all(dir.join(".Trash-1000/info")).unwrap();
    let info = dir.join(".Trash-1000/info/x.wav.trashinfo");
    write_info(&info, &dir.join("sub/x y.wav")).unwrap();
    let text = std::fs::read_to_string(info).unwrap();
    assert!(text.contains("\nPath=sub/x%20y.wav\n"), "{text}");
}
