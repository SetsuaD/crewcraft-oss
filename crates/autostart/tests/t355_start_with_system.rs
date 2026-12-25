//! T355: the desktop app starts when its person signs in to the computer once they turn that on. The entry the
//! system reads starts this program and nothing else, whatever marks its path has, and only that one entry is ever
//! written or removed.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::Path;

use crewcraft_autostart::entry::{desktop_entry, launch_agent, run_command};

/// Paths with the marks a shell, a desktop entry or a property list gives a meaning to.
const MARKED: [&str; 7] = [
    "/opt/crewcraft/crewcraft",
    "/opt/Crew Craft/crewcraft",
    "/home/a b/it's \"here\"/crewcraft",
    "/tmp/$HOME/`whoami`/crewcraft",
    "/tmp/back\\slash\\\\end\\",
    "/tmp/100%/%f %u/crewcraft",
    "/Applications/R&D <beta>/é漢/crewcraft",
];

/// The program a desktop entry starts, read as a desktop reads it (Desktop Entry Specification): `Exec` is a string
/// value, so `\\` is one backslash; then it is one quoted argument in which a backslash keeps the next character,
/// and `%%` is a percent sign.
fn started(entry: &str) -> String {
    let exec = entry.lines().find_map(|line| line.strip_prefix("Exec=")).unwrap();
    let mut value = String::new();
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            assert_eq!(chars.next(), Some('\\'), "the only escape a path needs in a string value is the backslash");
        }
        value.push(c);
    }
    let argument = value.strip_prefix('"').unwrap().strip_suffix('"').unwrap();
    let mut program = String::new();
    let mut chars = argument.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => program.push(chars.next().unwrap()),
            '"' | '`' | '$' => panic!("{c} is not escaped: a desktop would end the argument there or expand it"),
            '%' => {
                assert_eq!(chars.next(), Some('%'), "a single % is a field code");
                program.push('%');
            }
            _ => program.push(c),
        }
    }
    program
}

