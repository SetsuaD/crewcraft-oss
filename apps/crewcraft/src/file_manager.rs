//! The libraries of the person's rooms in their computer's file manager (task T550).
//!
//! Owns: how each system is told to show a folder at an address of this computer and to leave it again (`OwnFileManager`), and
//! the libraries for as long as they are shown (`Folders`). What is in them is `library_tree`. Called by: `worker`, which has
//! the session, and `library_tree` for the address people type.

use std::io;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crewcraft_dav::Server;

use crate::library_tree::{Job, LibraryTree, serve_tree};

/// How long a program of the system may take before the app goes on without it.
const PATIENCE: Duration = Duration::from_secs(20);
/// The same when the app is about to close.
const AT_THE_END: Duration = Duration::from_secs(3);

/// Shows folders that are at an `http` address of this computer.
pub trait FileManager: Send + Sync {
    /// Show the folder that is at `names` below `address`. This waits for the system, which asks for the folder meanwhile.
    fn open(&self, address: &str, names: &[String]) -> io::Result<()>;
    /// `address` is about to go: leave nothing of it.
    fn end(&self, address: &str);
}

/// The one this computer has.
pub struct OwnFileManager;

/// What this computer's file manager takes for the folder at `names` below `address`.
#[must_use]
pub fn place(address: &str, names: &[String]) -> String {
    let bare = address.strip_prefix("http://").unwrap_or(address);
    if cfg!(windows) {
        let top = bare.trim_end_matches('/').replacen(':', "@", 1).replace('/', "\\");
        names.iter().fold(format!("\\\\{top}"), |place, name| format!("{place}\\{name}"))
    } else if cfg!(target_os = "linux") {
        crewcraft_dav::below(&format!("dav://{bare}"), names)
    } else {
        crewcraft_dav::below(address, names)
    }
}

/// Run `command`. When it goes on for longer than `most`, it is ended, unless it `stays`: some systems' file managers run in it.
fn run(command: &mut Command, most: Duration, stays: bool) -> io::Result<()> {
    let nothing = std::process::Stdio::null;
    let mut child = command.stdin(nothing()).stdout(nothing()).stderr(nothing()).spawn()?;
    let until = Instant::now() + most;
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(io::Error::other("The system could not show the folder.")),
            None if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            None if stays => return Ok(()),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
}

#[cfg(windows)]
impl OwnFileManager {
    /// Have Windows connect to `address`, or forget it.
    fn connect(address: &str, how: &str, most: Duration) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        run(Command::new("net.exe").args(["use", &place(address, &[]), how, "/y"]).creation_flags(CREATE_NO_WINDOW), most, false)
    }
}

#[cfg(windows)]
impl FileManager for OwnFileManager {
    fn open(&self, address: &str, names: &[String]) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        let place = place(address, names);
        // Explorer says nothing of a folder it cannot show, and opens another one. This asks Windows itself. Its WebClient
        // service runs only when it is needed, and connecting is what starts it.
        let is_there = || std::fs::read_dir(&place).is_ok();
        if !is_there() && (Self::connect(address, "/persistent:no", PATIENCE).is_err() || !is_there()) {
            return Err(io::Error::other("Windows could not open the folder. Its WebClient service has to be on."));
        }
        // A name shown on Windows has no quotes.
        Command::new("explorer.exe").raw_arg(format!("\"{place}\"")).spawn().map(|_| ())
    }

    fn end(&self, address: &str) {
        let _ = Self::connect(address, "/delete", AT_THE_END);
    }
}

#[cfg(target_os = "macos")]
impl OwnFileManager {
    /// Where the folders of `address` are mounted: a place of this person's own.
    fn mounted(address: &str) -> std::path::PathBuf {
        let port = address.rsplit(':').next().and_then(|rest| rest.split('/').next()).unwrap_or_default();
        std::env::temp_dir().join(format!("crewcraft-libraries-{port}")).join("CrewCraft")
    }

    fn is_mounted(at: &std::path::Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let drive = |at: &std::path::Path| std::fs::metadata(at).map(|found| found.dev()).ok();
        at.parent().is_some_and(|above| drive(at).is_some() && drive(at) != drive(above))
    }

