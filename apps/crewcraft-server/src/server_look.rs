//! The organization's look for the app (task T653, REQUIREMENTS 2.19): its name in the title bar, the theme and the colors to
//! begin with, and themes of its own, from files in the data directory.
//!
//! Owns: `appearance.toml` there, the folder `themes` beside it, and what one person's app is given ([`LookFiles::look`]). The
//! files are read again for each question, so a change needs no restart; while they do not check out, what they said before
//! counts. Called by: `main` (`open`, and the command `look`), `stored_device_auth` (a signed-in person's app asks). Calls:
//! `crewcraft-theme`, which refuses a theme that is hard to read. A theme file reaches the apps as it is, comments too.
//!
//! ```toml
//! [appearance]
//! organization = "Example Org"        # shown in the title bar
//! theme = "example-org"               # the id of a theme here, or of one that every app has
//! mode = "system"                     # as the device is set ("system"), "light" or "dark"
//!
//! [theme-groups]                      # optional: a theme that is not named here is for everybody
//! example-org-night = "night-shift"   # groups of people with commas between them
//! ```

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crewcraft_proto::mention::is_group_name;
use crewcraft_proto::server_look::{Colors, MAX_THEME, MAX_THEMES, ServerLook};
use crewcraft_strict_toml as toml;
use crewcraft_theme::{BUILTIN, DEFAULT_THEME_ID, Theme, load_addon};

use crate::identity_config::{MAX_FILE_BYTES, bad, invalid, read_settings};
use crate::server_install::read_file;

/// The settings file's name in the data directory.
pub const LOOK_FILE: &str = "appearance.toml";
/// The folder of theme files in the data directory.
pub const THEMES_FOLDER: &str = "themes";
/// The longest name, in characters, as the app shows it.
const MAX_ORGANIZATION_CHARS: usize = 64;

/// A theme of the organization's own.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnTheme {
    pub theme: Theme,
    /// Who may use it: the people of these groups, or everybody.
    pub groups: Option<Vec<String>>,
    bytes: Vec<u8>,
}

/// What the files say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub organization: Option<String>,
    pub theme: Option<String>,
    pub colors: Colors,
    pub themes: Vec<OwnTheme>,
}

/// What `appearance.toml` says, with the groups of each theme that has some.
type Settings = (Look, BTreeMap<String, Vec<String>>);

/// Read `appearance.toml`. Whether the themes it names are there is checked by [`read`].
fn parse(text: &str) -> Result<Settings, toml::Error> {
    let doc = toml::parse(text, MAX_FILE_BYTES)?;
    doc.check_sections(&["appearance", "theme-groups"], &[])?;
    let mut look = Look::default();
    if let Some(section) = doc.sections.get("appearance") {
        section.check_keys("appearance", &["organization", "theme", "mode"])?;
        if let Some((name, line)) = section.opt_str("organization")? {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > MAX_ORGANIZATION_CHARS || name.chars().any(char::is_control) {
                return Err(bad(line, "organization", "1 to 64 printable characters"));
            }
            look.organization = Some(name.to_owned());
        }
        look.theme = section.opt_str("theme")?.map(|(id, _)| id.to_owned());
        look.colors = match section.opt_str("mode")? {
            None | Some(("system", _)) => Colors::AsDevice,
            Some(("light", _)) => Colors::Light,
            Some(("dark", _)) => Colors::Dark,
            Some((_, line)) => return Err(bad(line, "mode", "\"system\", \"light\" or \"dark\"")),
        };
    }
    let mut groups = BTreeMap::new();
    if let Some(section) = doc.sections.get("theme-groups") {
        for id in section.entries.keys() {
            let (names, line) = section.req_str("theme-groups", id)?;
            let names: Vec<String> = names.split(',').map(|name| name.trim().to_owned()).collect();
            if !names.iter().all(|name| is_group_name(name)) {
                return Err(bad(line, id, "groups of people with commas between them"));
            }
            groups.insert(id.clone(), names);
        }
    }
    Ok((look, groups))
}

