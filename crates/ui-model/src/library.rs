//! What the window asks of a room's library, and what comes of it (task T542, REQUIREMENTS 2.14).
//!
//! Owns: `Ask`, which `Command::Library` carries to the connection worker, and `News`, its answers. The library itself is
//! `client_core::library`.

use std::path::PathBuf;

use crewcraft_client_core::library::{Change, Find, FoundDocument, Page, Place, Version, Where};
use crewcraft_client_core::library_shares::{self, Link, ShareId, Shared};

/// Where a file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    /// Into this folder, as a document of its own.
    New { folder: u32 },
    /// The next version of a document; `seen` is the last one the person knows of.
    Version { entry: u32, seen: u16 },
    /// The next version of the document a link leads to (task T547). `News::Share` says what came of it.
    Share { share: ShareId, seen: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Say what is there, and again whenever that changes, until another place is named.
    Show {
        room: String,
        at: Where,
    },
    /// Nothing is shown any more.
    Close,
    /// Say once what is there after `after`.
    More {
        room: String,
        at: Where,
        after: Place,
    },
    /// Say which versions a document has.
    Versions {
        room: String,
        entry: u32,
    },
    Change {
        room: String,
        change: Change,
    },
    /// Send the file at `path`.
    Put {
        room: String,
        put: Put,
        path: PathBuf,
    },
    /// Documents in the libraries of all rooms (task T546).
    Find(Find),
    /// Links to a document (task T547).
    Share(library_shares::Ask),
    /// Attach a copy of a file they can read, called `name`, to the person's next message in `room` (task T543). It comes as a
    /// sent file does, or as `News::NotAttached`.
    Attach {
        room: String,
        file: [u8; 16],
        name: String,
        size: u64,
    },
    /// Show this folder in the computer's file manager, and with it the libraries of all rooms (task T550).
    OpenFolder {
        room: String,
        folder: u32,
    },
    /// Show them there no more.
    ShutFolders,
}

/// Why a file is not in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotPut {
    /// The person stopped it.
    Stopped,
    /// It did not get to the server, or the server refused it.
    Refused(String),
    /// The folder has a document `entry` of that name, whose last version is `seen`. The file is on the server, as `file`.
    Taken { entry: u32, seen: u16, file: [u8; 16] },
}

/// What came of an ask about links to a document (task T547).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAnswer {
    Made(ShareId),
    Links(Vec<Link>),
    Ended,
    Shared(Box<Shared>),
    /// The new version is on its way.
    Sending,
    /// Its number.
    Saved(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// Whether the server has libraries.
    Offered(bool),
    /// What is there: from the top, or, for `Ask::More`, after `after`.
    Page {
        room: String,
        at: Where,
        after: Option<Place>,
        answer: Result<Page, String>,
    },
    Versions {
        room: String,
        entry: u32,
        answer: Result<Vec<Version>, String>,
    },
    /// What came of a change. The page follows by itself.
    Changed {
        room: String,
        change: Change,
        answer: Result<(), String>,
    },
    /// The documents `Ask::Find` asked for and whether there are more; or why there are none (task T546).
    Found {
        ask: Find,
        answer: Result<(Vec<FoundDocument>, bool), String>,
    },
    /// For `Ask::Share`, and for a file that was put as `Put::Share`, whose number `ask` need not have.
    Share {
        ask: library_shares::Ask,
        answer: Result<LinkAnswer, String>,
    },
    /// Why the file called `name` is not on the next message in `room` (task T543).
    NotAttached {
        room: String,
        name: String,
        why: String,
    },
    /// As many files, picked on a phone, are on their way.
    Adding {
        room: String,
        files: usize,
    },
    /// What came of `Ask::OpenFolder`; the file manager has the libraries from now on, or as before if it says why not.
    Opened(Result<(), String>),
    /// The file manager has them no more: they were asked back, or the person signed out.
    Shut,
    /// What came of a file called `name`.
    Put {
        room: String,
        name: String,
        answer: Result<(), NotPut>,
    },
}
