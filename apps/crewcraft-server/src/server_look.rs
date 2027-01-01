//! The organization's look for the app (task T653, REQUIREMENTS 2.19): its name in the title bar, the theme and the colors to
//! begin with, its logo (task T655), and themes of its own, from files in the data directory.
//!
//! Owns: `appearance.toml` there, `logo.png` and the folder `themes` beside it, and what one person's app is given ([`LookFiles::look`]). The
//! files are read again for each question, so a change needs no restart; while they do not check out, what they said before
//! counts. Called by: `main` (`open`, and the command `look`), `stored_device_auth` (a signed-in person's app asks). Calls:
//! `crewcraft-theme`, which refuses a theme that is hard to read. A theme file reaches the apps as it is, comments too.
//!
//! An administrator can change all of it from the app (task T654, [`LookFiles::change`], called by `administration`). That writes
//! these files, so there is one place where it is said; comments in `appearance.toml` are gone then.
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
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crewcraft_proto::mention::is_group_name;
use crewcraft_proto::server_look::{
    Colors, ListedTheme, LookAct, LookNow, LookSettings, MAX_GROUPS, MAX_LOGO, MAX_LOGO_HEIGHT, MAX_LOGO_WIDTH, MAX_THEME, MAX_THEMES, ServerLook,
    is_logo, logo_size,
};
use crewcraft_strict_toml as toml;
use crewcraft_theme::{BUILTIN, DEFAULT_THEME_ID, Theme, load_addon};

use crate::identity_config::{MAX_FILE_BYTES, bad, invalid, read_settings};
use crate::media_link::replace;
use crate::server_install::read_file;

/// The settings file's name in the data directory.
pub const LOOK_FILE: &str = "appearance.toml";
/// The folder of theme files in the data directory.
pub const THEMES_FOLDER: &str = "themes";
/// The logo's file in the data directory.
pub const LOGO_FILE: &str = "logo.png";
/// The longest name, in characters, as the app shows it.
const MAX_ORGANIZATION_CHARS: usize = 64;

/// A theme of the organization's own.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnTheme {
    pub theme: Theme,
    /// Who may use it: the people of these groups, or everybody.
    pub groups: Option<Vec<String>>,
    bytes: Vec<u8>,
    /// The file's name in the folder.
    file: String,
}

/// What the files say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub organization: Option<String>,
    pub theme: Option<String>,
    pub colors: Colors,
    pub themes: Vec<OwnTheme>,
    pub logo: Option<Vec<u8>>,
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
            if !is_name(name) {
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
            if names.len() > MAX_GROUPS || !names.iter().all(|name| is_group_name(name)) {
                return Err(bad(line, id, "1 to 20 groups of people with commas between them"));
            }
            groups.insert(id.clone(), names);
        }
    }
    Ok((look, groups))
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= MAX_ORGANIZATION_CHARS && !name.chars().any(char::is_control)
}

/// What the data directory `dir` says, or why it does not check out. Nothing without the files.
pub fn read(dir: &Path) -> io::Result<Look> {
    let (mut look, mut groups) = match read_settings(dir, LOOK_FILE)? {
        Some(text) => parse(&text).map_err(|error| invalid(format!("{LOOK_FILE}: {error}")))?,
        None => Settings::default(),
    };
    for path in theme_files(&dir.join(THEMES_FOLDER))? {
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let name = format!("{THEMES_FOLDER}/{file}");
        let bytes = read_file(&path, MAX_THEME as u64, false).map_err(|error| invalid(format!("{name}: {error}")))?;
        let theme = load_addon(&bytes).map_err(|error| invalid(format!("{name}: {error}")))?.theme;
        if look.themes.iter().any(|other| other.theme.id == theme.id) {
            return Err(invalid(format!("{name}: another file there has the theme \"{}\" too", theme.id)));
        }
        let groups = groups.remove(&theme.id);
        look.themes.push(OwnTheme { theme, groups, bytes, file });
    }
    if look.themes.len() > MAX_THEMES {
        return Err(invalid(format!("{THEMES_FOLDER} has more than {MAX_THEMES} themes")));
    }
    if let Some(id) = groups.keys().next() {
        return Err(invalid(format!("{LOOK_FILE}: [theme-groups] names \"{id}\", and no file in {THEMES_FOLDER} has a theme of that id")));
    }
    if let Some(id) = look.theme.as_ref().filter(|id| !look.has(id)) {
        return Err(invalid(format!("{LOOK_FILE}: there is no theme \"{id}\"")));
    }
    look.logo = read_logo(&dir.join(LOGO_FILE))?;
    Ok(look)
}

