//! Files on their way to and from the server, a part at a time (task T527), so that messages and calls go on between the
//! parts. A transfer whose connection is lost goes on where it was once the session is back.
//!
//! Owns: `Upload` and `Download`, one file each, and `Transfers`, what the connection worker has to do. Called by:
//! `worker.rs`; `signed_in.rs` for a whole file at once. Calls: `SignedInSession`, for one part.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_client_core::camera_notes::WithoutNotes;
use crewcraft_desktop_ui::pasted::{self, ColorImage};
use crewcraft_proto::request::MAX_CHUNK;
use crewcraft_ui_model::Transfer;
use crewcraft_ui_model::library::Put;
use sha2::{Digest, Sha256};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::signed_in::{FileOpError, SignedInSession, Uploaded};

/// The first part of a file, in bytes. Later ones are larger while they pass quickly and smaller while they pass slowly:
/// nothing else is sent before a part is through.
pub(crate) const FIRST_PART: usize = 64 * 1024;
const LEAST_PART: usize = 16 * 1024;
const QUICK: Duration = Duration::from_millis(250);
const SLOW: Duration = Duration::from_secs(1);
/// How often in a row one transfer may lose the connection before it is given up: it may be what the server closes it for.
const TRIES: u32 = 3;
/// A file that is through before this is not shown on its way.
const SHOWN_AFTER: Duration = Duration::from_secs(1);

/// What an upload reads from.
pub(crate) trait Source: Read + Seek + Send {}

impl<T: Read + Seek + Send> Source for T {}

fn local(error: io::Error) -> FileOpError {
    FileOpError::Local(error.kind())
}

/// A file the server has been told of, and how much of it is there.
pub(crate) struct Upload {
    upload: [u8; 16],
    name: String,
    size: u64,
    file: WithoutNotes<Box<dyn Source>>,
    /// Where `part` belongs, which was read and is not there yet.
    offset: u64,
    part: Vec<u8>,
}

impl Upload {
    /// Read `file` once for its hash, and announce it. A photo or video goes without what the camera wrote about it
    /// (task T432).
    pub(crate) fn begin(session: &mut SignedInSession, room: &str, name: String, file: Box<dyn Source>) -> Result<Self, FileOpError> {
        let mut file = WithoutNotes::new(file).map_err(local)?;
        let size = file.size();
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; MAX_CHUNK];
        loop {
            let read = file.read(&mut buffer).map_err(local)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        let upload = session.upload_begin(room, &name, size, hasher.finalize().into())?;
        file.rewind();
        Ok(Self { upload, name, size, file, offset: 0, part: Vec::new() })
    }

    /// As `begin`, for the file at `path` under its own name.
    pub(crate) fn begin_at(session: &mut SignedInSession, room: &str, path: &Path) -> Result<Self, FileOpError> {
        let name = path.file_name().and_then(|name| name.to_str()).ok_or(FileOpError::Local(io::ErrorKind::InvalidInput))?;
        let file = File::open(path).map_err(local)?;
        Self::begin(session, room, name.to_owned(), Box::new(file))
    }

    /// Send the next part, at most `most` bytes. After the last one, the file as the server knows it.
    pub(crate) fn part(&mut self, session: &mut SignedInSession, most: usize) -> Result<Option<Uploaded>, FileOpError> {
        if self.part.is_empty() {
            let mut part = vec![0u8; most];
            let read = self.file.read(&mut part).map_err(local)?;
            part.truncate(read);
            self.part = part;
        }
        if self.part.is_empty() {
            let file = session.upload_finish(self.upload)?;
            return Ok(Some(Uploaded { file, name: self.name.clone(), size: self.size }));
        }
        session.upload_part(self.upload, self.offset, &self.part)?;
        self.offset += self.part.len() as u64;
        self.part.clear();
        Ok(None)
    }

    /// Have the server forget what it has of a file that is not all there: it does when told that this was all.
    fn cancel(&self, session: &mut SignedInSession) {
        if self.offset < self.size {
            let _ = session.upload_finish(self.upload);
        }
    }

