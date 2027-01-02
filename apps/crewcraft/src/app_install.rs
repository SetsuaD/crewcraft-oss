//! Putting a newer version of the app in the place of the one that runs, and starting it (docs/REQUIREMENTS.md 2.21; task
//! T599).
//!
//! Owns: which installations of the app can do that for themselves (`Program::here`), and doing it. An AppImage is one file
//! and a macOS app one folder: the new one is made next to the old one and takes its name, so there is always a whole one.
//! On Windows the installer does it, and Windows asks the person for permission first. A Linux package is updated by the
//! system's own package manager, and a phone by its store: neither is offered this.
//! Called by: `app.rs` with a package that was checked (`app_package`), and `main.rs`. Calls: the system's own tools.
//!
//! The new version may start only when this one has ended, since one that runs is shown in place of a second one
//! (`second_start`). So a helper waits for that: this program itself, or the new version, started with `after-update`. It
//! waits for the end of its input, which this app holds open for as long as it runs. On Windows the helper is a copy in the
//! data folder, because the installer cannot replace a program that runs.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;

use crate::app_package::{Package, Place};

/// The word that `main` runs `after` for.
pub const AFTER_UPDATE: &str = "after-update";
/// What the helper leaves next to the package when the installer did not do it.
const NOT_UPDATED: &str = "not-updated";

/// The program that runs, where it can be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// Installed by the Windows installer.
    Installed(PathBuf),
    AppImage(PathBuf),
    /// The folder `CrewCraft.app`, and where in it the program is.
    Bundle(PathBuf, PathBuf),
}

impl Program {
    /// The one that runs, and what releases call this computer.
    pub fn here() -> Option<(Self, String)> {
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        let running = std::env::current_exe().ok()?;
        if cfg!(windows) {
            let installed = std::env::var_os("ProgramFiles").is_some_and(|folder| running.starts_with(folder));
            installed.then(|| (Self::Installed(running), format!("windows-{arch}")))
        } else if cfg!(target_os = "macos") {
            let bundle = running.ancestors().find(|folder| folder.extension().is_some_and(|end| end == "app"))?;
            // macOS runs an app that was never moved out of the disk image or the Downloads folder from a copy it hides.
            let hidden = running.to_str().is_none_or(|path| path.contains("/AppTranslocation/"));
            let program = running.strip_prefix(bundle).ok()?.to_owned();
            (!hidden && can_change(bundle)).then(|| (Self::Bundle(bundle.to_owned(), program), "macos-universal".to_owned()))
        } else if cfg!(target_os = "linux") {
            let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
            (image.is_file() && can_change(&image)).then(|| (Self::AppImage(image), format!("linux-{arch}")))
        } else {
            None
        }
    }

    /// Put `package` in this program's place, and start the helper. The new version starts when the app ends, which must be
    /// next, and holds the answer until then.
    pub fn update(&self, package: &Package) -> io::Result<ChildStdin> {
        package.check()?;
        let folder = package.path.parent().ok_or(io::ErrorKind::NotFound)?;
        let mut helper = match self {
            Self::Installed(program) => {
                let copy = folder.join("crewcraft-update.exe");
                fs::copy(program, &copy)?;
                let mut helper = Command::new(copy);
                helper.arg(AFTER_UPDATE).arg(program).arg(&package.path);
                helper
            }
            Self::AppImage(image) => {
                let new = beside(image, "new");
                let made = fs::copy(&package.path, &new).and_then(|_| runnable(&new)).and_then(|()| fs::rename(&new, image));
                if made.is_err() {
                    let _ = fs::remove_file(&new);
                }
                made?;
                let mut helper = Command::new(image);
                helper.arg(AFTER_UPDATE).arg(image);
                helper
            }
            Self::Bundle(bundle, program) => {
                replace_bundle(bundle, &package.path, &folder.join("image"))?;
                let mut helper = Command::new(bundle.join(program));
                helper.arg(AFTER_UPDATE).arg(bundle);
                helper
            }
        };
        let mut helper = helper.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        helper.stdin.take().ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }
}

/// Puts a package in the app's place, as `Program::update` does.
pub type Install = Arc<dyn Fn(&Package) -> io::Result<Option<ChildStdin>> + Send + Sync>;

/// How an app that can replace itself gets its newer versions.
#[derive(Clone)]
pub struct Updater {
    pub place: Place,
    pub install: Install,
}