fn read_logo(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if let Err(error) = fs::symlink_metadata(path)
        && error.kind() == io::ErrorKind::NotFound
    {
        return Ok(None);
    }
    let bytes = read_file(path, MAX_LOGO as u64, false).map_err(|error| invalid(format!("{LOGO_FILE}: {error}")))?;
    if !is_logo(&bytes) {
        return Err(invalid(format!("{LOGO_FILE}: not a PNG picture of at most {MAX_LOGO_WIDTH} by {MAX_LOGO_HEIGHT} pixels")));
    }
    Ok(Some(bytes))
}

/// The `.toml` files in `folder`, by name.
fn theme_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(invalid(format!("{THEMES_FOLDER}: {error}"))),
    };
    let mut files = entries.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().is_some_and(|ending| ending == "toml"));
    files.sort();
    Ok(files)
}

/// Why an administrator's change was not made.
#[derive(Debug)]
pub enum Unchanged {
    /// The name cannot be used.
    BadText,
    /// The file is no theme, or one that is hard to read; or no logo.
    BadFile,
    NoSuchTheme,
    NoSuchGroup,
    /// There are [`MAX_THEMES`] already.
    Full,
    /// The files there do not check out, and it is not for the app to replace them.
    BadFilesNow(io::Error),
    /// The change could not be written to the audit log.
    NotRecorded,
    NotWritten(io::Error),
}

/// What happens to a file in the folder of themes, or to the logo.
enum Step {
    Nothing,
    Write(String, Vec<u8>),
    Remove(String),
    Logo,
}

impl Look {
    fn has(&self, id: &str) -> bool {
        self.themes.iter().any(|own| own.theme.id == id) || BUILTIN.iter().any(|(builtin, _)| *builtin == id)
    }

    /// What `appearance.toml` says for this look.
    fn settings_text(&self) -> String {
        let quoted = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
        let mut text =
            "# How the app looks for everybody who signs in. CrewCraft writes this file anew when an administrator changes it.\n[appearance]\n"
                .to_owned();
        for (key, value) in [("organization", &self.organization), ("theme", &self.theme)] {
            text.extend(value.as_ref().map(|value| format!("{key} = {}\n", quoted(value))));
        }
        let mode = match self.colors {
            Colors::AsDevice => "system",
            Colors::Light => "light",
            Colors::Dark => "dark",
        };
        text.push_str(&format!("mode = \"{mode}\"\n\n[theme-groups]\n"));
        for own in &self.themes {
            text.extend(own.groups.as_ref().map(|groups| format!("{} = {}\n", own.theme.id, quoted(&groups.join(", ")))));
        }
        text
    }

    /// Do `act` and say what has to happen in the folder of themes. `known` are the groups of people there are.
    fn change(&mut self, act: &LookAct, known: &[String]) -> Result<Step, Unchanged> {
        // A group that lost its last person stays where it is named already.
        let named: Vec<String> = self.themes.iter().flat_map(|own| own.groups.iter().flatten()).cloned().collect();
        let for_whom = |groups: &[String]| {
            let is_there = |group: &String| known.contains(group) || named.contains(group);
            if groups.iter().all(is_there) { Ok(Some(groups.to_vec()).filter(|groups| !groups.is_empty())) } else { Err(Unchanged::NoSuchGroup) }
        };
        match act {
            LookAct::Read => Ok(Step::Nothing),
            LookAct::Set(LookSettings { colors, organization, theme }) => {
                let organization = organization.as_ref().map(|name| name.trim().to_owned());
                if organization.as_ref().is_some_and(|name| !is_name(name)) {
                    return Err(Unchanged::BadText);
                }
                if theme.as_ref().is_some_and(|id| !self.has(id)) {
                    return Err(Unchanged::NoSuchTheme);
                }
                (self.colors, self.organization, self.theme) = (*colors, organization, theme.clone());
                Ok(Step::Nothing)
            }
            LookAct::Add { file: bytes, groups } => {
                let groups = for_whom(groups)?;
                let theme = load_addon(bytes).map_err(|_| Unchanged::BadFile)?.theme;
                if let Some(own) = self.themes.iter_mut().find(|own| own.theme.id == theme.id) {
                    *own = OwnTheme { theme, groups, bytes: bytes.clone(), file: own.file.clone() };
                    return Ok(Step::Write(own.file.clone(), bytes.clone()));
                }
                if self.themes.len() >= MAX_THEMES {
                    return Err(Unchanged::Full);
                }
                // A file of that name may have another theme.
                let names = (1..).map(|n| if n == 1 { format!("{}.toml", theme.id) } else { format!("{}-{n}.toml", theme.id) });
                let free = |name: &String| !self.themes.iter().any(|own| own.file == *name);
                let file = names.take(MAX_THEMES + 1).find(free).ok_or(Unchanged::Full)?;
                self.themes.push(OwnTheme { theme, groups, bytes: bytes.clone(), file: file.clone() });
                Ok(Step::Write(file, bytes.clone()))
            }
            LookAct::For { theme, groups } => {
                let groups = for_whom(groups)?;
                let own = self.themes.iter_mut().find(|own| own.theme.id == *theme).ok_or(Unchanged::NoSuchTheme)?;
                own.groups = groups;
                Ok(Step::Nothing)
            }
            LookAct::Remove { theme } => {
                let at = self.themes.iter().position(|own| own.theme.id == *theme).ok_or(Unchanged::NoSuchTheme)?;
                self.theme.take_if(|id| id == theme);
                Ok(Step::Remove(self.themes.remove(at).file))
            }
            LookAct::Logo(logo) => {
                if logo.as_ref().is_some_and(|logo| !is_logo(logo)) {
                    return Err(Unchanged::BadFile);
                }
                self.logo.clone_from(logo);
                Ok(Step::Logo)
            }
        }
    }

