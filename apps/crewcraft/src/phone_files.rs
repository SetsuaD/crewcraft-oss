//! Files on a phone (task T429). A phone has no file paths to type and no Downloads folder an app may write to by
//! itself: photos and files come from its own pickers, and a received file goes where the person sends it.
//!
//! Owns: what the app asks of a phone (`PhoneFiles`), and the order of things around it (`FileDesk`): the room a pick was
//! for (or that it was for the person's profile picture, T561), the folder the copies are in while they are needed, and one picker or sheet at a time. The copies are ordinary
//! files, so sending and saving them is the worker's existing work.
//!
//! Called by: `app::Controller`. Implemented by: `ios` (iPhone), `crewcraft-android` (T431). Calls: the file system.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_ui_model::library::Put;

/// What became of the picker or the sheet shown last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileNews {
    /// The person is done picking: the copies, none when they left the picker, how many could not be copied, and how many
    /// were left out because they picked more than was asked for.
    Picked { files: Vec<PathBuf>, missed: usize, over: usize },
    /// The person is done with the file handed over: where it is, when the phone does not say so itself, or what went
    /// wrong.
    Kept(Result<Option<String>, String>),
}

/// The phone's own pickers and its way to keep a file. Every call is made from the window's thread and returns at once;
/// `news` says later how it went.
pub trait PhoneFiles: Send + Sync {
    /// A folder of the app's own for copies that are not worth keeping: the phone may clear it, and never backs it up.
    fn folder(&self) -> PathBuf;
    /// Show the picker for photos and videos, or for any file, and copy at most `most` of them into the new folder
    /// `into`, under their own names.
    fn pick(&self, photos: bool, most: usize, into: &Path) -> io::Result<()>;
    /// Hand the file at `path` to the person, to keep or to share.
    fn keep(&self, path: &Path) -> io::Result<()>;
    /// What happened since the last call, if anything.
    fn news(&self) -> Option<FileNews>;
}

/// What the phone is showing the person.
enum Shown {
    /// A picker, for a message in this room, or for its library.
    Picker(String, Option<Put>),
    /// A picker for one photo, for the person's profile picture (task T561).
    Picture,
    /// A way to keep this copy.
    Keeping(PathBuf),
}

/// What the controller does next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Send these copies to the server for `room`, or for its library; each is removed once it was sent.
    Send { room: String, put: Option<Put>, files: Vec<PathBuf> },
    /// Make this copy the person's profile picture, and remove it.
    Picture(PathBuf),
    /// Tell the person what went wrong.
    Say(String),
    /// Tell the person where their file is.
    Kept(String),
}

const NO_PICKER: &str = "The phone could not show its files.";

pub(crate) struct FileDesk {
    phone: Arc<dyn PhoneFiles>,
    folder: PathBuf,
    /// A folder of its own for each pick and each saved file, so equal names never meet.
    turn: u64,
    shown: Option<Shown>,
    /// Files that arrived while the phone was showing something else.
    arrived: VecDeque<PathBuf>,
    /// The copy handed over last. The phone may still read it after it said the person was done (to ask whether the app
    /// may add to the photo library, for one), so it stays until the next pick or saved file, or the next start.
    handed: Option<PathBuf>,
}

impl FileDesk {
    /// Copies an earlier run left behind (it may have ended at any moment) are removed.
    pub(crate) fn new(phone: Arc<dyn PhoneFiles>) -> Self {
        let folder = phone.folder();
        let _ = std::fs::remove_dir_all(&folder);
        Self { phone, folder, turn: 0, shown: None, arrived: VecDeque::new(), handed: None }
    }

