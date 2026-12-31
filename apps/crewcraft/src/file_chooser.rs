//! The computer's own file chooser, for the files of a message (task T585).
//!
//! Owns: what is on the screen and for which room, and the way to each system's chooser: Windows' and macOS' through
//! `rfd`, a Linux desktop's through its portal on the session bus (`portal.rs`). Called by: `app::DesktopApp`, on the
//! window's thread; `show` returns at once, and `answers` says later what was chosen. A phone has pickers of its own
//! (`phone_files.rs`).
//!
//! Nothing here blocks the window's thread: on macOS a chooser that does runs the system's event loop inside the
//! window's, which ends the app when a file is dragged over it meanwhile.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::Context;

#[cfg(not(any(windows, target_os = "macos")))]
mod portal;

/// What the chooser is called where the system shows a title.
const TITLE: &str = "Attach files";

/// What became of a chooser.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Chosen {
    Files(Vec<PathBuf>),
    /// The person closed it.
    Nothing,
    /// It could not be shown.
    Unavailable,
}

/// The choosers on the screen. A Linux desktop may let the person ask for a second one while the first is open, perhaps
/// out of sight behind the window: what they choose in either counts.
#[derive(Default)]
pub(crate) struct FileChooser {
    open: Vec<(String, Receiver<Chosen>)>,
}

impl FileChooser {
    /// Show a chooser over `window` for files to attach in `room`.
    pub(crate) fn show(&mut self, room: String, window: &eframe::Frame, context: &Context) {
        let (chosen, answer) = channel();
        let context = context.clone();
        self.open.push((room, answer));
        // When this cannot start, `chosen` is dropped, which `answers` takes for a chooser that could not be shown.
        ask(window, move |what| {
            let _ = chosen.send(what);
            context.request_repaint();
        });
    }

    /// The choosers that are done since the last call, with the room each was for.
    pub(crate) fn answers(&mut self) -> Vec<(String, Chosen)> {
        let mut done = Vec::new();
        self.open.retain(|(room, answer)| {
            let what = match answer.try_recv() {
                Ok(what) => what,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Chosen::Unavailable,
            };
            done.push((room.clone(), what));
            false
        });
        done
    }
}

/// On macOS the chooser is a sheet of `window`, made here on its thread; on Windows it runs on a thread of its own and
/// `window` takes no input meanwhile. Either way another thread waits for the answer.
#[cfg(any(windows, target_os = "macos"))]
fn ask(window: &eframe::Frame, answer: impl FnOnce(Chosen) + Send + 'static) {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

    // Without a window to belong to, macOS' chooser would block this thread.
    if window.window_handle().is_err() || window.display_handle().is_err() {
        return;
    }
    let chooser = rfd::AsyncFileDialog::new().set_title(TITLE).set_parent(window).pick_files();
    wait(move || {
        let files = pollster::block_on(chooser);
        answer(files.map_or(Chosen::Nothing, |files| Chosen::Files(files.iter().map(|file| file.path().to_path_buf()).collect())));
    });
}

#[cfg(not(any(windows, target_os = "macos")))]
fn ask(window: &eframe::Frame, answer: impl FnOnce(Chosen) + Send + 'static) {
    let over = portal::window_name(window);
    wait(move || {
        let asked = zbus::blocking::Connection::session().and_then(|bus| portal::choose(&bus, &over, TITLE));
        answer(asked.unwrap_or(Chosen::Unavailable));
    });
}

fn wait(on: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("crewcraft-file-chooser".to_owned()).spawn(on);
}
