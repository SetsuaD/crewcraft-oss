//! CrewCraft started while it already runs (task T499), as the system does when the person opens a `crewcraft://` link
//! in another program: the app that runs is shown and opens the link, and no second one starts.
//!
//! Owns: the lock that says an app runs with this data folder, and the file through which a second start hands over what
//! it was opened with. Both are in the data folder, which only its person may read, so nobody else on the computer can
//! hand over anything, and no port or socket is opened. Does not own: what a link means (`DesktopApp::open_link`).
//! An invitation is a one-time secret, so it is also kept out of the program's arguments (`out_of_sight`).
//! Called by: `main` before the window opens. Calls: the standard library.
//!
//! The running app looks for the file twice a second and removes it before it acts on it. A second start that sees its
//! file stay there takes it back and opens a window of its own: an app that hangs never keeps the person from CrewCraft.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

/// The environment variable that holds what the app was opened with once `out_of_sight` started it again.
pub const LINK_VARIABLE: &str = "CREWCRAFT_OPENED_WITH";
/// The file the running app keeps locked.
const LOCK_FILE: &str = "running";
/// What a second start hands over.
const HANDED_FILE: &str = "opened-with";
/// The most bytes of it that are read.
const MAX_HANDED: u64 = 1024;
/// How often the running app looks.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long a second start waits for the running app.
pub const PATIENCE: Duration = Duration::from_secs(4);

/// This start is the one that runs with its data folder, until every clone is dropped or the program ends.
#[derive(Debug, Clone)]
pub struct Running {
    _lock: Arc<File>,
    handed: PathBuf,
}

/// What became of a start.
#[derive(Debug)]
pub enum Start {
    /// It is the first with this data folder.
    First(Running),
    /// The app that runs was shown, with what this start was opened with.
    HandedOver,
    /// That cannot be told here, or the app that runs did not answer: open a window, as if it were the first.
    Unknown,
}

/// Start this program again without `link` among its arguments, which every person on a Linux or a BSD computer can read
/// for as long as it runs: an invitation lets whoever has it join. Its environment is its person's alone. Returns only
/// where that is not so, or it cannot be done; the link is then opened as it came.
pub fn out_of_sight(link: &str) {
    #[cfg(all(unix, not(target_os = "ios")))]
    if let Ok(program) = std::env::current_exe() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(program).env(LINK_VARIABLE, link).exec();
    }
    #[cfg(not(all(unix, not(target_os = "ios"))))]
    let _ = link;
}

/// Start with the data folder `dir`, opened with `link` if there is one.
pub fn start(dir: &Path, link: Option<&str>, patience: Duration) -> Start {
    if crate::device_store::create_private_dir(dir).is_err() {
        return Start::Unknown;
    }
    let handed = dir.join(HANDED_FILE);
    let Ok(lock) = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK_FILE)) else { return Start::Unknown };
    match lock.try_lock() {
        Ok(()) => {
            // What an app that ended never took is not opened now.
            let _ = fs::remove_file(&handed);
            Start::First(Running { _lock: Arc::new(lock), handed })
        }
        Err(TryLockError::WouldBlock) => hand_over(dir, &handed, link.unwrap_or_default(), patience),
        Err(TryLockError::Error(_)) => Start::Unknown,
    }
}

fn hand_over(dir: &Path, handed: &Path, link: &str, patience: Duration) -> Start {
    if crate::unsent_file::replace(dir, HANDED_FILE, link.as_bytes()).is_err() {
        return Start::Unknown;
    }
    let end = Instant::now() + patience;
    while Instant::now() < end {
        thread::sleep(Duration::from_millis(50));
        if matches!(fs::metadata(handed), Err(error) if error.kind() == ErrorKind::NotFound) {
            return Start::HandedOver;
        }
    }
    // Taken in this very moment: it was handed over after all.
    match fs::remove_file(handed) {
        Err(error) if error.kind() == ErrorKind::NotFound => Start::HandedOver,
        _ => Start::Unknown,
    }
}

impl Running {
    /// What later starts were opened with, each as it comes: a link, or nothing. `wake` is called after each. The looking
    /// ends with the receiver.
    pub fn later_starts(&self, wake: impl Fn() + Send + 'static) -> Receiver<String> {
        let (sender, receiver) = channel();
        let handed = self.handed.clone();
        thread::spawn(move || {
            // An empty check each time costs one look at a folder; the channel says when nobody listens any more.
            while let Ok(taken) = take(&handed).map_or(Ok(false), |link| sender.send(link).map(|()| true)) {
                if taken {
                    wake();
                }
                thread::sleep(LOOK_EVERY);
            }
        });
        receiver
    }
}

/// What a second start left, removed first, so that it is opened once whatever comes of it.
fn take(handed: &Path) -> Option<String> {
    let size = fs::metadata(handed).ok()?.len();
    let text = if size <= MAX_HANDED { fs::read_to_string(handed).unwrap_or_default() } else { String::new() };
    fs::remove_file(handed).ok()?;
    Some(text)
}
