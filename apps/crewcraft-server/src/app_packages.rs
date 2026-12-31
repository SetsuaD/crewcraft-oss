//! The releases of the app this server hands out itself (docs/REQUIREMENTS.md 2.21, docs/SERVER.md; task T598).
//!
//! Owns: the folder `app-releases` in the data directory, with one folder for each version: the signed manifest, its
//! signature and the desktop packages it lists. [`add`] puts one there after checking the signature and every package,
//! all at once or not at all; [`newest`] and [`part`] read them, from the disk each time, so that a version counts as soon
//! as it is there and stops counting when its folder is taken away. Each app checks the signature and the package again.
//! Called by: `main.rs` (`app-release`), and `app_releases` for the apps' questions. Calls: `crewcraft-update`.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crewcraft_proto::app_update::{PackagePart, Piece};
use crewcraft_update::{Artifact, ArtifactVerifier, Kind, MAX_MANIFEST_BYTES, Release, SignatureCheck, Version, open_release, parse_manifest};

use crate::backup::{create_dir, new_file};
use crate::server_install::read_file;

/// The folder in the data directory.
pub const FOLDER: &str = "app-releases";
/// The name every manifest of CrewCraft has as its product.
const PRODUCT: &str = "crewcraft";
const MANIFEST: &str = "release.toml";
const SIGNATURE: &str = "release.toml.sig";
/// How the manifest is called in the folder a release comes in, and what its signature adds to that.
const MANIFEST_END: &str = ".release.toml";
const SIGNATURE_END: &str = ".sig";
const MAX_SIGNATURE: u64 = 1024;
const CHUNK: usize = 256 * 1024;

/// What [`add`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub version: Version,
    /// The platforms whose apps can get this version here, and those whose package was not in the folder.
    pub platforms: Vec<String>,
    pub missing: Vec<String>,
}

/// Check the release in the folder `from` with `keys` and keep it in the data directory `data`. Nothing is kept of one that
/// does not check out, or that is there already.
pub fn add(data: &Path, from: &Path, keys: &dyn SignatureCheck) -> io::Result<Added> {
    let manifest_path = manifest_in(from)?;
    let manifest = read_file(&manifest_path, MAX_MANIFEST_BYTES as u64, false).map_err(|error| about(&manifest_path, &error))?;
    let mut signature_path = manifest_path.clone().into_os_string();
    signature_path.push(SIGNATURE_END);
    let signature_path = PathBuf::from(signature_path);
    let signature = read_file(&signature_path, MAX_SIGNATURE, false).map_err(|error| about(&signature_path, &error))?;
    let release = open_release(&manifest, &signature, keys).map_err(|error| about(&manifest_path, &error))?;
    if release.product != PRODUCT {
        return Err(about(&manifest_path, &"this is a release of something else"));
    }
    let folder = data.join(FOLDER);
    if !folder.is_dir() {
        create_dir(&folder)?;
    }
    let kept = folder.join(release.version.to_string());
    if kept.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("the server has version {} already", release.version)));
    }
    // A name that no version has, so that what is not whole yet is never read.
    let coming = folder.join(format!("{}~coming", release.version));
    if coming.exists() {
        fs::remove_dir_all(&coming)?;
    }
    create_dir(&coming)?;
    let added = take_over(&release, from, &coming).and_then(|added| {
        write(&coming.join(MANIFEST), &manifest)?;
        write(&coming.join(SIGNATURE), &signature)?;
        fs::rename(&coming, &kept)?;
        Ok(added)
    });
    if added.is_err() {
        let _ = fs::remove_dir_all(&coming);
    }
    added
}

/// The one manifest in `from`.
fn manifest_in(from: &Path) -> io::Result<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(from).map_err(|error| about(from, &error))? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|name| name.ends_with(MANIFEST_END)) {
            found.push(entry.path());
        }
    }
    match (found.pop(), found.pop()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(about(from, &format!("no file here ends in {MANIFEST_END}"))),
        (Some(_), Some(_)) => Err(about(from, &format!("more than one file here ends in {MANIFEST_END}"))),
    }
}

/// Copy the desktop packages of `release` that are in `from` to `to`, checking each on its way.
fn take_over(release: &Release, from: &Path, to: &Path) -> io::Result<Added> {
    let mut added = Added { version: release.version.clone(), platforms: Vec::new(), missing: Vec::new() };
    for artifact in release.artifacts.iter().filter(|artifact| artifact.kind == Kind::Desktop) {
        let path = from.join(&artifact.file);
        if !path.exists() {
            added.missing.push(artifact.platform.clone());
            continue;
        }
        copy(artifact, &path, &to.join(&artifact.file)).map_err(|error| about(&path, &error))?;
        added.platforms.push(artifact.platform.clone());
    }
    if added.platforms.is_empty() {
        return Err(about(from, &"none of the release's desktop packages is here"));
    }
    Ok(added)
}

fn copy(artifact: &Artifact, from: &Path, to: &Path) -> io::Result<()> {
    let (mut source, mut target) = (File::open(from)?, new_file(to)?);
    let mut check = ArtifactVerifier::new(artifact);
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = source.read(&mut chunk)?;
        let Some(bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else { break };
        check.update(bytes).map_err(io::Error::other)?;
        target.write_all(bytes)?;
    }
    check.finish().map_err(io::Error::other)?;
    target.sync_all()
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = new_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn about(path: &Path, what: &dyn std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{}: {what}", path.display()))
}

/// The newest version the server has for the desktop apps on `system` (`std::env::consts::OS` there), and the oldest version
/// that release still accepts.
pub(crate) fn newest(data: &Path, system: &str) -> Option<(Version, Version)> {
    let is_for = |artifact: &Artifact| artifact.kind == Kind::Desktop && artifact.platform.starts_with(system);
    let releases = fs::read_dir(data.join(FOLDER)).ok()?.flatten().filter_map(|entry| held(data, entry.file_name().to_str()?));
    releases
        .filter(|(folder, release)| release.artifacts.iter().any(|artifact| is_for(artifact) && folder.join(&artifact.file).is_file()))
        .map(|(_, release)| (release.version, release.min_client))
        .max()
}

/// The release `version` and its folder, when the server has it.
fn held(data: &Path, version: &str) -> Option<(PathBuf, Release)> {
    // Only what a version is written like becomes the name of a folder.
    let folder = data.join(FOLDER).join(Version::parse(version)?.to_string());
    let manifest = read_file(&folder.join(MANIFEST), MAX_MANIFEST_BYTES as u64, false).ok()?;
    let release = parse_manifest(std::str::from_utf8(&manifest).ok()?).ok()?;
    Some((folder, release))
}

/// The bytes that `part` asks for, none from the end on; `None` when the server does not have that.
pub(crate) fn part(data: &Path, part: &PackagePart) -> Option<Vec<u8>> {
    let (folder, release) = held(data, &part.version)?;
    let name = match part.piece {
        Piece::Manifest => MANIFEST,
        Piece::Signature => SIGNATURE,
        Piece::Package => &release.artifact(Kind::Desktop, &part.platform)?.file,
    };
    let mut file = File::open(folder.join(name)).ok()?;
    file.seek(SeekFrom::Start(part.offset)).ok()?;
    let mut bytes = Vec::new();
    file.take(u64::from(part.length)).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
