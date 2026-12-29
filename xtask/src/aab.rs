//! `cargo xtask aab`: the Android App Bundle that Google Play takes for a new app instead of an APK. Task T412.
//!
//! A bundle is a zip with the same parts as the APK of [`crate::android`], in another arrangement: the manifest and the
//! resource table as protocol buffers (`aapt2 link --proto-format`), everything under the module folder `base/`, the
//! library for one or more ABIs, and two small protocol buffers of its own that are written here: `BundleConfig.pb`
//! (leave the libraries uncompressed and 16 KiB aligned in the APKs made from it) and `base/native.pb` (which folder
//! holds which ABI). Google Play makes and signs the APKs that phones get. The names of the library's functions go in
//! under `BUNDLE-METADATA/`, so that Play shows readable crash reports; they do not reach a phone.
//!
//! The bundle is written unsigned. The publisher signs it with their upload key and `jarsigner` before uploading it
//! (docs/RELEASE.md), so no key is needed here.
//!
//! Called by: `main.rs`. Calls: [`crate::android`] (the library, the manifest and `aapt2`), the NDK's `llvm-strip`,
//! [`crate::apk::zip`], [`crate::dex`] and the shared helpers of [`crate::dist`].

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::android::{self, APP_CRATE, Abi, LIB_NAME, Sdk};
use crate::apk::{self, ApkEntry, Storage};
use crate::dex;
use crate::dist;
use crate::version::Version;
use crate::{Context, Error, Result};

/// The version of `bundletool` whose rules the bundle follows, which `BundleConfig.pb` must name.
pub const BUNDLETOOL_VERSION: &str = "1.18.3";
/// The largest version code Google Play takes.
pub const MAX_VERSION_CODE: u32 = 2_100_000_000;
/// The folder Google Play reads the libraries' function names from.
pub const SYMBOLS_DIR: &str = "BUNDLE-METADATA/com.android.tools.build.debugsymbols";

pub const USAGE: &str = "\
usage: cargo xtask aab --version <version> [--version-code <number>] --out <dir> [--target aarch64|x86_64]...

Builds the Android app (apps/crewcraft-android) as an Android App Bundle for Google Play and writes
crewcraft-<version>-android.aab into <dir>, unsigned: sign it with your upload key and jarsigner before uploading
it (docs/RELEASE.md). --target may be repeated; without it the bundle holds the library for phones (aarch64).

--version-code is the number Google Play compares: every upload needs a larger one than the last, at most
2100000000. A date version (2026.12.2) needs it; for the older form (0.1.0-beta.1) it is worked out as for the APK.

Needs the same Android SDK and NDK as cargo xtask apk.";

/// The parsed `aab` command line.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub version: Version,
    pub version_code: u32,
    pub out: PathBuf,
    pub abis: Vec<Abi>,
}

/// Parses the arguments after `aab`.
pub fn parse_args(args: &[String]) -> Result<Options> {
    let (mut version, mut code, mut out, mut abis) = (None, None, None, Vec::new());
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let mut value = || rest.next().ok_or_else(|| Error::new(format!("{flag} needs a value\n\n{USAGE}")));
        match flag.as_str() {
            "--version" => version = Some(Version::parse(value()?)?),
            "--version-code" => {
                let text = value()?;
                let number = text.parse::<u32>().ok().filter(|number| (1..=MAX_VERSION_CODE).contains(number));
                code = Some(number.ok_or_else(|| Error::new(format!("--version-code {text:?} must be a number from 1 to {MAX_VERSION_CODE}")))?);
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--target" => {
                let abi = Abi::parse(value()?)?;
                if abis.contains(&abi) {
                    return Err(Error::new(format!("--target {} is given twice", abi.name())));
                }
                abis.push(abi);
            }
            _ => return Err(Error::new(format!("unknown argument {flag:?}\n\n{USAGE}"))),
        }
    }
    let version = version.ok_or_else(|| Error::new(format!("--version is required\n\n{USAGE}")))?;
    let out = out.ok_or_else(|| Error::new(format!("--out is required\n\n{USAGE}")))?;
    let version_code = match code {
        Some(code) => code,
        None if version.is_date() => return Err(Error::new(format!("the date version {version} needs --version-code\n\n{USAGE}"))),
        None => version.android_version_code()?,
    };
    if abis.is_empty() {
        abis.push(Abi::Aarch64);
    }
    Ok(Options { version, version_code, out, abis })
}

