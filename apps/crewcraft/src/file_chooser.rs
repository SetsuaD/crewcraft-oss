//! The computer's own file chooser (task T585), for whatever the window wants files for (`FilesFor`).
//!
//! Owns: what is on the screen and what for, and the way to each system's chooser: Windows' and macOS' through
//! `rfd`, a Linux desktop's through its portal on the session bus (`portal.rs`). Called by: `app::DesktopApp`, on the
//! window's thread; `show` returns at once, and `answers` says later what was chosen. A phone has pickers of its own
//! (`phone_files.rs`).
//!
//! Nothing here blocks the window's thread: on macOS a chooser that does runs the system's event loop inside the
//! window's, which ends the app when a file is dragged over it meanwhile.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use crewcraft_desktop_ui::FilesFor;
use crewcraft_ui_model::library::Put;
use eframe::egui::Context;

#[cfg(not(any(windows, target_os = "macos")))]
mod portal;

/// What the chooser is called where the system shows a title.
fn title(wanted: &FilesFor) -> &'static str {
    match wanted {
        FilesFor::Message { .. } => "Attach files",
        FilesFor::Library { put: Put::New { .. }, .. } => "Add files",
        FilesFor::Library { .. } => "Add a version",
        FilesFor::Picture => "Choose a picture",
        FilesFor::Theme => "Choose a theme file",
        FilesFor::Logo => "Choose a logo",
    }
}

/// What a chooser is to show.
#[derive(Clone, Copy)]
struct Asked {
    title: &'static str,
    /// More than one file can be chosen.
    several: bool,
    /// Only pictures that the app can read (`PICTURES`) are offered.
    pictures: bool,
}

/// The kinds of picture the app can make a person's picture from: how their names end, and what a desktop calls them.
#[cfg(any(windows, target_os = "macos"))]
const PICTURES: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
#[cfg(not(any(windows, target_os = "macos")))]
const PICTURES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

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
    open: Vec<(FilesFor, Receiver<Chosen>)>,
}

impl FileChooser {
    /// Show a chooser over `window`.
    pub(crate) fn show(&mut self, wanted: FilesFor, window: &eframe::Frame, context: &Context) {
        let (chosen, answer) = channel();
        let context = context.clone();
        let what = Asked { title: title(&wanted), several: wanted.several(), pictures: matches!(wanted, FilesFor::Picture | FilesFor::Logo) };
        self.open.push((wanted, answer));
        // When this cannot start, `chosen` is dropped, which `answers` takes for a chooser that could not be shown.
        ask(window, what, move |chose| {
            let _ = chosen.send(chose);
            context.request_repaint();
        });
    }

    /// The choosers that are done since the last call, with what each was for.
    pub(crate) fn answers(&mut self) -> Vec<(FilesFor, Chosen)> {
        let mut done = Vec::new();
        self.open.retain(|(wanted, answer)| {
            let what = match answer.try_recv() {
                Ok(what) => what,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Chosen::Unavailable,
            };
            done.push((wanted.clone(), what));
            false
        });
        done
    }
}

/// On macOS the chooser is a sheet of `window`, made here on its thread; on Windows it runs on a thread of its own and
/// `window` takes no input meanwhile. Either way another thread waits for the answer.
#[cfg(any(windows, target_os = "macos"))]
fn ask(window: &eframe::Frame, asked: Asked, answer: impl FnOnce(Chosen) + Send + 'static) {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

    // Without a window to belong to, macOS' chooser would block this thread.
    if window.window_handle().is_err() || window.display_handle().is_err() {
        return;
    }
    let chooser = rfd::AsyncFileDialog::new().set_title(asked.title).set_parent(window);
    let chooser = if asked.pictures { chooser.add_filter("Pictures", &PICTURES) } else { chooser };
    let chosen = |files: Option<Vec<rfd::FileHandle>>| {
        files.map_or(Chosen::Nothing, |files| Chosen::Files(files.iter().map(|file| file.path().to_path_buf()).collect()))
    };
    if asked.several {
        let files = chooser.pick_files();
        wait(move || answer(chosen(pollster::block_on(files))));
    } else {
        let file = chooser.pick_file();
        wait(move || answer(chosen(pollster::block_on(file).map(|file| vec![file]))));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn ask(window: &eframe::Frame, asked: Asked, answer: impl FnOnce(Chosen) + Send + 'static) {
    let over = portal::window_name(window);
    wait(move || {
        let chosen = zbus::blocking::Connection::session().and_then(|bus| portal::choose(&bus, &over, asked));
        answer(chosen.unwrap_or(Chosen::Unavailable));
    });
}

fn wait(on: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("crewcraft-file-chooser".to_owned()).spawn(on);
}
