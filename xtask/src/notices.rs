//! The licenses of the software by others that a program contains (T467). Their terms ask that every copy comes with
//! them, so each package carries [`FILE`], which names every crate linked for its target with the license texts the
//! crate came with, and [`RUST_FILE`], the same for Rust's standard library.
//!
//! `cargo tree` says what the program links, without what only runs during the build; `cargo metadata` says where each
//! crate's files are. Metadata alone would name too much: it unites the features of the whole workspace.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use serde_json::Value;

use crate::dist;
use crate::{Context, Error, Result};

pub const FILE: &str = "THIRD-PARTY-LICENSES.txt";
pub const RUST_FILE: &str = "RUST-LIBRARY-LICENSES.html";

pub const USAGE: &str = "\
usage: cargo xtask licenses --package <name> --target <triple>... --out <file>

Writes the licenses of the software by others that a program of this workspace contains, for a package or an image
built in another way than with the commands here. Those put the file into every package themselves.";

/// The words a license file's name starts with.
const NAMES: [&str; 9] = ["license", "licence", "copying", "copyright", "notice", "unlicense", "ofl", "third-party", "thirdparty"];
/// Folders of a crate that hold nothing of what is linked.
const SKIPPED: [&str; 5] = ["target", "tests", "examples", "benches", ".github"];

const MIT: &str = "\
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the \"Software\"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
";

/// A crate that is linked, as its manifest describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub name: String,
    pub version: String,
    /// The license expression, or empty when the manifest names only a file.
    pub license: String,
    pub repository: String,
    pub authors: Vec<String>,
    pub dir: PathBuf,
}

fn text(value: &Value, field: &str) -> String {
    value[field].as_str().unwrap_or_default().to_owned()
}

fn list<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>> {
    value[field].as_array().ok_or_else(|| Error::new(format!("cargo metadata has no {field}")))
}

/// The crates by others that `package` links. `tree` is a line `name vVERSION` for each, as `cargo tree` prints them,
/// and `metadata` the output of `cargo metadata`.
pub fn linked(tree: &str, metadata: &[u8]) -> Result<Vec<Linked>> {
    let metadata: Value = serde_json::from_slice(metadata).context(|| "reading cargo metadata".to_string())?;
    let mut packages: BTreeMap<(&str, &str), &Value> = BTreeMap::new();
    for p in list(&metadata, "packages")? {
        packages.insert((p["name"].as_str().unwrap_or_default(), p["version"].as_str().unwrap_or_default()), p);
    }
    let mut found = Vec::new();
    for line in tree.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<BTreeSet<_>>() {
        let mut words = line.split(' ');
        let (name, version) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let version = version.strip_prefix('v').unwrap_or(version);
        let p = packages.get(&(name, version)).ok_or_else(|| Error::new(format!("cargo metadata does not describe {line}")))?;
        // One of our own.
        if p["source"].is_null() {
            continue;
        }
        let manifest = PathBuf::from(text(p, "manifest_path"));
        let linked = Linked {
            name: name.to_owned(),
            version: version.to_owned(),
            license: text(p, "license"),
            repository: text(p, "repository"),
            authors: list(p, "authors")?.iter().filter_map(|author| author.as_str().map(str::to_owned)).collect(),
            dir: manifest.parent().ok_or_else(|| Error::new(format!("{} has no folder", manifest.display())))?.to_path_buf(),
        };
        // A line that says "(*)" is one that was there before.
        if !found.contains(&linked) {
            found.push(linked);
        }
    }
    found.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(found)
}

/// The license texts in a crate's folder, in the order of their paths.
fn texts(dir: &Path, all: bool, out: &mut Vec<String>) -> Result<()> {
    let reading = || format!("reading {}", dir.display());
    let mut entries = fs::read_dir(dir).context(reading)?.collect::<std::io::Result<Vec<_>>>().context(reading)?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().to_lowercase());
        if path.is_dir() {
            if !SKIPPED.contains(&name.as_str()) {
                texts(&path, all || matches!(name.as_str(), "licenses" | "licences" | "license"), out)?;
            }
        } else if (all || NAMES.iter().any(|start| name.starts_with(start))) && !name.ends_with(".rs") {
            let data = dist::read(&path)?;
            let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
            if !text.trim().is_empty() {
                out.push(text);
            }
        }
    }
    Ok(())
}

/// Where a crate's source is kept, without the folder in it.
fn home(repository: &str) -> &str {
    let start = repository.split("/tree/").next().unwrap_or_default().trim_end_matches('/');
    start.strip_suffix(".git").unwrap_or(start)
}

/// The names of a crate's authors, without their addresses.
fn authors(linked: &Linked) -> String {
    let names: Vec<&str> = linked.authors.iter().map(|author| author.split('<').next().unwrap_or_default().trim()).collect();
    if names.is_empty() { format!("the authors of {}", linked.name) } else { names.join(", ") }
}

/// The text of a license whose crate came without one. `None` when we have none for it.
fn standard(linked: &Linked, apache: &str) -> Option<String> {
    let offered: Vec<&str> = linked.license.split(" OR ").flat_map(|part| part.split('/')).map(str::trim).collect();
    if offered.contains(&"Apache-2.0") {
        Some(apache.to_owned())
    } else if offered.contains(&"MIT") {
        Some(format!("Copyright (c) {}\n\n{MIT}", authors(linked)))
    } else {
        None
    }
}

