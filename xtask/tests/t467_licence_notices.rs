//! Every package names the software by others that it contains, with its licenses (T467).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use xtask::dist::{license_files, workspace_root};
use xtask::notices::{self, Linked, notices};

const LINUX: &str = "x86_64-unknown-linux-gnu";

/// What a program links by `cargo tree`: neither our own crates nor what only runs during the build.
fn tree(root: &Path, package: &str) -> BTreeSet<String> {
    let args = ["tree", "--locked", "-p", package, "--target", LINUX, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}"];
    let output = Command::new(env!("CARGO")).current_dir(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let lines = String::from_utf8(output.stdout).unwrap();
    // The workspace's own crates are listed with their folder.
    let others = lines.lines().filter(|line| !line.is_empty() && !line.contains(" (/"));
    others.map(|line| line.trim_end_matches(" (*)").replacen(" v", " ", 1)).collect()
}

/// The entries of a file: the name of each, with what is said of it.
fn entries(file: &str) -> Vec<(&str, String)> {
    let mut found: Vec<(&str, String)> = Vec::new();
    for line in file.split("\n\n").nth(2).unwrap().lines() {
        match (line.strip_prefix("    "), found.last_mut()) {
            (Some(said), Some((_, all))) => all.push_str(said),
            _ => found.push((line, String::new())),
        }
    }
    found
}

#[test]
fn every_linked_crate_is_named_with_a_text() {
    let root = workspace_root().unwrap();
    for package in ["crewcraft", "crewcraft-server"] {
        let files = license_files(&root, package, &[LINUX], false).unwrap();
        let get = |name: &str| String::from_utf8(files.iter().find(|(file, _)| file == name).unwrap().1.clone()).unwrap();
        let file = get(notices::FILE);
        let entries = entries(&file);
        let named: BTreeSet<String> = entries.iter().map(|(name, _)| (*name).to_owned()).collect();
        assert_eq!(named, tree(&root, package), "{package}");
        for (name, said) in &entries {
            let numbers = said.split("Text: ").nth(1).unwrap().split('.').next().unwrap();
            for number in numbers.split(", ") {
                let heading = file.split(&format!("\nText {number}: ")).nth(1).unwrap_or_else(|| panic!("{name}: no text {number}"));
                assert!(heading.lines().next().unwrap().split(", ").any(|user| user == *name), "{name}: {number}");
            }
        }
        // A crate that brings the work of others along brings their notices too.
        assert!(file.contains("OpenSSL") || file.contains("BoringSSL"), "{package}");
        assert!(get(notices::RUST_FILE).contains("Rust Standard Library"), "{package}");
        // As the start of a word: a folder may be called like the end of an address in a license, "…/src".
        let here = root.to_str().unwrap();
        assert!(!file.split_whitespace().any(|word| word.trim_start_matches(['(', '"', '<']).starts_with(here)), "a path of this computer");
    }
}

/// A crate that only Windows or a phone links may come without a text too, which would stop the release (T467).
#[test]
fn every_package_finds_all_its_texts() {
    let root = workspace_root().unwrap();
    let packages: [(&str, &[&str]); 6] = [
        ("crewcraft", &["x86_64-pc-windows-gnu"]),
        ("crewcraft-server", &["x86_64-pc-windows-gnu"]),
        ("crewcraft", &["aarch64-apple-darwin", "x86_64-apple-darwin"]),
        ("crewcraft-server", &["aarch64-apple-darwin", "x86_64-apple-darwin"]),
        ("crewcraft", &["aarch64-apple-ios"]),
        ("crewcraft-android", &["aarch64-linux-android"]),
    ];
    for (package, targets) in packages {
        if let Err(error) = license_files(&root, package, targets, false) {
            panic!("{package} for {targets:?}: {error}");
        }
    }
}

/// What the linker adds has no crate that names it.
#[test]
fn the_parts_of_the_linkers_toolchain_are_named_where_they_are() {
    let root = workspace_root().unwrap();
    let file = |package: &str, targets: &[&str]| String::from_utf8(notices::for_targets(&root, package, targets).unwrap()).unwrap();
    let text_of = |file: &str, name: &str| {
        let part = file.split("\nText ").find(|part| part.lines().next().unwrap().ends_with(&format!(": {name}")));
        part.unwrap_or_else(|| panic!("no text for {name}")).to_owned()
    };
    let named = |file: &str| -> Vec<String> {
        let ours = ["MinGW-w64 runtime", "GCC runtime library", "LLVM libunwind", "Android start file"];
        ours.iter().filter(|name| entries(file).iter().any(|(entry, _)| entry == *name)).map(|name| (*name).to_owned()).collect()
    };
    for package in ["crewcraft", "crewcraft-server"] {
        let windows = file(package, &["x86_64-pc-windows-gnu"]);
        assert_eq!(named(&windows), ["MinGW-w64 runtime", "GCC runtime library"], "{package}");
        assert!(text_of(&windows, "MinGW-w64 runtime").contains("the mingw-w64 project"));
        assert!(text_of(&windows, "GCC runtime library").contains("under terms of your choice"));
    }
    // Both kinds of phone in one bundle have the same parts, once.
    let phones = file("crewcraft-android", &["aarch64-linux-android", "x86_64-linux-android"]);
    assert_eq!(named(&phones), ["LLVM libunwind", "Android start file"]);
    assert_eq!(phones.matches("\nLLVM libunwind\n").count(), 1);
    assert!(text_of(&phones, "LLVM libunwind").contains("LLVM Exceptions to the Apache 2.0 License"));
    assert!(text_of(&phones, "Android start file").contains("The Android Open Source Project"));
    for target in [LINUX, "aarch64-apple-darwin", "aarch64-apple-ios"] {
        assert!(named(&file("crewcraft", &[target])).is_empty(), "{target}");
    }
}

fn krate(base: &Path, name: &str, license: &str, repository: &str, files: &[(&str, &str)]) -> Linked {
    let dir = base.join(name);
    fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let authors = vec!["Ada Berg <ada@example.org>".to_owned()];
    Linked { name: name.into(), version: "1.0.0".into(), license: license.into(), repository: repository.into(), authors, dir }
}

fn folder(name: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("t467-{name}"));
    let _ = fs::remove_dir_all(&base);
    base
}

