//! T431: the Android app's activity is a class of its own, written as `classes.dex` by the build. Android refuses the
//! whole app when that file and the manifest disagree or the file is not well formed, and the app cannot read a
//! picker's answer from fields that are not there.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::aab::{self, Library};
use xtask::android::{self, Abi};
use xtask::dex;
use xtask::version::Version;

fn word(data: &[u8], at: usize) -> usize {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

/// The file's names, read through its table of strings.
fn names(dex: &[u8]) -> Vec<String> {
    let (count, table) = (word(dex, 0x38), word(dex, 0x3c));
    (0..count)
        .map(|index| {
            let at = word(dex, table + 4 * index);
            let length = usize::from(dex[at]);
            assert_eq!(dex[at + 1 + length], 0);
            String::from_utf8(dex[at + 1..at + 1 + length].to_vec()).unwrap()
        })
        .collect()
}

/// The name of the type at `index` of the table of types.
fn type_name(dex: &[u8], index: usize) -> String {
    names(dex).swap_remove(word(dex, word(dex, 0x44) + 4 * index))
}

#[test]
fn the_manifest_names_the_class_in_the_file() {
    let file = dex::classes();
    let manifest = android::manifest(&Version::parse("0.1.0").unwrap()).unwrap();
    let activity = manifest.split_once("<activity").unwrap().1.split_once("android:name=\"").unwrap().1.split_once('"').unwrap().0;
    let class = word(&file, 0x64);
    assert_eq!(type_name(&file, word(&file, class)), format!("L{};", activity.replace('.', "/")));
    assert_eq!(type_name(&file, word(&file, class + 8)), "Landroid/app/NativeActivity;");
    assert!(manifest.contains(r#"android:hasCode="true""#));
}

#[test]
fn the_file_is_what_android_accepts() {
    let file = dex::classes();
    assert_eq!(word(&file, 0x20), file.len());
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &file[32..]);
    assert_eq!(&file[12..32], digest.as_ref());
    let names = names(&file);
    assert!(names.is_sorted_by(|a, b| a < b), "Android wants the names in order, each once: {names:?}");
}

#[test]
fn the_app_reads_fields_the_class_has() {
    let source = |name: &str| std::fs::read_to_string(format!("{}/../apps/crewcraft-android/src/{name}.rs", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (files, jvm) = (source("files"), source("jvm"));
    let after = files.split("env.get_field(activity, jni_str!(\"").skip(1).chain(jvm.split("env.set_field(activity, jni_str!(\"").skip(1));
    let read: Vec<&str> = after.map(|rest| rest.split_once('"').unwrap().0).collect();
    let names = names(&dex::classes());
    assert!(
        read.contains(&"answer") && read.contains(&"bars") && read.iter().all(|field| names.iter().any(|name| name == field)),
        "{read:?} are not all in {names:?}"
    );
}

/// The activity itself is handed to `runOnUiThread`, so Android must see that it is a `Runnable`.
#[test]
fn the_activity_can_run_on_androids_main_thread() {
    let file = dex::classes();
    let interfaces = word(&file, word(&file, 0x64) + 12);
    assert_eq!(word(&file, interfaces), 1);
    assert_eq!(type_name(&file, usize::from(file[interfaces + 4])), "Ljava/lang/Runnable;");
    assert!(names(&file).iter().any(|name| name == "run"));
}

#[test]
fn the_class_ships_in_the_apk_and_in_the_bundle() {
    let linked = |table: &str| [("AndroidManifest.xml".to_owned(), vec![0]), (table.to_owned(), vec![0])];
    let apk = android::apk_entries(&linked("resources.arsc"), &[], Abi::Aarch64, b"so").unwrap();
    let library = Library { abi: Abi::Aarch64, stripped: b"so".to_vec(), symbols: Vec::new() };
    let bundle = aab::entries(&linked("resources.pb"), &[], &[library]).unwrap();
    for (entries, path) in [(apk, "classes.dex"), (bundle, "base/dex/classes.dex")] {
        assert_eq!(entries.iter().find(|entry| entry.path == path).unwrap().data, dex::classes());
    }
}