/// The asset name, `crewcraft-<version>-android.aab`.
pub fn file_name(version: &Version) -> String {
    format!("crewcraft-{version}-android.aab")
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value > 0x7f {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// A protocol buffer field that holds a number, an enum value or a truth value.
fn number(field: u64, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    varint(field << 3, &mut out);
    varint(value, &mut out);
    out
}

/// A protocol buffer field that holds text or another message.
fn message(field: u64, contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(field << 3 | 2, &mut out);
    varint(contents.len() as u64, &mut out);
    out.extend_from_slice(contents);
    out
}

/// `BundleConfig.pb`: the `bundletool` version, and that the APKs carry the libraries uncompressed at multiples of
/// 16 KiB, as the APK of `cargo xtask apk` does.
pub fn bundle_config() -> Vec<u8> {
    let bundletool = message(2, BUNDLETOOL_VERSION.as_bytes());
    let page_alignment_16k = 2;
    let native_libraries = [number(1, 1), number(2, page_alignment_16k)].concat();
    [message(1, &bundletool), message(2, &message(2, &native_libraries))].concat()
}

/// `base/native.pb`: which ABI each folder of libraries is for.
pub fn native_config(abis: &[Abi]) -> Vec<u8> {
    let folder = |abi: &Abi| {
        let alias = match abi {
            Abi::Aarch64 => 3,
            Abi::X86_64 => 5,
        };
        let targeting = message(1, &number(1, alias));
        message(1, &[message(1, format!("lib/{}", abi.lib_dir()).as_bytes()), message(2, &targeting)].concat())
    };
    abis.iter().flat_map(folder).collect()
}

/// The app library for one ABI: what phones get, and the same library with its function names.
pub struct Library {
    pub abi: Abi,
    pub stripped: Vec<u8>,
    pub symbols: Vec<u8>,
}

/// The bundle's entries, in order. `linked` is what `aapt2 link --proto-format --output-to-dir` wrote, as
/// `(path, contents)`; it must hold `AndroidManifest.xml` and `resources.pb`, and otherwise only files under `res/`.
pub fn entries(linked: &[(String, Vec<u8>)], licenses: &[(String, Vec<u8>)], libraries: &[Library]) -> Result<Vec<ApkEntry>> {
    let entry = |path: String, data: &[u8]| ApkEntry::new(path, data, Storage::Deflated);
    let mut linked: Vec<&(String, Vec<u8>)> = linked.iter().collect();
    linked.sort();
    let mut take = |name: &str| {
        let at = linked.iter().position(|(path, _)| path == name).ok_or_else(|| Error::new(format!("aapt2 did not write {name}")))?;
        Ok::<_, Error>(linked.remove(at))
    };
    let (_, manifest) = take("AndroidManifest.xml")?;
    let (_, resources) = take("resources.pb")?;
    let abis: Vec<Abi> = libraries.iter().map(|library| library.abi).collect();
    let mut entries = vec![
        entry("BundleConfig.pb".to_owned(), &bundle_config()),
        entry("base/manifest/AndroidManifest.xml".to_owned(), manifest),
        entry("base/resources.pb".to_owned(), resources),
        entry("base/native.pb".to_owned(), &native_config(&abis)),
        entry("base/dex/classes.dex".to_owned(), &dex::classes()),
    ];
    for (path, data) in linked {
        if !path.starts_with("res/") {
            return Err(Error::new(format!("aapt2 wrote an unexpected file {path}")));
        }
        entries.push(entry(format!("base/{path}"), data));
    }
    entries.extend(licenses.iter().map(|(name, data)| entry(format!("base/assets/licenses/{name}"), data)));
    for library in libraries {
        entries.push(entry(format!("base/{}", android::library_path(library.abi)), &library.stripped));
        entries.push(entry(format!("{SYMBOLS_DIR}/{}/lib{LIB_NAME}.so.sym", library.abi.lib_dir()), &library.symbols));
    }
    Ok(entries)
}

/// Splits the library cargo built, which still has its function names, into what phones get and the names.
fn split_symbols(sdk: &Sdk, work: &Path, abi: Abi, built: &[u8]) -> Result<Library> {
    let input = work.join(format!("{}.so", abi.name()));
    fs::write(&input, built).context(|| format!("writing {}", input.display()))?;
    let run = |tool: &str, option: &str, extension: &str| {
        let output = input.with_extension(extension);
        android::run_tool(Command::new(sdk.llvm_bin.join(tool)).arg(option).arg("-o").arg(&output).arg(&input), tool)?;
        dist::read(&output)
    };
    let symbols = run("llvm-strip", "--strip-debug", "sym")?;
    let stripped = run("llvm-strip", "--strip-all", "stripped")?;
    Ok(Library { abi, stripped, symbols })
}

/// Runs `aab`: builds the library for each ABI, compiles the resources and writes the bundle into the output folder.
pub fn run(options: &Options) -> Result<()> {
    let root = dist::workspace_root()?;
    let epoch = dist::source_date_epoch(&root)?;
    let sdk = Sdk::locate()?;
    let work = dist::work_dir(&root, "android-bundle")?;
    let mut libraries = Vec::new();
    for &abi in &options.abis {
        let built = android::cargo_build(&root, &sdk, abi, epoch, false, &options.version, "none")?;
        let library = split_symbols(&sdk, &work, abi, &built)?;
        let needed = android::check_library(&library.stripped, abi)?;
        println!("   lib{LIB_NAME}.so links {}", needed.join(", "));
        libraries.push(library);
    }
    let svg = dist::read(&root.join("assets/icon/crewcraft.svg"))?;
    let manifest = android::manifest_with_code(&options.version, options.version_code);
    // Without --exclude-sources the resource table would name this machine's folders.
    let linked = android::aapt2(&sdk, &work, &manifest, &svg, &["--proto-format", "--exclude-sources"])?;
    let triples: Vec<&str> = options.abis.iter().map(|abi| abi.triple()).collect();
    let licenses = dist::license_files(&root, APP_CRATE, &triples, false)?;
    let bundle = apk::zip(&entries(&linked, &licenses, &libraries)?, epoch)?;
    fs::create_dir_all(&options.out).context(|| format!("creating {}", options.out.display()))?;
    dist::write_asset(&options.out, &file_name(&options.version), &bundle.to_bytes(), false)?;
    println!("   version code {}; not signed: sign it with your upload key (docs/RELEASE.md)", options.version_code);
    Ok(())
}
