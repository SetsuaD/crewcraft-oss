//! T431: two picked files with one name stay two files, and keep the extension other apps go by.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_android::free_path;

#[test]
fn files_with_the_same_name_do_not_replace_each_other() {
    let folder = std::env::temp_dir().join(format!("crewcraft-t431-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["photo.jpg", ".hidden", "notes"] {
        let mut taken = Vec::new();
        for _ in 0..3 {
            let path = free_path(&folder, name);
            assert!(!path.exists() && path.parent() == Some(folder.as_path()));
            assert_eq!(path.extension().is_some_and(|extension| extension == "jpg"), name == "photo.jpg");
            std::fs::write(&path, name).unwrap();
            taken.push(path);
        }
        assert_eq!(taken[0], folder.join(name));
    }
    std::fs::remove_dir_all(&folder).unwrap();
}
