//! The page for guests in memory, as `cargo xtask guest-web` wrote it (task T370l): `index.html`, and in `app` what it
//! loads, compressed.

use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::server_install::read_file;

const FOLDER: &str = "app";
const INDEX_LIMIT: u64 = 64 * 1024;
const FILE_LIMIT: u64 = 4 * 1024 * 1024;
const FILES: usize = 16;

/// The colours a visitor chose on an earlier visit. Without a choice they are the device's.
#[derive(Clone, Copy)]
pub(super) enum Choice {
    Light,
    Dark,
}

impl Choice {
    pub fn of(cookies: &[u8]) -> Option<Self> {
        cookies.split(|byte| *byte == b';').find_map(|cookie| match cookie.trim_ascii() {
            b"theme=light" => Some(Self::Light),
            b"theme=dark" => Some(Self::Dark),
            _ => None,
        })
    }
}

pub(super) struct File {
    pub content_type: &'static str,
    pub gzipped: Vec<u8>,
}

pub(super) struct Page {
    index: String,
    /// The folder of the files in the page's address.
    version: String,
    /// By path.
    files: BTreeMap<String, File>,
}

fn invalid(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Page {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let index = read_file(&folder.join("index.html"), INDEX_LIMIT, false)
            .map_err(|error| io::Error::new(error.kind(), format!("there is no guest page in {}: {error}", folder.display())))?;
        let index = String::from_utf8(index).map_err(|_| invalid("the guest page is not text".into()))?;
        let mut found = BTreeMap::new();
        for entry in fs::read_dir(folder.join(FOLDER))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let content_type = match name.strip_suffix(".gz").and_then(|name| name.rsplit_once('.')) {
                Some((_, "js")) => "text/javascript; charset=utf-8",
                Some((_, "wasm")) => "application/wasm",
                Some((_, "css")) => "text/css; charset=utf-8",
                Some((_, "txt")) => "text/plain; charset=utf-8",
                Some((_, "html")) => "text/html; charset=utf-8",
                _ => return Err(invalid(format!("{name} is not part of a guest page"))),
            };
            found.insert(name.trim_end_matches(".gz").to_owned(), File { content_type, gzipped: read_file(&entry.path(), FILE_LIMIT, false)? });
            if found.len() > FILES {
                return Err(invalid("the guest page has too many files".into()));
            }
        }
        // Their address says what is in them, so a browser may keep them and never mixes two versions.
        let mut all = Sha256::new();
        found
            .iter()
            .for_each(|(name, file)| all.update(Sha256::digest(name).iter().chain(&Sha256::digest(&file.gzipped)).copied().collect::<Vec<u8>>()));
        let version = URL_SAFE_NO_PAD.encode(&all.finalize()[..12]);
        let index = index.replace(&format!("\"{FOLDER}/"), &format!("\"{version}/"));
        Ok(Self { index, files: found.into_iter().map(|(name, file)| (format!("/guest/{version}/{name}"), file)).collect(), version })
    }

    /// The page. At an address that ends with `gate`, everything it loads lies behind that.
    pub fn index(&self, choice: Option<Choice>, gate: Option<&str>) -> String {
        let index = match choice {
            Some(Choice::Light) => self.index.replacen("<html", "<html data-theme=\"light\"", 1),
            Some(Choice::Dark) => self.index.replacen("<html", "<html data-theme=\"dark\"", 1),
            None => self.index.clone(),
        };
        match gate {
            Some(gate) => index.replace(&format!("\"{}/", self.version), &format!("\"{gate}/{}/", self.version)),
            None => index,
        }
    }

    pub fn file(&self, path: &str) -> Option<&File> {
        self.files.get(path)
    }
}
