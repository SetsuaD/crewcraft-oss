//! The versions of the app this server's people should have (docs/REQUIREMENTS.md 2.21, docs/SERVER.md; task T413a):
//! `apps.toml` in the data directory, and what an app that says its platform and version is told.
//!
//! Owns: reading `apps.toml` ([`parse`]), and [`AppReleases::offer`]. The file is read again for each question, so a
//! new version counts at once, without a restart. A file that does not check out stops the server when it starts;
//! while it runs, what the file said before goes on and the reason is written to standard error once. A platform the file
//! says nothing about has the newest version that the server hands out itself (`app_packages`, task T598).
//! Called by: `main.rs` (`serve`) and `lab_runtime`, which gives it to every device session.
//!
//! ```toml
//! [windows]                               # or macos, linux, android, ios
//! newest = "2026.12.26"                   # an app older than this is told about it
//! required = "2026.12.20"                 # optional: an app older than this shows only that it must be updated
//! get = "https://example.org/crewcraft"   # optional: where the app's Update button leads
//! ```

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crewcraft_proto::app_update::{MAX_LINK, MAX_VERSION, Offer, PackagePart};
use crewcraft_strict_toml as toml;
use crewcraft_update::Version;

use crate::app_packages;
use crate::server_install::read_file;

/// The settings file in the data directory.
pub const APPS_FILE: &str = "apps.toml";
const MAX_FILE_BYTES: usize = 16 * 1024;
/// What an app may say it runs on, which is `std::env::consts::OS` there.
const PLATFORMS: [&str; 5] = ["windows", "macos", "linux", "android", "ios"];

/// One platform's section, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRelease {
    pub platform: &'static str,
    pub newest: Version,
    pub required: Option<Version>,
    pub get: String,
}

/// Read `apps.toml`.
pub fn parse(text: &str) -> Result<Vec<AppRelease>, toml::Error> {
    let bad = |line: usize, key: &str, reason: &'static str| toml::Error::BadValue { line, key: key.to_owned(), reason };
    let version = |text: &str, line: usize, key: &str| {
        Version::parse(text).filter(|_| text.len() <= MAX_VERSION).ok_or_else(|| bad(line, key, "a version, such as \"2026.12.26\""))
    };
    let doc = toml::parse(text, MAX_FILE_BYTES)?;
    doc.check_sections(&PLATFORMS, &[])?;
    let mut releases = Vec::new();
    for platform in PLATFORMS {
        let Ok(section) = doc.require(platform) else { continue };
        section.check_keys(platform, &["newest", "required", "get"])?;
        let (newest, line) = section.req_str(platform, "newest")?;
        let newest = version(newest, line, "newest")?;
        let required = match section.opt_str("required")? {
            None => None,
            Some((text, line)) => {
                let required = version(text, line, "required")?;
                if required > newest {
                    return Err(bad(line, "required", "a version no newer than \"newest\", or nobody could use the app"));
                }
                Some(required)
            }
        };
        let get = match section.opt_str("get")? {
            None => String::new(),
            Some((link, line)) => {
                if !link.starts_with("https://") || link.len() > MAX_LINK || !link.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(bad(line, "get", "an https link without spaces"));
                }
                link.to_owned()
            }
        };
        releases.push(AppRelease { platform, newest, required, get });
    }
    Ok(releases)
}

/// What an app of `version` on `platform` is told: `None` when it has the newest version, or when nothing is known
/// about its platform or its version cannot be read.
fn offer(release: &AppRelease, version: &str) -> Option<Offer> {
    let version = Version::parse(version)?;
    (version < release.newest).then(|| Offer {
        required: release.required.as_ref().is_some_and(|required| version < *required),
        newest: release.newest.to_string(),
        link: release.get.clone(),
    })
}

/// The data directory's `apps.toml`, as it is now.
pub struct AppReleases {
    dir: PathBuf,
    path: PathBuf,
    last: Mutex<Last>,
}

/// The file's text when it was last read, and what the last text that checked out says.
struct Last {
    text: Option<String>,
    releases: Vec<AppRelease>,
}

impl AppReleases {
    /// Read the file in the data directory `dir`; without one, no app is told anything. Fails when it does not check
    /// out.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let path = dir.join(APPS_FILE);
        let text = read(&path)?;
        let releases = checked(text.as_deref())?;
        Ok(Self { dir: dir.to_owned(), path, last: Mutex::new(Last { text, releases }) })
    }

    /// What an app of `version` on `platform` is told now.
    pub fn offer(&self, platform: &str, version: &str) -> Option<Offer> {
        let mut last = self.last.lock().ok()?;
        match read(&self.path) {
            Ok(text) if text == last.text => {}
            Ok(text) => {
                match checked(text.as_deref()) {
                    Ok(releases) => last.releases = releases,
                    Err(error) => eprintln!("crewcraft-server: {error}; what it said before still counts"),
                }
                last.text = text;
            }
            // It could not be read just now, for example while it is being replaced: what it said before still counts.
            Err(_) => {}
        }
        if let Some(release) = last.releases.iter().find(|release| release.platform == platform) {
            return offer(release, version);
        }
        drop(last);
        let platform = PLATFORMS.into_iter().find(|known| *known == platform)?;
        let (newest, oldest) = app_packages::newest(&self.dir, platform)?;
        offer(&AppRelease { platform, newest, required: Some(oldest), get: String::new() }, version)
    }

    /// Some bytes of a version that the server hands out itself (task T598); `None` when it does not have it.
    pub fn part(&self, part: &PackagePart) -> Option<Vec<u8>> {
        app_packages::part(&self.dir, part)
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match read_file(path, MAX_FILE_BYTES as u64, false) {
        // Bytes that are not UTF-8 become a character no value may have, so the file does not check out.
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn checked(text: Option<&str>) -> io::Result<Vec<AppRelease>> {
    text.map_or(Ok(Vec::new()), |text| parse(text).map_err(|error| invalid(&error.to_string())))
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{APPS_FILE}: {reason}"))
}