    /// How many bytes are there, and of how many.
    pub(crate) fn progress(&self) -> (u64, u64) {
        (self.offset, self.size)
    }
}

/// File `file` of the server, and what came of its `size` bytes.
pub(crate) struct Download<W> {
    file: [u8; 16],
    size: u64,
    offset: u64,
    pub(crate) out: W,
}

impl<W: Write> Download<W> {
    pub(crate) fn new(file: [u8; 16], size: u64, out: W) -> Self {
        Self { file, size, offset: 0, out }
    }

    /// Fetch the next part, at most `most` bytes. Whether that was all.
    pub(crate) fn part(&mut self, session: &mut SignedInSession, most: usize) -> Result<bool, FileOpError> {
        let left = self.size.saturating_sub(self.offset);
        if left > 0 {
            let data = session.download_part(self.file, self.offset, u32::try_from(left.min(most as u64)).unwrap_or(u32::MAX))?;
            if data.is_empty() {
                return Err(FileOpError::Lab(LabError::Chat(ChatError::UnexpectedResponse)));
            }
            self.out.write_all(&data).map_err(local)?;
            self.offset += data.len() as u64;
        }
        Ok(self.offset >= self.size)
    }
}

/// A download into a new file, which is removed again unless all of it came.
pub(crate) struct Save {
    // Closed before `unfinished` removes it.
    download: Download<File>,
    unfinished: Unfinished,
}

impl Save {
    /// `to` must not exist.
    pub(crate) fn begin(file: [u8; 16], size: u64, to: &Path) -> Result<Self, FileOpError> {
        let out = OpenOptions::new().write(true).create_new(true).open(to).map_err(local)?;
        Ok(Self { download: Download::new(file, size, out), unfinished: Unfinished(Some(to.to_owned())) })
    }

    /// Fetch the next part. After the last one, where the file is.
    pub(crate) fn part(&mut self, session: &mut SignedInSession, most: usize) -> Result<Option<PathBuf>, FileOpError> {
        if !self.download.part(session, most)? {
            return Ok(None);
        }
        self.download.out.sync_all().map_err(local)?;
        Ok(self.unfinished.0.take())
    }
}

/// A file to remove when this is dropped.
struct Unfinished(Option<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A copy made only to upload it (task T429), removed when this is dropped.
pub(crate) struct OwnCopy(pub(crate) PathBuf);

impl Drop for OwnCopy {
    fn drop(&mut self) {
        crate::phone_files::remove_copy(&self.0);
    }
}

/// A file to upload.
pub(crate) enum From {
    Path(PathBuf),
    Copy(OwnCopy),
    /// A picture that is no file yet (task T472), and the name it gets.
    Picture(String, Arc<ColorImage>),
    /// A file only this app has, such as a voice message (task T567), and the name it gets.
    Bytes(String, Vec<u8>),
}

impl From {
    /// What the file is called.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Path(path) | Self::Copy(OwnCopy(path)) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Self::Picture(name, _) | Self::Bytes(name, _) => name.clone(),
        }
    }
}

/// What an upload is for: a message in the room, or, with `put`, its library.
#[derive(Clone)]
pub(crate) struct For {
    pub(crate) room: String,
    pub(crate) put: Option<Put>,
    /// What the file is called.
    pub(crate) name: String,
}

/// What every transfer that is shown has.
struct Shown {
    id: u64,
    since: Instant,
}

impl Shown {
    /// The transfer, `through` as many bytes of as many if it is under way.
    fn transfer(&self, name: &str, saving: bool, through: Option<(u64, u64)>) -> Option<Transfer> {
        let percent = through.map(|(done, size)| u8::try_from(done.saturating_mul(100) / size.max(1)).unwrap_or(100));
        (self.since.elapsed() >= SHOWN_AFTER).then(|| Transfer { id: self.id, name: name.to_owned(), saving, percent })
    }
}

struct UploadJob {
    shown: Shown,
    to: For,
    from: From,
    under_way: Option<Upload>,
}

impl UploadJob {
    fn transfer(&self) -> Option<Transfer> {
        self.shown.transfer(&self.to.name, false, self.under_way.as_ref().map(Upload::progress))
    }

