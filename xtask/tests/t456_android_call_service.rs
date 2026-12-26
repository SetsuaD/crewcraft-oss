//! T456: a call goes on when another app is in front. Android wants a service for that, a class of the app's own that the
//! build writes into `classes.dex`. Android refuses the whole app when the file's tables are not in order, and ends it
//! when it starts a service the manifest or the file does not have.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::version::Version;
use xtask::{android, dex};

fn number(dex: &[u8], at: usize, bytes: usize) -> usize {
    dex[at..at + bytes].iter().rev().fold(0, |value, &byte| value << 8 | usize::from(byte))
}

/// A table named in the header at `header`: its entries, as numbers of these sizes.
fn table(dex: &[u8], header: usize, sizes: &[usize]) -> Vec<Vec<usize>> {
    let (count, start) = (number(dex, header, 4), number(dex, header + 4, 4));
    let entry = |index: usize| {
        let mut at = start + index * sizes.iter().sum::<usize>();
        let mut read = |&size: &usize| {
            at += size;
            number(dex, at - size, size)
        };
        sizes.iter().map(&mut read).collect()
    };
    (0..count).map(entry).collect()
}

struct Read {
    types: Vec<String>,
    names: Vec<String>,
    /// Class, name and shape of each method, as places.
    methods: Vec<[usize; 3]>,
    fields: Vec<[usize; 3]>,
    /// Class and parent.
    classes: Vec<[usize; 2]>,
}

fn read(dex: &[u8]) -> Read {
    let text = |at: usize| String::from_utf8(dex[at + 1..at + 1 + usize::from(dex[at])].to_vec()).unwrap();
    let names: Vec<String> = table(dex, 0x38, &[4]).iter().map(|row| text(row[0])).collect();
    let types = table(dex, 0x40, &[4]).iter().map(|row| names[row[0]].clone()).collect();
    let member = |row: &Vec<usize>| [row[0], row[2], row[1]];
    Read {
        types,
        names,
        fields: table(dex, 0x50, &[2, 2, 4]).iter().map(member).collect(),
        methods: table(dex, 0x58, &[2, 2, 4]).iter().map(member).collect(),
        classes: table(dex, 0x60, &[4; 8]).iter().map(|row| [row[0], row[2]]).collect(),
    }
}

#[test]
fn the_tables_are_in_the_order_android_wants() {
    let read = read(&dex::classes());
    assert!(read.types.is_sorted_by(|a, b| a < b), "{:?}", read.types);
    assert!(read.fields.is_sorted_by(|a, b| a < b), "{:?}", read.fields);
    assert!(read.methods.is_sorted_by(|a, b| a < b), "{:?}", read.methods);
}

#[test]
fn the_manifest_names_the_service_in_the_file() {
    let manifest = android::manifest(&Version::parse("0.1.0").unwrap()).unwrap();
    let service = manifest.split_once("<service").unwrap().1.split_once("/>").unwrap().0;
    let class = service.split_once("android:name=\"").unwrap().1.split_once('"').unwrap().0;
    for part in [r#"android:exported="false""#, r#"android:foregroundServiceType="microphone""#, r#"android:stopWithTask="true""#] {
        assert!(service.contains(part), "{service}");
    }
    for permission in ["FOREGROUND_SERVICE", "FOREGROUND_SERVICE_MICROPHONE", "POST_NOTIFICATIONS"] {
        assert!(manifest.contains(&format!(r#"<uses-permission android:name="android.permission.{permission}" />"#)), "{permission}");
    }

    let read = read(&dex::classes());
    let place = |name: &str| read.types.iter().position(|other| other == name).unwrap();
    let own = place(&format!("L{};", class.replace('.', "/")));
    assert!(read.classes.contains(&[own, place("Landroid/app/Service;")]));
    let methods: Vec<&str> = read.methods.iter().filter(|method| method[0] == own).map(|method| read.names[method[1]].as_str()).collect();
    assert_eq!(methods, ["<init>", "onBind", "onStartCommand"]);
}

#[test]
fn the_app_uses_the_class_and_the_field_that_are_there() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../apps/crewcraft-android/src/sound.rs")).unwrap();
    assert!(source.contains(&format!("const CALL_SERVICE: &str = \"{}\";", dex::CALL_SERVICE)));
    let read = read(&dex::classes());
    let place = |name: &str| read.types.iter().position(|other| other == name).unwrap();
    let field = [place(&format!("L{};", dex::ACTIVITY.replace('.', "/"))), read.names.iter().position(|name| name == "call").unwrap()];
    let used = source.matches(r#"jni_str!("call"), jni_sig!("Landroid/app/Service;")"#).count();
    assert!(used == 2 && read.fields.contains(&[field[0], field[1], place("Landroid/app/Service;")]), "{:?}", read.fields);
}
