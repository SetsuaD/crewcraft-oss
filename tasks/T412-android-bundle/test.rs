//! T412: the Android App Bundle for Google Play. Checks the parts of `cargo xtask aab` that need no Android SDK: the
//! command line, the bundle's layout, and its two protocol buffers, which a reader written for this test takes apart.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::aab::{self, Library};
use xtask::android::{self, Abi};
use xtask::version::Version;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

/// A protocol buffer field: its number, and its contents or its value.
#[derive(Debug, PartialEq)]
enum Field {
    Number(u64, u64),
    Bytes(u64, Vec<u8>),
}

fn varint(data: &mut &[u8]) -> u64 {
    let mut value = 0;
    for shift in 0.. {
        let (first, rest) = data.split_first().unwrap();
        *data = rest;
        value |= u64::from(first & 0x7f) << (7 * shift);
        if first & 0x80 == 0 {
            break;
        }
    }
    value
}

fn fields(mut data: &[u8]) -> Vec<Field> {
    let mut fields = Vec::new();
    while !data.is_empty() {
        let key = varint(&mut data);
        match key & 7 {
            0 => fields.push(Field::Number(key >> 3, varint(&mut data))),
            2 => {
                let len = varint(&mut data) as usize;
                fields.push(Field::Bytes(key >> 3, data[..len].to_vec()));
                data = &data[len..];
            }
            other => panic!("wire type {other}"),
        }
    }
    fields
}

/// The message or text in the only field `number`.
fn inside(data: &[u8], number: u64) -> Vec<u8> {
    let found: Vec<Vec<u8>> =
        fields(data).into_iter().filter_map(|field| if let Field::Bytes(n, bytes) = field { (n == number).then_some(bytes) } else { None }).collect();
    let [only] = found.as_slice() else { panic!("field {number} is there {} times", found.len()) };
    only.clone()
}

fn linked() -> Vec<(String, Vec<u8>)> {
    [("resources.pb", "table"), ("res/mipmap-mdpi-v4/crewcraft.png", "icon"), ("AndroidManifest.xml", "manifest")]
        .map(|(path, data)| (path.to_owned(), data.as_bytes().to_vec()))
        .to_vec()
}

fn library(abi: Abi) -> Library {
    Library { abi, stripped: b"code".to_vec(), symbols: b"code and names".to_vec() }
}

#[test]
fn the_version_code_is_the_publishers_and_a_date_version_needs_one() {
    let given = aab::parse_args(&args(&["--version", "2026.12.2", "--version-code", "7", "--out", "dist"])).unwrap();
    assert_eq!((given.version_code, given.abis.as_slice()), (7, [Abi::Aarch64].as_slice()), "phones by default");
    assert!(android::manifest_with_code(&given.version, 7).contains(r#"android:versionCode="7""#));
    let older = Version::parse("0.1.0-beta.1").unwrap();
    let worked_out = aab::parse_args(&args(&["--version", "0.1.0-beta.1", "--out", "dist"])).unwrap();
    assert_eq!(worked_out.version_code, older.android_version_code().unwrap(), "as for the APK");

    for wrong in [
        vec!["--version", "2026.12.2", "--out", "dist"],
        vec!["--version", "2026.12.2", "--version-code", "0", "--out", "dist"],
        vec!["--version", "2026.12.2", "--version-code", "2100000001", "--out", "dist"],
        vec!["--version", "2026.12.2", "--version-code", "7"],
        vec!["--version", "0.1.0", "--out", "dist", "--target", "x86_64", "--target", "x86_64"],
    ] {
        assert!(aab::parse_args(&args(&wrong)).is_err(), "{wrong:?}");
    }
}

#[test]
fn everything_is_where_google_play_looks_for_it() {
    let licenses = [("NOTICE".to_owned(), b"notice".to_vec())];
    let entries = aab::entries(&linked(), &licenses, &[library(Abi::Aarch64), library(Abi::X86_64)]).unwrap();
    let data = |path: &str| entries.iter().find(|entry| entry.path == path).unwrap_or_else(|| panic!("{path} is missing")).data.as_slice();
    assert_eq!(data("base/manifest/AndroidManifest.xml"), b"manifest");
    assert_eq!(data("base/resources.pb"), b"table");
    assert_eq!(data("base/res/mipmap-mdpi-v4/crewcraft.png"), b"icon");
    assert_eq!(data("base/assets/licenses/NOTICE"), b"notice");
    for folder in ["arm64-v8a", "x86_64"] {
        assert_eq!(data(&format!("base/lib/{folder}/libcrewcraft_android.so")), b"code");
        let names = format!("BUNDLE-METADATA/com.android.tools.build.debugsymbols/{folder}/libcrewcraft_android.so.sym");
        assert_eq!(data(&names), b"code and names");
    }
    assert_eq!(data("BundleConfig.pb"), aab::bundle_config());
    assert_eq!(data("base/native.pb"), aab::native_config(&[Abi::Aarch64, Abi::X86_64]));
}

#[test]
fn what_aapt2_should_not_write_stops_the_build() {
    let without = |name: &str| linked().into_iter().filter(|(path, _)| path != name).collect::<Vec<_>>();
    assert!(aab::entries(&without("resources.pb"), &[], &[library(Abi::Aarch64)]).is_err());
    assert!(aab::entries(&without("AndroidManifest.xml"), &[], &[library(Abi::Aarch64)]).is_err());
    let mut more = linked();
    more.push(("classes.dex".to_owned(), Vec::new()));
    assert!(aab::entries(&more, &[], &[library(Abi::Aarch64)]).is_err());
}

#[test]
fn the_apks_carry_uncompressed_libraries_on_16_kib_pages() {
    // BundleConfig { bundletool = 1 { version = 2 }, optimizations = 2 { uncompress_native_libraries = 2 {
    // enabled = 1, alignment = 2 (PAGE_ALIGNMENT_16K = 2) } } }
    let config = aab::bundle_config();
    assert_eq!(inside(&inside(&config, 1), 2), aab::BUNDLETOOL_VERSION.as_bytes());
    assert_eq!(fields(&inside(&inside(&config, 2), 2)), [Field::Number(1, 1), Field::Number(2, 2)]);
}

#[test]
fn each_library_folder_names_its_abi() {
    // NativeLibraries { directory = 1 { path = 1, targeting = 2 { abi = 1 { alias = 1 } } } }, repeated;
    // ARM64_V8A = 3, X86_64 = 5
    let config = aab::native_config(&[Abi::Aarch64, Abi::X86_64]);
    let folders: Vec<(String, Vec<Field>)> = fields(&config)
        .into_iter()
        .map(|field| {
            let Field::Bytes(1, folder) = field else { panic!("{field:?}") };
            (String::from_utf8(inside(&folder, 1)).unwrap(), fields(&inside(&inside(&folder, 2), 1)))
        })
        .collect();
    assert_eq!(folders, [("lib/arm64-v8a".to_owned(), vec![Field::Number(1, 3)]), ("lib/x86_64".to_owned(), vec![Field::Number(1, 5)])]);
}