    /// What an administrator reads of it, who can choose among `groups`.
    fn now(&self, groups: Vec<String>) -> LookNow {
        let listed = |OwnTheme { theme, groups, .. }: &OwnTheme| ListedTheme {
            id: theme.id.clone(),
            name: theme.name.clone(),
            version: theme.version.clone(),
            groups: groups.clone().unwrap_or_default(),
        };
        LookNow {
            settings: LookSettings { colors: self.colors, organization: self.organization.clone(), theme: self.theme.clone() },
            themes: self.themes.iter().map(listed).collect(),
            groups,
            logo: self.logo.clone(),
        }
    }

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
            format!("Logo: {}", logo_words(self.logo.as_deref())),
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
            logo: self.logo.clone(),
        }
    }
}

/// How large a logo is, or that there is none.
pub(crate) fn logo_words(logo: Option<&[u8]>) -> String {
    logo.and_then(logo_size).map_or("none".to_owned(), |(width, height)| format!("{width} by {height} pixels"))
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

    /// Do what an administrator asks (task T654) once `recorded` says that it is in the audit log, and say how it is then. `groups`
    /// are the groups of people there are. Nobody is given anything meanwhile, so no one sees half of it.
    pub fn change(&self, act: &LookAct, groups: Vec<String>, recorded: impl FnOnce() -> bool) -> Result<LookNow, Unchanged> {
        let mut last = self.last.lock().map_err(|_| Unchanged::NotWritten(io::Error::other("the look is unavailable; restart the server")))?;
        let mut look = read(&self.dir).map_err(Unchanged::BadFilesNow)?;
        let before = look.settings_text();
        let step = look.change(act, &groups)?;
        if *act == LookAct::Read {
            return Ok(look.now(groups));
        }
        if !recorded() {
            return Err(Unchanged::NotRecorded);
        }
        let folder = self.dir.join(THEMES_FOLDER);
        let write = || -> io::Result<()> {
            if let Step::Write(name, bytes) = &step {
                fs::create_dir_all(&folder)?;
                replace(&folder, name, bytes)?;
            }
            // The settings never name a theme that is not there.
            if look.settings_text() != before {
                replace(&self.dir, LOOK_FILE, look.settings_text().as_bytes())?;
            }
            match (&step, &look.logo) {
                (Step::Remove(name), _) => fs::remove_file(folder.join(name)),
                (Step::Logo, Some(logo)) => replace(&self.dir, LOGO_FILE, logo),
                (Step::Logo, None) => fs::remove_file(self.dir.join(LOGO_FILE)).or_else(|error| match error.kind() {
                    io::ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                }),
                (Step::Nothing | Step::Write(..), _) => Ok(()),
            }
        };
        write().map_err(Unchanged::NotWritten)?;
        let now = look.now(groups);
        *last = Last { look, wrong: None };
        Ok(now)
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