    fn next_folder(&mut self) -> io::Result<PathBuf> {
        if let Some(handed) = self.handed.take() {
            remove_copy(&handed);
        }
        self.turn += 1;
        let folder = self.folder.join(self.turn.to_string());
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    /// Whether the phone is showing something whose end nothing else tells the app of.
    pub(crate) fn waiting(&self) -> bool {
        self.shown.is_some()
    }

    /// Show the picker for a message in `room`, or, with `put`, for its library. Nothing happens while the phone still shows something.
    pub(crate) fn pick(&mut self, room: String, put: Option<Put>, photos: bool, most: usize) -> Option<Step> {
        self.show(Shown::Picker(room, put), photos, most)
    }

    /// Show the picker for one photo, for the person's profile picture. Nothing happens while the phone still shows something.
    pub(crate) fn pick_picture(&mut self) -> Option<Step> {
        self.show(Shown::Picture, true, 1)
    }

    fn show(&mut self, picker: Shown, photos: bool, most: usize) -> Option<Step> {
        if self.shown.is_some() || most == 0 {
            return None;
        }
        match self.next_folder().and_then(|into| self.phone.pick(photos, most, &into)) {
            Ok(()) => {
                self.shown = Some(picker);
                None
            }
            Err(_) => Some(Step::Say(NO_PICKER.to_owned())),
        }
    }

    /// Where to save a file named `name` before it is handed to the person.
    pub(crate) fn place(&mut self, name: &str) -> io::Result<PathBuf> {
        Ok(self.next_folder()?.join(safe_name(name)))
    }

    /// The file saved to `path` has arrived. False when it is not one of this desk's.
    pub(crate) fn arrived(&mut self, path: &Path) -> bool {
        let ours = path.starts_with(&self.folder);
        if ours {
            self.arrived.push_back(path.to_owned());
        }
        ours
    }

    /// What happened on the phone since the last call, then the next file that waits to be handed over.
    pub(crate) fn poll(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        if let Some(news) = self.phone.news() {
            match (self.shown.take(), news) {
                (Some(Shown::Picker(room, put)), FileNews::Picked { files, missed, over }) => {
                    steps.extend(left_out(missed, over, put.is_some()).map(Step::Say));
                    if !files.is_empty() {
                        steps.push(Step::Send { room, put, files });
                    }
                }
                (Some(Shown::Picture), FileNews::Picked { files, missed, .. }) => {
                    let mut files = files.into_iter();
                    steps.extend(files.next().map(Step::Picture));
                    files.for_each(|left| remove_copy(&left));
                    steps.extend((missed > 0).then(|| Step::Say("The picture could not be read.".to_owned())));
                }
                (Some(Shown::Keeping(path)), FileNews::Kept(sentence)) => {
                    if let Some(before) = self.handed.replace(path) {
                        remove_copy(&before);
                    }
                    steps.extend(sentence.map_or_else(|wrong| Some(Step::Say(wrong)), |place| place.map(Step::Kept)));
                }
                // News of something this desk did not ask for changes nothing.
                (shown, _) => self.shown = shown,
            }
        }
        while self.shown.is_none()
            && let Some(path) = self.arrived.pop_front()
        {
            match self.phone.keep(&path) {
                Ok(()) => self.shown = Some(Shown::Keeping(path)),
                Err(_) => {
                    remove_copy(&path);
                    steps.push(Step::Say("The phone could not take the file.".to_owned()));
                }
            }
        }
        steps
    }
}

/// What to say when not every picked file is added.
fn left_out(missed: usize, over: usize, library: bool) -> Option<String> {
    let unread = match missed {
        0 => None,
        1 => Some("1 file could not be read and was left out.".to_owned()),
        missed => Some(format!("{missed} files could not be read and were left out.")),
    };
    let takes = if library { "At most {} files are added at a time" } else { "A message takes at most {} files" };
    let over = (over > 0).then(|| format!("{}, so not all were added.", takes.replace("{}", &MAX_ATTACHMENTS.to_string())));
    match (unread, over) {
        (Some(unread), Some(over)) => Some(format!("{unread} {over}")),
        (unread, over) => unread.or(over),
    }
}

/// Remove a copy, and the folder made for it once it is empty.
pub(crate) fn remove_copy(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
}

/// The longest file name kept, in bytes: under what every file system takes, with room for a number.
const MAX_NAME: usize = 200;

/// `name` as one file name in a folder: no separators or control characters, not a name with a meaning of its own, and
/// not too long; the extension stays.
pub fn safe_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let clean = clean.trim();
    if clean.is_empty() || clean.chars().all(|c| c == '.') {
        return "file".to_owned();
    }
    let extension = clean.rfind('.').filter(|at| *at > 0 && clean.len() - at <= 16).map_or("", |at| &clean[at..]);
    let mut stem = clean[..clean.len() - extension.len()].to_owned();
    while stem.len() + extension.len() > MAX_NAME {
        stem.pop();
    }
    stem + extension
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Pretend(PathBuf, Mutex<Option<FileNews>>, Mutex<Vec<(bool, usize, PathBuf)>>);

    impl PhoneFiles for Pretend {
        fn folder(&self) -> PathBuf {
            self.0.clone()
        }
        fn pick(&self, photos: bool, most: usize, into: &Path) -> io::Result<()> {
            self.2.lock().unwrap().push((photos, most, into.to_owned()));
            Ok(())
        }
        fn keep(&self, _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn news(&self) -> Option<FileNews> {
            self.1.lock().unwrap().take()
        }
    }

    #[test]
    fn one_photo_is_picked_for_the_persons_picture_and_others_are_removed() {
        let phone =
            Arc::new(Pretend(std::env::temp_dir().join(format!("crewcraft-pick-{}", std::process::id())), Mutex::default(), Mutex::default()));
        let mut desk = FileDesk::new(phone.clone());
        assert!(desk.pick_picture().is_none() && desk.waiting());
        let (photos, most, into) = phone.2.lock().unwrap()[0].clone();
        assert!(photos && most == 1);
        let files = ["a.jpeg", "b.jpeg"].map(|name| into.join(name)).to_vec();
        files.iter().for_each(|file| std::fs::write(file, "photo").unwrap());
        *phone.1.lock().unwrap() = Some(FileNews::Picked { files: files.clone(), missed: 0, over: 0 });
        assert!(matches!(&desk.poll()[..], [Step::Picture(path)] if *path == files[0]));
        assert!(files[0].exists() && !files[1].exists() && !desk.waiting());
        // One that could not be read is said, and leaving the picker changes nothing.
        for (missed, says) in [(1, 1), (0, 0)] {
            desk.pick_picture();
            *phone.1.lock().unwrap() = Some(FileNews::Picked { files: Vec::new(), missed, over: 0 });
            let steps = desk.poll();
            assert!(steps.len() == says && steps.iter().all(|step| matches!(step, Step::Say(_))));
        }
        std::fs::remove_dir_all(&phone.0).unwrap();
    }
}