/// The contents of [`FILE`]. `apache` is the text of the Apache License 2.0. A crate whose license has no text here
/// is an error: a package must not leave without it.
pub fn notices(program: &str, crates: &[Linked], apache: &str) -> Result<String> {
    let mut own = Vec::new();
    for linked in crates {
        let mut found = Vec::new();
        texts(&linked.dir, false, &mut found)?;
        own.push(found);
    }
    // Texts that differ only in their line breaks are one.
    let mut numbers: BTreeMap<String, usize> = BTreeMap::new();
    let (mut kept, mut entries): (Vec<(String, Vec<String>)>, String) = (Vec::new(), String::new());
    for (linked, found) in crates.iter().zip(&own) {
        let name = format!("{} {}", linked.name, linked.version);
        let mut remark = String::new();
        let mut found = found.clone();
        if found.is_empty() {
            let same = |other: &Linked| {
                !linked.repository.is_empty() && home(&other.repository) == home(&linked.repository) && other.license == linked.license
            };
            if let Some((other, theirs)) = crates.iter().zip(&own).find(|(other, theirs)| !theirs.is_empty() && same(other)) {
                remark = format!("    It came without a license text. This is the one of {}, from the same source.\n", other.name);
                found.clone_from(theirs);
            } else if let Some(text) = standard(linked, apache) {
                remark = format!("    It came without a license text. This is the usual one of its license. Its authors: {}.\n", authors(linked));
                found.push(text);
            } else {
                return Err(Error::new(format!("{name} ({}) comes without a license text, and there is none here for it", linked.license)));
            }
        }
        let mut used = BTreeSet::new();
        for text in found {
            let key = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let number = *numbers.entry(key).or_insert_with(|| {
                kept.push((text, Vec::new()));
                kept.len()
            });
            if used.insert(number)
                && let Some((_, users)) = kept.get_mut(number - 1)
            {
                users.push(name.clone());
            }
        }
        let license = if linked.license.is_empty() { "see its text" } else { &linked.license };
        let texts = used.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        let _ = writeln!(entries, "{name}\n    License: {license}. Text: {texts}.");
        if !linked.repository.is_empty() {
            let _ = writeln!(entries, "    Source: {}", linked.repository);
        }
        entries.push_str(&remark);
    }
    let line = "=".repeat(80);
    let mut out = format!(
        "Software by others in {program}\n{line}\n\n\
         {program} contains the software named here, under its own licenses. The texts follow the list, by number.\n\
         The licenses of Rust's standard library are in {RUST_FILE}. CrewCraft's own license is in LICENSE-MIT and\n\
         LICENSE-APACHE.\n\n{entries}"
    );
    for (index, (text, users)) in kept.iter().enumerate() {
        let _ = write!(out, "\n{line}\nText {}: {}\n{line}\n\n{}\n", index + 1, users.join(", "), text.trim_end());
    }
    Ok(out)
}

fn tool(root: &Path, variable: &str, name: &str, args: &[&str]) -> Result<Vec<u8>> {
    let program = env::var_os(variable).unwrap_or_else(|| name.into());
    let output = Command::new(program).current_dir(root).args(args).output().context(|| format!("running {name}"))?;
    if !output.status.success() {
        return Err(Error::new(format!("{name} {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr))));
    }
    Ok(output.stdout)
}

/// [`FILE`] for `package` as it is built for `triples`.
pub fn for_targets(root: &Path, package: &str, triples: &[&str]) -> Result<Vec<u8>> {
    let mut crates = Vec::new();
    for triple in triples {
        let tree = ["tree", "--locked", "-p", package, "--target", triple, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}"];
        let tree = tool(root, "CARGO", "cargo", &tree)?;
        let metadata = tool(root, "CARGO", "cargo", &["metadata", "--format-version", "1", "--locked", "--filter-platform", triple])?;
        for found in linked(&String::from_utf8_lossy(&tree), &metadata)? {
            if !crates.contains(&found) {
                crates.push(found);
            }
        }
    }
    crates.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    let apache = String::from_utf8_lossy(&dist::read(&root.join("LICENSE-APACHE"))?).replace("\r\n", "\n");
    Ok(notices(package, &crates, &apache)?.into_bytes())
}

/// [`RUST_FILE`]: what the Rust toolchain that builds the program says of its standard library.
pub fn rust_library(root: &Path) -> Result<Vec<u8>> {
    let sysroot = tool(root, "RUSTC", "rustc", &["--print", "sysroot"])?;
    dist::read(&Path::new(String::from_utf8_lossy(&sysroot).trim()).join("share/doc/rust/COPYRIGHT-library.html"))
}

/// Runs `cargo xtask licenses`.
pub fn run(args: &[String]) -> Result<()> {
    let (mut package, mut out, mut triples) = (None, None, Vec::new());
    let mut flags = args.iter();
    while let Some(flag) = flags.next() {
        let value = flags.next().ok_or_else(|| Error::new(format!("{flag} needs a value\n\n{USAGE}")))?;
        match flag.as_str() {
            "--package" if package.is_none() => package = Some(value),
            "--out" if out.is_none() => out = Some(value),
            "--target" => triples.push(value.as_str()),
            _ => return Err(Error::new(format!("unknown or repeated argument {flag:?}\n\n{USAGE}"))),
        }
    }
    let (Some(package), Some(out), false) = (package, out, triples.is_empty()) else {
        return Err(Error::new(USAGE));
    };
    fs::write(out, for_targets(&dist::workspace_root()?, package, &triples)?).context(|| format!("writing {out}"))?;
    println!("wrote {out}");
    Ok(())
}
