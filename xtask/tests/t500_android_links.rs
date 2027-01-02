//! T500: the Android app opens links to rooms and messages as well as invitations, also while it runs: the activity's own
//! class keeps the intent that Android hands to `onNewIntent`, where the Rust code finds it.
#![allow(clippy::unwrap_used)]

use xtask::version::Version;
use xtask::{android, dex};

/// The rows of the table whose size and place stand at `at` in the header; `widths` are the bytes of a row's numbers.
fn table(dex: &[u8], at: usize, widths: &[usize]) -> Vec<Vec<usize>> {
    let number = |at: usize, width: usize| dex[at..at + width].iter().rev().fold(0, |sum, byte| sum << 8 | usize::from(*byte));
    let mut from = number(at + 4, 4);
    let mut take = |width: &usize| {
        from += width;
        number(from - width, *width)
    };
    (0..number(at, 4)).map(|_| widths.iter().map(&mut take).collect()).collect()
}

#[test]
fn each_kind_of_link_opens_the_app_and_nothing_else_does() {
    let manifest = android::manifest(&Version::parse("0.1.0").unwrap()).unwrap();
    let hosts: Vec<&str> =
        manifest.split(r#"<data android:scheme="crewcraft" android:host=""#).skip(1).map(|rest| rest.split_once('"').unwrap().0).collect();
    assert_eq!(hosts, ["enroll", "open", "share"]);
    assert_eq!(manifest.matches("<data ").count(), 3);
    assert!(manifest.contains(r#"android:launchMode="singleTask""#), "a link goes to the app that runs");
}

#[test]
fn a_link_opened_while_the_app_runs_is_kept_where_the_app_looks() {
    let file = dex::classes();
    let names: Vec<String> = table(&file, 0x38, &[4])
        .iter()
        .map(|row| String::from_utf8(file[row[0] + 1..row[0] + 1 + usize::from(file[row[0]])].to_vec()).unwrap())
        .collect();
    let types: Vec<&str> = table(&file, 0x40, &[4]).iter().map(|row| names[row[0]].as_str()).collect();
    let own = format!("L{};", dex::ACTIVITY.replace('.', "/"));
    let member = |at: usize, name: &str| {
        let rows = table(&file, at, &[2, 2, 4]);
        let place = rows.iter().position(|row| types[row[0]] == own && names[row[2]] == name).unwrap();
        (place, rows[place][1])
    };
    let (opened, kind) = member(0x50, "opened");
    assert_eq!(types[kind], "Landroid/content/Intent;");
    // It overrides Android's: one intent, nothing back.
    let shape = &table(&file, 0x48, &[4, 4, 4])[member(0x58, "onNewIntent").1];
    assert_eq!((names[shape[0]].as_str(), types[shape[1]]), ("VL", "V"));
    // iput-object v1 (the intent), v0 (the activity), opened; return-void
    let code = [0x5b, 0x01, u8::try_from(opened).unwrap(), 0, 0x0e, 0];
    assert_eq!(file.windows(code.len()).filter(|part| *part == code).count(), 1);

    // It is there before Android's own onCreate, which starts the Rust code: iput-object v1, v0, restored; invoke-super {v0, v1}
    let restored = member(0x50, "restored");
    assert_eq!(types[restored.1], "Landroid/os/Bundle;");
    let own_create = member(0x58, "onCreate").0;
    let androids =
        table(&file, 0x58, &[2, 2, 4]).iter().position(|row| types[row[0]] == "Landroid/app/NativeActivity;" && names[row[2]] == "onCreate");
    assert_ne!(androids, Some(own_create));
    let code = [0x5b, 0x01, u8::try_from(restored.0).unwrap(), 0, 0x6f, 0x20, u8::try_from(androids.unwrap()).unwrap(), 0, 0x10, 0, 0x0e, 0];
    assert_eq!(file.windows(code.len()).filter(|part| *part == code).count(), 1);

    // The class has every field its code uses: one static, then its own, each as the steps from the one before and its access.
    let class = table(&file, 0x60, &[4; 8]).into_iter().find(|row| types[row[0]] == own).unwrap();
    let listed = usize::from(file[class[6]]) + usize::from(file[class[6] + 1]);
    assert_eq!(listed, table(&file, 0x50, &[2, 2, 4]).iter().filter(|row| types[row[0]] == own).count());

    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../apps/crewcraft-android/src/jvm.rs")).unwrap();
    assert!(source.contains(r#"get_field(activity, jni_str!("opened"), jni_sig!("Landroid/content/Intent;"))"#));
    assert!(source.contains(r#"get_field(&activity, jni_str!("restored"), jni_sig!("Landroid/os/Bundle;"))"#));
}