    fn step(&mut self, session: &mut SignedInSession, most: usize) -> Result<Option<Uploaded>, FileOpError> {
        if let Some(upload) = &mut self.under_way {
            return upload.part(session, most);
        }
        self.under_way = Some(match &self.from {
            From::Bytes(name, file) => Upload::begin(session, &self.to.room, name.clone(), Box::new(io::Cursor::new(file.clone())))?,
            From::Path(path) | From::Copy(OwnCopy(path)) => Upload::begin_at(session, &self.to.room, path)?,
            From::Picture(name, picture) => {
                let file = pasted::png(picture).ok_or(FileOpError::Local(io::ErrorKind::InvalidData))?;
                Upload::begin(session, &self.to.room, name.clone(), Box::new(io::Cursor::new(file)))?
            }
        });
        Ok(None)
    }
}

struct SaveJob {
    shown: Shown,
    file: [u8; 16],
    size: u64,
    name: String,
    to: Option<PathBuf>,
    under_way: Option<Save>,
}

impl SaveJob {
    fn transfer(&self) -> Option<Transfer> {
        self.shown.transfer(&self.name, true, self.under_way.as_ref().map(|save| (save.download.offset, save.download.size)))
    }

    fn step(&mut self, session: &mut SignedInSession, most: usize) -> Result<Option<PathBuf>, FileOpError> {
        if let Some(save) = &mut self.under_way {
            return save.part(session, most);
        }
        // Chosen now: the file saved before it may have the same name.
        let to = self.to.clone().or_else(|| crate::worker::downloads_path(&self.name)).ok_or(FileOpError::Local(io::ErrorKind::NotFound))?;
        self.under_way = Some(Save::begin(self.file, self.size, &to)?);
        Ok(None)
    }
}

/// What came of a transfer.
pub(crate) enum Outcome {
    Uploaded {
        to: For,
        file: Uploaded,
    },
    Saved(PathBuf),
    /// Empty if it could not be fetched.
    Preview {
        file: [u8; 16],
        bytes: Vec<u8>,
    },
    /// And what the file was for, if it was one to send and will not be sent.
    Failed {
        error: FileOpError,
        not_added: Option<For>,
    },
}

#[derive(Clone, Copy)]
enum Kind {
    Upload,
    Save,
    Preview,
}

/// Every file to send or fetch. Those of one kind go one after another, so that files stay in the order they were added in;
/// the kinds take turns, so that a picture in the conversation does not wait for a film.
pub(crate) struct Transfers {
    uploads: VecDeque<UploadJob>,
    saves: VecDeque<SaveJob>,
    previews: VecDeque<Download<Vec<u8>>>,
    /// The kinds, the one whose turn is next in front.
    turns: [Kind; 3],
    /// How large the next part is.
    part: usize,
    /// How often in a row a part lost the connection.
    lost: u32,
    last_id: u64,
    /// What `news` said last.
    told: Vec<Transfer>,
}

impl Default for Transfers {
    fn default() -> Self {
        Self {
            uploads: VecDeque::new(),
            saves: VecDeque::new(),
            previews: VecDeque::new(),
            turns: [Kind::Upload, Kind::Save, Kind::Preview],
            part: FIRST_PART,
            lost: 0,
            last_id: 0,
            told: Vec::new(),
        }
    }
}

impl Transfers {
    /// For a message in `room`, or, with `put`, for its library.
    pub(crate) fn upload(&mut self, room: String, put: Option<Put>, from: From) {
        let shown = self.new_one();
        let to = For { room, put, name: from.name() };
        self.uploads.push_back(UploadJob { shown, to, from, under_way: None });
    }

    /// With no `to`, a new file called `name` in the Downloads folder.
    pub(crate) fn save(&mut self, file: [u8; 16], size: u64, name: String, to: Option<PathBuf>) {
        let shown = self.new_one();
        self.saves.push_back(SaveJob { shown, file, size, name, to, under_way: None });
    }

    pub(crate) fn preview(&mut self, file: [u8; 16], size: u64) {
        self.previews.push_back(Download::new(file, size, Vec::new()));
    }

