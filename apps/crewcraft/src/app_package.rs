//! The newer version of the app that this app gets from its server (docs/REQUIREMENTS.md 2.21; task T599).
//!
//! Owns: `Fetch`, which gets the signed manifest, checks it with the release keys this build trusts, and then gets the
//! package a part at a time into the folder `app-update` of the app's data folder, checking it as it comes. A package that
//! came partly before the app ended or lost its connection goes on where it was; one that is there is only checked again.
//! Taken are only releases of CrewCraft, of the version the server spoke of, newer than this one. Called by: `worker.rs`,
//! when no file of the person's is on its way and they are in no call. Calls: `SignedInSession`. Does not own: putting the
//! new version in place of this one (`app_install`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crewcraft_proto::app_update::{PackagePart, Piece};
use crewcraft_proto::request::MAX_CHUNK;
use crewcraft_update::ed25519::{ReleaseKeys, pinned_release_keys};
use crewcraft_update::{Artifact, ArtifactVerifier, Kind, MAX_MANIFEST_BYTES, Version, open_release};

use crate::lab_client::LabError;
use crate::signed_in::SignedInSession;
use crate::transfers::{FIRST_PART, next_part};

/// The folder in the app's data folder.
pub const FOLDER: &str = "app-update";
const PRODUCT: &str = "crewcraft";
/// What the name of a package ends in until all of it is there.
const COMING: &str = ".part";
const MAX_SIGNATURE: u32 = 1024;

/// Which packages this app can put in its own place, and where it keeps one until then.
#[derive(Debug, Clone)]
pub struct Place {
    folder: PathBuf,
    platform: String,
    keys: ReleaseKeys,
}

impl Place {
    /// For an app with its data in `dir`, on what releases call `platform`, such as `linux-x64`, that trusts the release keys
    /// of this build.
    pub fn new(dir: &Path, platform: &str) -> Option<Self> {
        Some(Self::with_keys(dir, platform, pinned_release_keys().ok()?))
    }

    /// `new` with other release keys (tests).
    pub fn with_keys(dir: &Path, platform: &str, keys: ReleaseKeys) -> Self {
        Self { folder: dir.join(FOLDER), platform: platform.to_owned(), keys }
    }

    /// Remove what is left of an update. What another program still uses stays for the next time.
    pub(crate) fn clear(&self) {
        if self.folder.exists() {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

/// A package that is all there and was what the release says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub version: String,
    pub path: PathBuf,
    pub artifact: Artifact,
}

impl Package {
    /// Whether it still is, which is looked at again right before it is installed.
    pub fn check(&self) -> io::Result<()> {
        let mut check = ArtifactVerifier::new(&self.artifact);
        read_through(&self.path, &mut check)?;
        check.finish().map_err(io::Error::other)
    }
}

/// Feed the file at `path` to `check`; how long it is.
fn read_through(path: &Path, check: &mut ArtifactVerifier) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let (mut chunk, mut length) = (vec![0; MAX_CHUNK], 0);
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            return Ok(length);
        }
        check.update(&chunk[..read]).map_err(io::Error::other)?;
        length += read as u64;
    }
}

/// What there is of a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageNews {
    /// On its way, this many percent of it.
    Coming(u8),
    Ready(Package),
    /// It cannot be had here.
    Gone,
}

/// Why getting it ended.
#[derive(Debug)]
pub(crate) enum Stop {
    /// The server refused, or the connection was lost: `step` goes on where it was.
    Lab(LabError),
    /// It could not be written on this computer.
    Here(io::Error),
    /// It is not what this app takes, and would not be the next time either.
    Wrong(String),
}

impl From<LabError> for Stop {
    fn from(error: LabError) -> Self {
        Self::Lab(error)
    }
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        Self::Here(error)
    }
}

/// One version on its way.
pub(crate) struct Fetch {
    place: Place,
    current: Version,
    pub(crate) version: String,
    package: Option<Incoming>,
    /// How large the next part is.
    part: usize,
    /// Some of it was there before, so wrong bytes may be the fault of this computer.
    resumed: bool,
}

struct Incoming {
    artifact: Artifact,
    file: File,
    check: ArtifactVerifier,
    offset: u64,
}

impl Fetch {
    /// Get `version`, for an app that is `current`.
    pub(crate) fn new(place: &Place, current: &str, version: &str) -> Option<Self> {
        let current = Version::parse(current)?;
        (Version::parse(version)? > current).then(|| Self {
            place: place.clone(),
            current,
            version: version.to_owned(),
            package: None,
            part: FIRST_PART,
            resumed: false,
        })
    }