/// What the data directory `dir` says, or why it does not check out. Nothing without the files.
pub fn read(dir: &Path) -> io::Result<Look> {
    let (mut look, mut groups) = match read_settings(dir, LOOK_FILE)? {
        Some(text) => parse(&text).map_err(|error| invalid(format!("{LOOK_FILE}: {error}")))?,
        None => Settings::default(),
    };
    for path in theme_files(&dir.join(THEMES_FOLDER))? {
        let name = format!("{THEMES_FOLDER}/{}", path.file_name().unwrap_or_default().to_string_lossy());
        let bytes = read_file(&path, MAX_THEME as u64, false).map_err(|error| invalid(format!("{name}: {error}")))?;
        let theme = load_addon(&bytes).map_err(|error| invalid(format!("{name}: {error}")))?.theme;
        if look.themes.iter().any(|other| other.theme.id == theme.id) {
            return Err(invalid(format!("{name}: another file there has the theme \"{}\" too", theme.id)));
        }
        let groups = groups.remove(&theme.id);
        look.themes.push(OwnTheme { theme, groups, bytes });
    }
    if look.themes.len() > MAX_THEMES {
        return Err(invalid(format!("{THEMES_FOLDER} has more than {MAX_THEMES} themes")));
    }
    if let Some(id) = groups.keys().next() {
        return Err(invalid(format!("{LOOK_FILE}: [theme-groups] names \"{id}\", and no file in {THEMES_FOLDER} has a theme of that id")));
    }
    let is_there = |id: &String| look.themes.iter().any(|own| own.theme.id == *id) || BUILTIN.iter().any(|(builtin, _)| builtin == id);
    if let Some(id) = look.theme.as_ref().filter(|id| !is_there(id)) {
        return Err(invalid(format!("{LOOK_FILE}: there is no theme \"{id}\"")));
    }
    Ok(look)
}

/// The `.toml` files in `folder`, by name.
fn theme_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(invalid(format!("{THEMES_FOLDER}: {error}"))),
    };
    let mut files = entries.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().is_some_and(|ending| ending == "toml"));
    files.sort();
    Ok(files)
}

impl Look {
    /// What the operator reads of it.
    pub fn lines(&self) -> Vec<String> {
        let colors = match self.colors {
            Colors::AsDevice => "as the device is set",
            Colors::Light => "light",
            Colors::Dark => "dark",
        };
        let mut lines = vec![
            format!("Name in the title bar: {}", self.organization.as_deref().unwrap_or("CrewCraft")),
            format!("Theme to begin with: {}", self.theme.as_deref().unwrap_or(DEFAULT_THEME_ID)),
            format!("Colors: {colors}"),
        ];
        lines.extend(self.themes.iter().map(|OwnTheme { theme, groups, .. }| {
            let dark = if theme.has_dark() { "light and dark" } else { "light only" };
            let people = groups.as_ref().map_or("everybody".to_owned(), |groups| groups.join(", "));
            format!("Theme {} {}, {dark}, for {people}", theme.id, theme.version)
        }));
        lines
    }

    /// What the app of somebody in `groups` is given: the themes they may use, and the one to begin with if it is one of them.
    fn of(&self, groups: &[String]) -> ServerLook {
        let may = |own: &&OwnTheme| own.groups.as_ref().is_none_or(|for_them| for_them.iter().any(|group| groups.contains(group)));
        let themes: Vec<&OwnTheme> = self.themes.iter().filter(may).collect();
        let kept_from = |id: &&String| self.themes.iter().any(|own| own.theme.id == **id) && !themes.iter().any(|own| own.theme.id == **id);
        ServerLook {
            colors: self.colors,
            organization: self.organization.clone(),
            theme: self.theme.as_ref().filter(|id| !kept_from(id)).cloned(),
            themes: themes.iter().map(|own| own.bytes.clone()).collect(),
        }
    }
}

/// The files of a data directory, as they are now.
pub struct LookFiles {
    dir: PathBuf,
    last: Mutex<Last>,
}

/// What the files said when they last checked out, and what was wrong with them since.
struct Last {
    look: Look,
    wrong: Option<String>,
}

impl LookFiles {
    /// Fails when the files in the data directory `dir` do not check out.
    pub fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self { dir: dir.to_owned(), last: Mutex::new(Last { look: read(dir)?, wrong: None }) })
    }

    /// What the app of somebody in `groups` is given now.
    pub fn look(&self, groups: &[String]) -> ServerLook {
        let Ok(mut last) = self.last.lock() else { return ServerLook::default() };
        match read(&self.dir) {
            Ok(look) => *last = Last { look, wrong: None },
            Err(error) => {
                let wrong = Some(error.to_string());
                if last.wrong != wrong {
                    eprintln!("crewcraft-server: {error}; what the files said before still counts");
                    last.wrong = wrong;
                }
            }
        }
        last.look.of(groups)
    }
}
