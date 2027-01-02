//! What stays on this computer: files that a program or the system makes for itself (a lock file, how a folder looks, the
//! half-written copy of a document), and empty ones, which are not a document yet.
//!
//! Many programs save by writing such a file and giving it the document's name, some after giving the document itself
//! such a name. So the tree hears of neither: it is told of new contents for the document, once.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::paths::{is_in, same};
use crate::tree::{Names, Refused};

/// How long a document that was emptied is seen as empty, waiting for what it should have in it.
const EMPTY_FOR: Duration = Duration::from_secs(60);
const MAX_ASIDES: usize = 2000;
/// The most bytes that all of them have.
const MAX_BYTES: u64 = 1024 * 1024 * 1024;

pub(crate) enum What {
    Folder,
    /// Empty when it has no file on this computer.
    File(Option<Spooled>),
    /// The document of the tree with this path, under another name.
    Document(Vec<String>),
    /// That document got new contents: there is nothing under the other name any more, and whoever gave it that name may
    /// still delete it.
    Done,
}

/// A file of this computer that is removed with this.
pub(crate) struct Spooled {
    pub(crate) at: PathBuf,
    pub(crate) size: u64,
}

impl Drop for Spooled {
    fn drop(&mut self) {
        // It may have been taken already.
        let _ = std::fs::remove_file(&self.at);
    }
}

pub(crate) struct Aside {
    pub(crate) path: Vec<String>,
    pub(crate) what: What,
    pub(crate) changed_ms: u64,
    pub(crate) tag: u64,
    until: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Asides {
    all: Vec<Aside>,
    tags: u64,
}

/// Whether a program or the system gives such a name to what it keeps for itself.
pub(crate) fn is_local_name(name: &str) -> bool {
    let name = name.to_lowercase();
    let starts = ["._", ".~", "~", ".goutputstream-", ".trash-", ".nfs", ".fuse_hidden", "(a document being saved by"];
    let ends = ["~", ".tmp", ".swp", ".swo", ".swx", ".crdownload", ".part"];
    let whole = [
        ".ds_store",
        ".localized",
        ".hidden",
        ".trashes",
        ".fseventsd",
        ".temporaryitems",
        ".spotlight-v100",
        ".metadata_never_index",
        ".metadata_never_index_unless_rootfs",
        ".metadata_direct_scope_only",
        ".directory",
        "desktop.ini",
        "thumbs.db",
        "autorun.inf",
    ];
    name.contains(".sb-")
        || starts.iter().any(|start| name.starts_with(start))
        || ends.iter().any(|end| name.ends_with(end))
        || whole.contains(&name.as_str())
}

impl Asides {
    /// Those whose time is over go.
    pub(crate) fn tidy(&mut self) {
        let now = Instant::now();
        self.all.retain(|aside| aside.until.is_none_or(|until| until > now));
    }

    pub(crate) fn at(&self, path: &Names) -> Option<&Aside> {
        self.all.iter().find(|aside| same(&aside.path, path))
    }

    /// Those right in `folder`.
    pub(crate) fn inside(&self, folder: &Names) -> impl Iterator<Item = &Aside> {
        self.all.iter().filter(move |aside| aside.path.len() == folder.len() + 1 && is_in(&aside.path, folder))
    }

    /// Whether the document at `path` goes by another name now.
    pub(crate) fn hides(&self, path: &Names) -> bool {
        self.all.iter().any(|aside| matches!(&aside.what, What::Document(document) if same(document, path)))
    }

    /// Put `what` at `path`, in place of what was there. With `waits`, only for a while.
    pub(crate) fn put(&mut self, path: &Names, what: What, now_ms: u64, waits: bool) -> Result<(), Refused> {
        let size = |what: &What| if let What::File(Some(file)) = what { file.size } else { 0 };
        let there: u64 = self.all.iter().filter(|aside| !same(&aside.path, path)).map(|aside| size(&aside.what)).sum();
        if self.all.len() >= MAX_ASIDES || there + size(&what) > MAX_BYTES {
            return Err(Refused::Full);
        }
        self.tags += 1;
        let until = waits.then(|| Instant::now() + EMPTY_FOR);
        let aside = Aside { path: path.to_vec(), what, changed_ms: now_ms, tag: self.tags, until };
        self.all.retain(|aside| !same(&aside.path, path));
        self.all.push(aside);
        Ok(())
    }

    pub(crate) fn take(&mut self, path: &Names) -> Option<Aside> {
        let at = self.all.iter().position(|aside| same(&aside.path, path))?;
        Some(self.all.swap_remove(at))
    }

    /// Nothing is at `path` any more, nor in it.
    pub(crate) fn forget(&mut self, path: &Names) {
        self.all.retain(|aside| !is_in(&aside.path, path));
    }

    /// The document at `path` has new contents.
    pub(crate) fn written(&mut self, path: &Names) {
        self.all.retain(|aside| !same(&aside.path, path));
        for aside in &mut self.all {
            if matches!(&aside.what, What::Document(document) if same(document, path)) {
                (aside.what, aside.until) = (What::Done, Some(Instant::now() + EMPTY_FOR));
            }
        }
    }

    /// What was at `from`, and in it, is at `to`.
    pub(crate) fn moved(&mut self, from: &Names, to: &Names) {
        let move_one = |path: &mut Vec<String>| {
            if is_in(path, from) {
                *path = to.iter().chain(&path[from.len()..]).cloned().collect();
            }
        };
        for aside in &mut self.all {
            move_one(&mut aside.path);
            if let What::Document(document) = &mut aside.what {
                move_one(document);
            }
        }
    }
}

/// A new name for a file in `folder`, which nobody can guess.
pub(crate) fn new_file(folder: &Path) -> std::io::Result<PathBuf> {
    Ok(folder.join(crate::secret()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_not_taken_for_files_of_the_computer() {
        for name in
            [".DS_Store", "._Plan.pdf", "~$Plan.docx", "~WRD0001.tmp", "Desktop.ini", ".~lock.Plan.odt#", ".Plan.txt.swp", "Plan.txt.sb-1f2e-Qx"]
        {
            assert!(is_local_name(name), "{name}");
        }
        for name in ["Plan.pdf", ".gitignore", "tmp", "a~b.txt", "Thumbs.db.txt", "parts"] {
            assert!(!is_local_name(name), "{name}");
        }
    }
}