    /// Get the next part of it.
    pub(crate) fn step(&mut self, session: &mut SignedInSession) -> Result<PackageNews, Stop> {
        let Some(mut incoming) = self.package.take() else { return self.begin(session) };
        let left = incoming.artifact.size - incoming.offset;
        let (most, started) = (left.min(self.part as u64) as u32, Instant::now());
        let bytes = match self.ask(session, Piece::Package, incoming.offset, most) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.package = Some(incoming);
                return Err(error);
            }
        };
        self.part = next_part(self.part, started.elapsed());
        if bytes.is_empty() {
            return Err(self.wrong("the package ends too early"));
        }
        incoming.check.update(&bytes).map_err(|error| self.wrong(&error))?;
        incoming.file.write_all(&bytes)?;
        incoming.offset += bytes.len() as u64;
        self.now(incoming)
    }

    /// Where it stands with `incoming` as it is.
    fn now(&mut self, incoming: Incoming) -> Result<PackageNews, Stop> {
        let Incoming { artifact, offset, .. } = &incoming;
        if *offset < artifact.size {
            let percent = (offset.saturating_mul(100) / artifact.size) as u8;
            self.package = Some(incoming);
            return Ok(PackageNews::Coming(percent));
        }
        let Incoming { artifact, file, check, .. } = incoming;
        check.finish().map_err(|error| self.wrong(&error))?;
        file.sync_all()?;
        drop(file);
        let path = self.path(&artifact);
        fs::rename(coming(&path), &path)?;
        Ok(PackageNews::Ready(Package { version: self.version.clone(), path, artifact }))
    }

    fn path(&self, artifact: &Artifact) -> PathBuf {
        self.place.folder.join(&self.version).join(&artifact.file)
    }

    /// The release as it was signed, and what is there of its package already.
    fn begin(&mut self, session: &mut SignedInSession) -> Result<PackageNews, Stop> {
        let manifest = self.ask(session, Piece::Manifest, 0, MAX_MANIFEST_BYTES as u32)?;
        let signature = self.ask(session, Piece::Signature, 0, MAX_SIGNATURE)?;
        let release = open_release(&manifest, &signature, &self.place.keys).map_err(|error| self.wrong(&error))?;
        if release.product != PRODUCT || release.version.to_string() != self.version || release.version <= self.current {
            return Err(self.wrong("the server sent another release than the one it spoke of"));
        }
        let artifact = release.artifact(Kind::Desktop, &self.place.platform).cloned();
        let artifact = artifact.ok_or_else(|| self.wrong(&format!("it has no package for {}", self.place.platform)))?;

        let path = self.path(&artifact);
        self.clear_others();
        let folder = self.place.folder.join(&self.version);
        for folder in [&self.place.folder, &folder] {
            crate::device_store::create_private_dir(folder).map_err(|error| io::Error::other(format!("{error:?}")))?;
        }
        let package = Package { version: self.version.clone(), path: path.clone(), artifact };
        if path.exists() {
            if package.check().is_ok() {
                return Ok(PackageNews::Ready(package));
            }
            fs::remove_file(&path)?;
        }
        let artifact = package.artifact;
        let mut check = ArtifactVerifier::new(&artifact);
        let there = coming(&path);
        let offset = match read_through(&there, &mut check) {
            Ok(length) => length,
            Err(_) => {
                let _ = fs::remove_file(&there);
                check = ArtifactVerifier::new(&artifact);
                0
            }
        };
        let file = OpenOptions::new().append(true).create(true).open(&there)?;
        self.resumed = offset > 0;
        self.now(Incoming { artifact, file, check, offset })
    }

    /// Other versions are of no use any more.
    fn clear_others(&self) {
        for entry in fs::read_dir(&self.place.folder).into_iter().flatten().flatten() {
            if entry.file_name().to_str() != Some(&self.version) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn ask(&self, session: &mut SignedInSession, piece: Piece, offset: u64, length: u32) -> Result<Vec<u8>, Stop> {
        let part = PackagePart { piece, platform: self.place.platform.clone(), version: self.version.clone(), offset, length };
        Ok(session.app_part(part)?)
    }

    /// Nothing of a release that does not check out is kept.
    fn wrong(&self, why: &(impl std::fmt::Display + ?Sized)) -> Stop {
        self.place.clear();
        let why = format!("CrewCraft {} from the server is not used: {why}", self.version);
        if self.resumed { Stop::Here(io::Error::other(why)) } else { Stop::Wrong(why) }
    }
}

/// Where the package at `path` is until all of it is there.
fn coming(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(COMING);
    PathBuf::from(name)
}