impl Updater {
    /// For the app that runs, with its data in `dir`; `None` where something else updates it.
    pub fn here(dir: &Path) -> Option<Self> {
        let (program, platform) = Program::here()?;
        Some(Self { place: Place::new(dir, &platform)?, install: Arc::new(move |package| program.update(package).map(Some)) })
    }
}

/// What the helper does: wait until the app ended, run the installer `package` if there is one, and start `program`.
pub fn after(program: &Path, package: Option<&Path>) -> io::Result<()> {
    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    let installed = package.map_or(Ok(()), |package| run_installer(package, program));
    if let (Err(problem), Some(folder)) = (&installed, package.and_then(Path::parent)) {
        fs::write(folder.join(NOT_UPDATED), problem.to_string())?;
    }
    if program.is_dir() {
        // As the person would, so that macOS sees the app and not this helper.
        return run(Command::new("/usr/bin/open").arg(program));
    }
    let mut start = Command::new(program);
    if cfg!(target_os = "linux") {
        // Each AppImage serves its own files for as long as something holds a pipe that it hands on to what it starts. Hold
        // none of them, or this one and the old one would stay until the new one ends.
        start = Command::new("/bin/sh");
        start.args(["-c", "exec 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&-; exec \"$0\""]).arg(program);
    }
    start.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}

/// Why the last update did not happen, told once: `dir` is the app's data folder.
pub fn not_updated(dir: &Path) -> Option<String> {
    let versions = fs::read_dir(dir.join(crate::app_package::FOLDER)).ok()?;
    let note = versions.flatten().map(|version| version.path().join(NOT_UPDATED)).find(|note| note.is_file())?;
    let mut why = String::new();
    let read = fs::File::open(&note).and_then(|file| file.take(512).read_to_string(&mut why));
    fs::remove_file(&note).and(read).ok()?;
    let why: String = why.chars().filter(|sign| !sign.is_control()).collect();
    Some(format!("CrewCraft was not updated: {why}. Try again, or ask your administrator."))
}

/// `Program Files` belongs to the computer, so Windows asks for permission. The installer shows how far it is.
fn run_installer(package: &Path, program: &Path) -> io::Result<()> {
    let system = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let mut installer = Command::new(Path::new(&system).join("System32").join("msiexec.exe"));
    installer.arg("/i").arg(package).args(["/passive", "/norestart"]);
    // Where the person put it the first time.
    #[cfg(windows)]
    if let Some(folder) = program.parent().and_then(Path::to_str) {
        std::os::windows::process::CommandExt::raw_arg(&mut installer, format!("INSTALLDIR=\"{folder}\""));
    }
    #[cfg(not(windows))]
    let _ = program;
    match installer.status()?.code() {
        // The second: done, and Windows wants to be restarted some time.
        Some(0 | 3010) => Ok(()),
        Some(1602) => Err(io::Error::other("the installation was cancelled")),
        code => Err(io::Error::other(format!("the installer ended with {}", code.map_or_else(|| "no answer".to_owned(), |code| code.to_string())))),
    }
}

/// Whether what is at `path` can be replaced: a new file can be made next to it.
fn can_change(path: &Path) -> bool {
    let trial = beside(path, "trial");
    let made = fs::OpenOptions::new().write(true).create_new(true).open(&trial).is_ok();
    made && fs::remove_file(&trial).is_ok()
}

/// A name next to `path` that nobody else uses.
fn beside(path: &Path, what: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{}.{what}", std::process::id()))
}

fn runnable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    fs::File::open(path)?.sync_all()
}

/// Put the app of the disk image `package` where `bundle` is, by way of the folder `image`.
fn replace_bundle(bundle: &Path, package: &Path, image: &Path) -> io::Result<()> {
    fs::create_dir_all(image)?;
    run(Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(image).arg(package))?;
    let (new, old) = (beside(bundle, "new"), beside(bundle, "old"));
    let copied = run(Command::new("/usr/bin/ditto").arg(image.join("CrewCraft.app")).arg(&new));
    let _ = run(Command::new("/usr/bin/hdiutil").args(["detach", "-force"]).arg(image));
    let placed = copied.and_then(|()| fs::rename(bundle, &old)).and_then(|()| {
        fs::rename(&new, bundle).inspect_err(|_| {
            let _ = fs::rename(&old, bundle);
        })
    });
    for rest in [&new, &old] {
        if rest.exists() && bundle.exists() {
            let _ = fs::remove_dir_all(rest);
        }
    }
    placed
}

fn run(command: &mut Command) -> io::Result<()> {
    let done = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if done.success() { Ok(()) } else { Err(io::Error::other(format!("{} failed", command.get_program().to_string_lossy()))) }
}
