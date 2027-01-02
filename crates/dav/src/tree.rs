//! What the server shows: folders and files, named by the path to them. Whoever has them implements `Tree`; the server
//! calls it for one request at a time.

use std::io::{Read, Seek};
use std::path::Path;

/// The names from the top down; empty for the top itself. No name is empty, `.` or `..`, or has a slash or a control
/// character in it.
pub type Names = [String];

/// A folder, or a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// `None` for a folder.
    pub file: Option<File>,
    pub changed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub size: u64,
    /// Another one whenever the contents are others: letters, digits, `-` and `_`.
    pub tag: String,
}

/// Why something was not done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NotThere,
    /// The folder it should go into is not there.
    NoFolder,
    Taken,
    NotAllowed,
    /// Somebody else changed it meanwhile.
    Conflict,
    BadName,
    TooLarge,
    Full,
    /// Nobody can be asked now.
    Offline,
}

/// What a file has in it.
pub trait Contents: Read + Seek + Send {}

impl<T: Read + Seek + Send> Contents for T {}

pub trait Tree: Send {
    fn node(&mut self, path: &Names) -> Result<Node, Refused>;
    /// What is in the folder at `path`, without what is in the folders there.
    fn list(&mut self, path: &Names) -> Result<Vec<Node>, Refused>;
    fn read(&mut self, path: &Names) -> Result<Box<dyn Contents>, Refused>;
    /// Make the file at `path`, or give it other contents: those of the file `from` of this computer, which is removed
    /// afterwards.
    fn write(&mut self, path: &Names, from: &Path, size: u64) -> Result<(), Refused>;
    fn make_folder(&mut self, path: &Names) -> Result<(), Refused>;
    /// A folder goes with what is in it.
    fn remove(&mut self, path: &Names) -> Result<(), Refused>;
    /// Nothing is at `to`, or a file is at both: then the one at `to` has the contents of the other one from then on.
    fn move_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused>;
    /// As `move_to`, but `from` stays.
    fn copy_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused>;
}