#[test]
fn a_crate_brings_all_its_texts_once() {
    let base = folder("texts");
    let one = krate(&base, "one", "MIT", "", &[("LICENSE", "The terms\nof one."), ("src/licensed.rs", "code"), ("tests/LICENSE", "of a test")]);
    let two =
        krate(&base, "two", "MIT", "", &[("LICENSE.md", "The terms of\r\none."), ("vendor/COPYING", "Of a part."), ("LICENSES/ISC.txt", "As ISC.")]);
    let file = notices("program", &[one, two], "").unwrap();
    assert_eq!(file.matches("The terms").count(), 1, "{file}");
    assert!(file.contains("Text 1: one 1.0.0, two 1.0.0\n"), "{file}");
    assert!(file.contains("Of a part.") && file.contains("As ISC."), "{file}");
    assert!(!file.contains("code") && !file.contains("of a test"), "{file}");
}

#[test]
fn a_crate_without_a_text_gets_the_right_one() {
    let base = folder("without");
    let home = "https://example.org/sound";
    let sibling = krate(&base, "sound", "BSD-3-Clause", home, &[("LICENSE", "Copyright of sound.")]);
    let part = krate(&base, "sound-part", "BSD-3-Clause", "https://example.org/sound.git", &[]);
    let file = notices("program", &[sibling.clone(), part.clone()], "").unwrap();
    assert!(file.contains("Text 1: sound 1.0.0, sound-part 1.0.0\n"), "{file}");
    // The same source under another license is not enough.
    let other = krate(&base, "sound-tool", "BSD-2-Clause", home, &[]);
    let error = notices("program", &[sibling, other], "").unwrap_err().to_string();
    assert!(error.contains("sound-tool 1.0.0 (BSD-2-Clause)"), "{error}");
    assert!(notices("program", &[part], "").is_err(), "nothing to take it from");

    let either = krate(&base, "either", "MIT OR Apache-2.0", "", &[]);
    let file = notices("program", &[either], "The Apache terms.").unwrap();
    assert!(file.contains("The Apache terms.") && file.contains("Its authors: Ada Berg.") && !file.contains("ada@"), "{file}");
    let mit = krate(&base, "mit", "MIT", "", &[]);
    let file = notices("program", &[mit], "").unwrap();
    assert!(file.contains("Copyright (c) Ada Berg") && file.contains("Permission is hereby granted"), "{file}");
    // Both are asked for: one text is not enough.
    let both = krate(&base, "both", "MIT AND Unicode-3.0", "", &[]);
    assert!(notices("program", &[both], "The Apache terms.").is_err());
}
