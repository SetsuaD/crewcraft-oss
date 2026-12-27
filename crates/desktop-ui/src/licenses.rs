//! The licenses of the software in CrewCraft, read from the files every package carries (T467) for the About dialog and
//! `crewcraft licenses` (T471).
//!
//! Owns: how those files become a list of names, each with its texts. `cargo xtask` writes the files (`xtask::notices`; a
//! test there reads them back with this); the app finds them where its package put them.

/// Gives one of the package's license files by its name in docs/RELEASE.md, or `None` when it is not there.
pub type ReadFile = Box<dyn Fn(&str) -> Option<String>>;

/// One piece of software in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct License {
    /// What it is called, with its version when it has one.
    pub name: String,
    /// Its license in a few words.
    pub license: String,
    /// All it asks to be shown.
    pub text: String,
}

const LINE: &str = "================================================================================";

/// CrewCraft itself, its font, and all the software by others in it. Empty when the package's files are not there.
pub fn licenses(read: &dyn Fn(&str) -> Option<String>) -> Vec<License> {
    let mut found = Vec::new();
    let own: Vec<String> = ["NOTICE", "LICENSE-MIT", "LICENSE-APACHE"].into_iter().filter_map(read).collect();
    if !own.is_empty() {
        found.push(license("CrewCraft", "MIT OR Apache-2.0", own.join("\n\n")));
    }
    found.extend(read("OFL.txt").map(|text| license("Inter (the font)", "OFL-1.1", text)));
    let runtime = ["LICENSE", "SOURCE.txt", "LGPL-2.1"].into_iter().filter_map(|name| read(&format!("appimage-runtime/{name}")));
    let runtime = runtime.collect::<Vec<_>>().join("\n\n");
    if !runtime.is_empty() {
        found.push(license("AppImage runtime", "MIT and others", runtime));
    }
    found.extend(read("THIRD-PARTY-LICENSES.txt").map(|file| crates(&file)).unwrap_or_default());
    found.extend(read("RUST-LIBRARY-LICENSES.html").map(|file| rust_library(&file)).unwrap_or_default());
    found
}

fn license(name: &str, license: &str, text: String) -> License {
    License { name: name.to_owned(), license: license.to_owned(), text }
}

/// The crates in `THIRD-PARTY-LICENSES.txt`: a list that gives each its texts by number, then the texts. A file that does not
/// read so is shown whole.
fn crates(file: &str) -> Vec<License> {
    let mut sections = Vec::new();
    let mut rest = file;
    // By number: a license may have such lines of its own.
    while let Some((before, after)) = rest.split_once(&format!("\n{LINE}\nText {}: ", sections.len() + 1)) {
        sections.push(before);
        rest = after;
    }
    sections.push(rest);
    let (list, texts) = sections.split_first().unwrap_or((&"", &[]));
    // Under its first line, each says whose it is.
    let texts: Vec<&str> = texts.iter().map(|text| text.split_once(&format!("\n{LINE}\n")).map_or(*text, |(_, text)| text.trim())).collect();
    let mut found = Vec::new();
    let mut entry: Option<(&str, Vec<&str>)> = None;
    for line in list.splitn(3, "\n\n").nth(2).unwrap_or_default().lines().chain([""]) {
        if let (Some(said), Some((_, all))) = (line.strip_prefix("    "), &mut entry) {
            all.push(said);
            continue;
        }
        let next = (!line.is_empty()).then(|| (line, Vec::new()));
        let Some((name, said)) = std::mem::replace(&mut entry, next) else { continue };
        let first = said.first().and_then(|first| first.strip_prefix("License: ")).and_then(|first| first.split_once(". Text: "));
        let Some((kind, numbers)) = first else { return whole(file) };
        let mut text = vec![said.get(1..).unwrap_or_default().join("\n")];
        for number in numbers.trim_end_matches('.').split(", ") {
            let Some(found) = number.parse::<usize>().ok().and_then(|number| texts.get(number.checked_sub(1)?)) else { return whole(file) };
            text.push((*found).to_owned());
        }
        text.retain(|text| !text.is_empty());
        found.push(license(name, kind, text.join("\n\n")));
    }
    if found.is_empty() { whole(file) } else { found }
}

fn whole(file: &str) -> Vec<License> {
    vec![license("Software by others", "see its text", file.to_owned())]
}

/// Rust's standard library and what it contains, from the page the Rust toolchain ships: a heading `<h3>` for each crate.
fn rust_library(page: &str) -> Vec<License> {
    const HOME: &str = "in Rust's standard library";
    let body = page.split_once("<body>").map_or(page, |(_, body)| body);
    let mut parts = body.split("<h3>");
    let own = license("Rust's standard library", "MIT OR Apache-2.0", plain(parts.next().unwrap_or_default()));
    let crates = parts.map(|part| {
        let (name, rest) = part.split_once("</h3>").unwrap_or(("", part));
        // A box is drawn before the name, and the version follows its last dash before a digit.
        let name = plain(name).trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).to_owned();
        let version = name.match_indices('-').find(|(at, _)| name[at + 1..].starts_with(|c: char| c.is_ascii_digit()));
        let name = version.map_or(name.clone(), |(at, _)| format!("{} {}", &name[..at], &name[at + 1..]));
        let text = plain(rest);
        let kind = text.lines().find_map(|line| line.trim().strip_prefix("License:")).unwrap_or("see its text").trim();
        license(&format!("{name} ({HOME})"), kind, text.clone())
    });
    std::iter::once(own).chain(crates).collect()
}

/// What a simple page says, without its tags, and without the empty lines they leave.
fn plain(page: &str) -> String {
    let mut text = String::with_capacity(page.len());
    for (index, part) in page.split('<').enumerate() {
        text.push_str(if index == 0 { part } else { part.split_once('>').map_or("", |(_, after)| after) });
    }
    // As Rust's page writes them; the last one last, so that what it stands before is not read again.
    for (code, sign) in
        [("&#60;", "<"), ("&#62;", ">"), ("&#34;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&amp;", "&")]
    {
        text = text.replace(code, sign);
    }
    let mut out = String::with_capacity(text.len());
    let mut empty = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            empty = !out.is_empty();
            continue;
        }
        if std::mem::take(&mut empty) {
            out.push('\n');
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}