    fn new_one(&mut self) -> Shown {
        self.last_id += 1;
        Shown { id: self.last_id, since: Instant::now() }
    }

    /// Give up all of them.
    pub(crate) fn give_up(&mut self) {
        self.uploads.clear();
        self.saves.clear();
        self.previews.clear();
    }

    /// Give up the one shown as `id`. What it was for, if it was one to send.
    pub(crate) fn stop(&mut self, id: u64, session: Option<&mut SignedInSession>) -> Option<For> {
        self.saves.retain(|job| job.shown.id != id);
        let at = self.uploads.iter().position(|job| job.shown.id == id)?;
        let job = self.uploads.remove(at)?;
        if let (Some(upload), Some(session)) = (&job.under_way, session) {
            upload.cancel(session);
        }
        Some(job.to)
    }

    /// The files on their way that take a while, if that changed.
    pub(crate) fn news(&mut self) -> Option<Vec<Transfer>> {
        let now: Vec<_> = self.uploads.iter().filter_map(UploadJob::transfer).chain(self.saves.iter().filter_map(SaveJob::transfer)).collect();
        (self.told != now).then(|| {
            self.told.clone_from(&now);
            now
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.uploads.is_empty() && self.saves.is_empty() && self.previews.is_empty()
    }

    /// Send or fetch one part. What came of its transfer, if that is over, or that the connection was lost: then the
    /// same part is next again.
    pub(crate) fn step(&mut self, session: &mut SignedInSession) -> Option<Outcome> {
        let waiting = |kind: &Kind| match kind {
            Kind::Upload => !self.uploads.is_empty(),
            Kind::Save => !self.saves.is_empty(),
            Kind::Preview => !self.previews.is_empty(),
        };
        let turn = self.turns.iter().position(waiting)?;
        let kind = self.turns[turn];
        let (most, started) = (self.part, Instant::now());
        let done = match kind {
            Kind::Upload => {
                let job = self.uploads.front_mut()?;
                job.step(session, most).map(|done| done.map(|file| Outcome::Uploaded { to: job.to.clone(), file }))
            }
            Kind::Save => self.saves.front_mut()?.step(session, most).map(|done| done.map(Outcome::Saved)),
            Kind::Preview => {
                let job = self.previews.front_mut()?;
                job.part(session, most).map(|done| done.then(|| Outcome::Preview { file: job.file, bytes: std::mem::take(&mut job.out) }))
            }
        };
        let outcome = match done {
            Ok(outcome) => {
                self.lost = 0;
                self.part = next_part(most, started.elapsed());
                // The others first, the next time.
                self.turns[turn..].rotate_left(1);
                outcome?
            }
            Err(error) if is_lost(&error) && self.lost + 1 < TRIES => {
                self.lost += 1;
                self.part = LEAST_PART;
                return Some(Outcome::Failed { error, not_added: None });
            }
            Err(error) => {
                self.lost = 0;
                let not_added = self.uploads.front().filter(|_| matches!(kind, Kind::Upload)).map(|job| job.to.clone());
                match (kind, self.previews.front()) {
                    // A preview that cannot be fetched is shown as the file chip it already is.
                    (Kind::Preview, Some(job)) => Outcome::Preview { file: job.file, bytes: Vec::new() },
                    _ => Outcome::Failed { error, not_added },
                }
            }
        };
        match kind {
            Kind::Upload => drop(self.uploads.pop_front()),
            Kind::Save => drop(self.saves.pop_front()),
            Kind::Preview => drop(self.previews.pop_front()),
        }
        Some(outcome)
    }
}

fn is_lost(error: &FileOpError) -> bool {
    matches!(error, FileOpError::Lab(LabError::Chat(ChatError::Io(_) | ChatError::Closed)))
}

/// How large a part is to be after one of `part` bytes that took `took`.
pub(crate) fn next_part(part: usize, took: Duration) -> usize {
    if took < QUICK {
        (part * 2).min(MAX_CHUNK)
    } else if took > SLOW {
        (part / 2).max(LEAST_PART)
    } else {
        part
    }
}