#[test]
fn every_systems_entry_carries_the_path_whole() {
    for path in MARKED {
        let program = Path::new(path);
        let entry = desktop_entry(program).unwrap();
        assert_eq!(started(&entry), path);
        assert!(entry.lines().any(|line| line == "Type=Application"), "{entry}");
        assert_eq!(entry.lines().filter(|line| line.starts_with("Exec=")).count(), 1, "{entry}");

        // The launch agent starts one program: the only string in its arguments, read back as XML text.
        let agent = launch_agent(program).unwrap();
        let (_, rest) = agent.split_once("<key>ProgramArguments</key>").unwrap();
        let (arguments, after) = rest.split_once("</array>").unwrap();
        let (_, argument) = arguments.split_once("<string>").unwrap();
        let argument = argument.strip_suffix("</string>\n\t").unwrap();
        assert!(!argument.contains('<') && !argument.contains('>'), "{argument}");
        let marks = argument.replace("&lt;", "").replace("&gt;", "").replace("&amp;", "");
        assert!(!marks.contains('&'), "an & that starts no entity is not XML: {argument}");
        assert_eq!(argument.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"), path);
        assert!(after.replace(['\n', '\t'], "").contains("<key>RunAtLoad</key><true/>"), "{agent}");

        // The Windows value is the path in quotes, or nothing at all when the path has a quote.
        match run_command(program) {
            Ok(command) => {
                assert!(!path.contains('"'), "a quote inside would end the path early: {command}");
                assert_eq!(command.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')), Some(path));
            }
            Err(_) => assert!(path.contains('"'), "{path} was refused"),
        }
    }
}

#[test]
fn a_path_an_entry_cannot_carry_is_refused_by_every_system() {
    for path in ["crewcraft", "bin/crewcraft", "/opt/crew\ncraft/crewcraft", "/opt/crew\u{1b}craft", "/opt/crewcraft\r"] {
        let program = Path::new(path);
        assert!(desktop_entry(program).is_err(), "{path:?}");
        assert!(launch_agent(program).is_err(), "{path:?}");
        assert!(run_command(program).is_err(), "{path:?}");
    }
}

/// The entry as a file. macOS writes a launch agent the same way; these read the file as a desktop entry.
#[cfg(all(unix, not(target_os = "macos")))]
mod file {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crewcraft_autostart::Autostart;

    use super::{MARKED, started};

    /// A folder of this test's own, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("crewcraft-t355-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// The names in `folder`, sorted.
        fn names(folder: &PathBuf) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn turning_it_on_writes_an_entry_that_starts_this_program_and_turning_it_off_removes_it() {
        for path in MARKED {
            let scratch = Scratch::new();
            // The autostart folder does not exist on an account that never used it.
            let folder = scratch.0.join("config").join("autostart");
            let autostart = Autostart::in_folder(PathBuf::from(path), folder.clone()).unwrap();
            assert!(!autostart.is_on().unwrap());
            autostart.set(false).unwrap();
            assert!(!folder.exists(), "turning it off writes nothing");

            autostart.set(true).unwrap();
            assert!(autostart.is_on().unwrap());
            let names = Scratch::names(&folder);
            assert_eq!(names.len(), 1, "one entry and nothing else: {names:?}");
            assert!(names[0].ends_with(".desktop"), "desktops read only *.desktop there: {names:?}");
            assert_eq!(started(&fs::read_to_string(folder.join(&names[0])).unwrap()), path);
            autostart.set(true).unwrap();
            assert!(autostart.is_on().unwrap());

            assert!(!autostart.toggle().unwrap());
            assert!(!autostart.is_on().unwrap());
            assert_eq!(Scratch::names(&folder), Vec::<String>::new());
            autostart.set(false).unwrap();
            assert!(autostart.toggle().unwrap());
            assert!(autostart.is_on().unwrap());
        }
    }

    #[test]
    fn an_entry_for_a_copy_in_another_place_reads_as_off_and_turning_it_on_points_it_here() {
        let scratch = Scratch::new();
        let old = Autostart::in_folder(PathBuf::from("/opt/old/crewcraft"), scratch.0.clone()).unwrap();
        let new = Autostart::in_folder(PathBuf::from("/opt/new/crewcraft"), scratch.0.clone()).unwrap();
        old.set(true).unwrap();
        assert!(!new.is_on().unwrap());
        assert!(new.toggle().unwrap(), "it was off for this copy, so it is turned on");
        assert!(new.is_on().unwrap());
        assert!(!old.is_on().unwrap());
        let names = Scratch::names(&scratch.0);
        assert_eq!(names.len(), 1, "the two copies share one entry: {names:?}");
        assert_eq!(started(&fs::read_to_string(scratch.0.join(&names[0])).unwrap()), "/opt/new/crewcraft");
        // Turning it off removes the entry whichever copy it was for.
        old.set(false).unwrap();
        assert!(!new.is_on().unwrap());
        assert_eq!(Scratch::names(&scratch.0), Vec::<String>::new());
    }

    #[test]
    fn only_its_own_entry_is_written_or_removed() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("autostart");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("other.desktop"), "[Desktop Entry]\nType=Application\nExec=other\n").unwrap();
        // What a link at the entry's name points to is not this app's to write.
        let elsewhere = scratch.0.join("elsewhere");
        fs::write(&elsewhere, "kept").unwrap();
        let autostart = Autostart::in_folder(PathBuf::from("/opt/crewcraft/crewcraft"), folder.clone()).unwrap();
        autostart.set(true).unwrap();
        let name = Scratch::names(&folder).into_iter().find(|name| name != "other.desktop").unwrap();
        autostart.set(false).unwrap();
        std::os::unix::fs::symlink(&elsewhere, folder.join(&name)).unwrap();
        assert!(!autostart.is_on().unwrap());

        autostart.set(true).unwrap();
        assert!(autostart.is_on().unwrap());
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "kept");
        assert!(fs::symlink_metadata(folder.join(&name)).unwrap().is_file(), "the link was replaced by the entry");
        let names = Scratch::names(&folder);
        assert!(names.len() == 2 && names.contains(&name) && names.contains(&"other.desktop".to_owned()), "{names:?}");

        autostart.set(false).unwrap();
        assert_eq!(Scratch::names(&folder), ["other.desktop"]);
        assert_eq!(fs::read_to_string(folder.join("other.desktop")).unwrap(), "[Desktop Entry]\nType=Application\nExec=other\n");
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "kept");
    }

    #[test]
    fn a_path_it_cannot_carry_writes_nothing() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("autostart");
        assert!(Autostart::in_folder(PathBuf::from("/opt/crew\ncraft/crewcraft"), folder.clone()).is_err());
        assert!(Autostart::in_folder(PathBuf::from("crewcraft"), folder.clone()).is_err());
        assert!(!folder.exists());
    }
}
