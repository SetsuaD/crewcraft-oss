//! T471: the app reads back the license files that `cargo xtask` writes, from where each package puts them.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::{env, fs};

use crewcraft::license_files::read_beside;
use crewcraft_desktop_ui::licenses::licenses;
use xtask::appimage::appdir_files;
use xtask::archive::TreeFile;
use xtask::deb::{self, DebInput};
use xtask::dist::{license_files, workspace_root};
use xtask::version::Version;
use xtask::{ios, macos, notices};

const LINUX: &str = "x86_64-unknown-linux-gnu";

#[test]
fn every_name_is_read_with_its_texts() {
    let files = license_files(&workspace_root().unwrap(), "crewcraft", &[LINUX], false).unwrap();
    let get = |name: &str| files.iter().find(|(file, _)| file == name).map(|(_, data)| String::from_utf8(data.clone()).unwrap());
    let read = licenses(&get);
    let file = get(notices::FILE).unwrap();
    let written: Vec<&str> = file.split("\n\n").nth(2).unwrap().lines().filter(|line| !line.starts_with(' ')).collect();
    let rust = read.iter().position(|license| license.name == "Rust's standard library").unwrap();
    let names: Vec<&str> = read[..rust].iter().map(|license| license.name.as_str()).collect();
    assert_eq!(names[..2], ["CrewCraft", "Inter (the font)"]);
    assert_eq!(names[2..], written);
    // Whatever stands under a number is shown with the crates that name it, up to the last one.
    let line = "=".repeat(80);
    let texts: Vec<&str> = file.split(&format!("\n{line}\nText ")).skip(1).collect();
    for text in [texts[0], texts[texts.len() / 2], texts[texts.len() - 1]] {
        let (users, text) = text.split_once(&format!("\n{line}\n\n")).unwrap();
        for user in users.split_once(": ").unwrap().1.split(", ") {
            let shown = read.iter().find(|license| license.name == user).unwrap();
            assert!(shown.text.contains(text.trim()), "{user}");
        }
    }
    // Rust's own page is read as words, one entry for each crate in it.
    let page = get(notices::RUST_FILE).unwrap();
    assert_eq!(read.len() - rust, page.matches("<h3>").count() + 1);
    let one = read.iter().find(|license| license.name.starts_with("hashbrown ") && license.name.ends_with(" (in Rust's standard library)")).unwrap();
    assert!(one.license.contains("MIT") && one.text.contains("Permission is hereby granted"), "{one:?}");
    for shown in &read {
        assert!(!shown.text.trim().is_empty() && !shown.license.is_empty(), "{}", shown.name);
        assert!(
            !shown.text.contains("</") && ["&quot;", "&#", "&lt;", "&gt;", "&amp;"].iter().all(|code| !shown.text.contains(code)),
            "{}",
            shown.name
        );
    }
}

fn put(tag: &str, files: &[TreeFile]) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("t471-{tag}"));
    let _ = fs::remove_dir_all(&base);
    for file in files {
        let path = base.join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &file.data).unwrap();
    }
    base
}

#[test]
fn each_package_has_them_where_the_app_looks() {
    let version = Version::parse("2026.12.27").unwrap();
    let docs = [("NOTICE".to_owned(), b"the notice".to_vec()), (notices::FILE.to_owned(), b"the list".to_vec())];
    let input = DebInput { version: &version, binary: b"x", depends: &[], recommends: &[], svg: b"", pngs: &[], docs: &docs, mtime: 0 };
    let found = |program: &Path| {
        let read = |name: &str| read_beside(program.parent().unwrap(), name);
        assert!(program.is_file(), "{}", program.display());
        assert_eq!(read("NOTICE").as_deref(), Some("the notice"), "{}", program.display());
        assert_eq!(read(notices::FILE).as_deref(), Some("the list"), "{}", program.display());
        assert_eq!(read("OFL.txt"), None);
    };
    found(&put("deb", &deb::data_files(&input)).join("usr/bin/crewcraft"));
    let image = put("appimage", &appdir_files(&input, b"", b"the runtime's", b""));
    found(&image.join("AppRun"));
    assert_eq!(read_beside(&image, "appimage-runtime/LICENSE").as_deref(), Some("the runtime's"));
    found(&put("mac", &macos::app_files(&version, b"x", b"", &docs)).join("CrewCraft.app/Contents/MacOS/crewcraft"));
    let phone = put("iphone", &ios::bundle_files("", b"x", &[], &docs)).join("CrewCraft.app");
    found(&phone.join("crewcraft"));
    // The Windows installer puts them beside the program, each with an extension.
    let beside = [("crewcraft.exe", "x"), ("NOTICE.txt", "the notice"), (notices::FILE, "the list")];
    let beside: Vec<TreeFile> = beside.iter().map(|(name, data)| TreeFile::new(*name, 0o644, data.as_bytes())).collect();
    found(&put("windows", &beside).join("crewcraft.exe"));
}