    /// Take away what an app that ended without `end` left. The system goes on asking for it, which holds up the Finder.
    fn clear_leftovers() {
        for found in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
            let name = found.file_name();
            let port = name.to_str().and_then(|name| name.strip_prefix("crewcraft-libraries-")).and_then(|port| port.parse().ok());
            let Some(port) = port else { continue };
            if std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).is_ok() {
                continue;
            }
            // Without a look at it first: that would ask the app that is gone.
            let at = found.path().join("CrewCraft");
            let _ = run(Command::new("/sbin/umount").arg("-f").arg(&at), AT_THE_END, false);
            let _ = std::fs::remove_dir(&at);
            let _ = std::fs::remove_dir(found.path());
        }
    }
}

#[cfg(target_os = "macos")]
impl FileManager for OwnFileManager {
    fn open(&self, address: &str, names: &[String]) -> io::Result<()> {
        let at = Self::mounted(address);
        if !Self::is_mounted(&at) {
            Self::clear_leftovers();
            std::fs::create_dir_all(&at)?;
            // Without the system's own questions when the app is gone.
            run(Command::new("/sbin/mount_webdav").args(["-S", "-v", "CrewCraft", address]).arg(&at), PATIENCE, false)?;
        }
        run(Command::new("/usr/bin/open").arg(names.iter().fold(at, |at, name| at.join(name))), PATIENCE, true)
    }

    fn end(&self, address: &str) {
        let at = Self::mounted(address);
        if Self::is_mounted(&at) {
            let _ = run(Command::new("/sbin/umount").arg("-f").arg(&at), AT_THE_END, false);
        }
        // Only when they are empty: what is mounted is the library itself.
        let _ = std::fs::remove_dir(&at);
        let _ = at.parent().map(std::fs::remove_dir);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
impl OwnFileManager {
    fn is_kde() -> bool {
        std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.split(':').any(|name| name == "KDE"))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
impl FileManager for OwnFileManager {
    fn open(&self, address: &str, names: &[String]) -> io::Result<()> {
        let place = place(address, names);
        if Self::is_kde() {
            return run(Command::new("xdg-open").arg(place.replacen("dav://", "webdav://", 1)), PATIENCE, true);
        }
        // The others show only what is mounted. When it is mounted already this says so, and the next step works.
        let _ = run(Command::new("gio").args(["mount", &self::place(address, &[])]), PATIENCE, false);
        match run(Command::new("gio").args(["open", &place]), PATIENCE, true) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => run(Command::new("xdg-open").arg(&place), PATIENCE, true),
            done => done,
        }
    }

    fn end(&self, address: &str) {
        if !Self::is_kde() {
            let _ = run(Command::new("gio").args(["mount", "-u", &place(address, &[])]), AT_THE_END, false);
        }
    }
}

/// The libraries are in the file manager until this is dropped.
pub struct Folders {
    server: Server,
    manager: Arc<dyn FileManager>,
    is_shown: Arc<AtomicBool>,
}

impl Folders {
    /// Make them ready for `manager`. `send` gives each step to whoever has the session; false when nobody has.
    pub fn start(now_ms: u64, manager: Arc<dyn FileManager>, send: impl Fn(Job) -> bool + Send + Sync + 'static) -> io::Result<Self> {
        let is_shown = Arc::new(AtomicBool::new(true));
        let asks = Arc::clone(&is_shown);
        let tree = LibraryTree::sending(now_ms, move |job| asks.load(Ordering::SeqCst) && send(job));
        Ok(Self { server: serve_tree(tree)?, manager, is_shown })
    }

    /// Show the folder at `names`, and tell `done` what came of it. The steps must go on meanwhile.
    pub fn open(&self, names: Vec<String>, done: impl FnOnce(io::Result<()>) + Send + 'static) -> io::Result<()> {
        let (manager, address) = (Arc::clone(&self.manager), self.server.address());
        std::thread::Builder::new().name("file manager".to_owned()).spawn(move || done(manager.open(&address, &names))).map(|_| ())
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        // The steps are taken by the thread that is here now: from now on programs are told that nobody can be asked.
        self.is_shown.store(false, Ordering::SeqCst);
        self.manager.end(&self.server.address());
    }
}
