//! The CrewCraft Android app: the same egui window as the desktop (`crewcraft::app::DesktopApp` over
//! `crewcraft-desktop-ui`), run by eframe under Android's own `NativeActivity`, with no Java or Kotlin source.
//! Task T401; `cargo xtask apk` (T400) packages it.
//!
//! Owns: the pieces of the phone shell that do not need a phone, here so they are tested on the build machine
//! (where to keep the app's data, when to show the soft keyboard, the version line in the log), and on Android the
//! entry point (`shell`). Called by: `android-activity` on the phone (through `android_main`) and the T401 test.
//! Calls: `crewcraft` and eframe (on Android only). Later tasks slot in here: the phone layout (T402) is in
//! `crewcraft-desktop-ui` and needs nothing from this crate; the Keystore device key (T403) is `keystore`, the key
//! store the controller is started with, and `selftest` its emulator test; storage and lifecycle (T404) refine [`data_dir`]; links (T405) feed the
//! activity's intent to the enrollment screen.

use std::path::{Path, PathBuf};

#[cfg(all(target_os = "android", not(feature = "selftest")))]
mod files;
#[cfg(target_os = "android")]
mod jvm;
#[cfg(target_os = "android")]
mod keystore;
#[cfg(all(target_os = "android", feature = "selftest"))]
mod selftest;
#[cfg(target_os = "android")]
mod shell;
#[cfg(all(target_os = "android", not(feature = "selftest")))]
mod sound;

/// The folder under the activity's internal data path (`/data/user/<user>/<package>/files`) where the app keeps
/// its enrollment and settings. `None` when Android gives no internal data path.
pub fn data_dir(internal: Option<&Path>) -> Option<PathBuf> {
    internal.map(|dir| dir.join("crewcraft"))
}

/// Whether the app opens `link`, which its activity was started with. When a person goes back to the app from the list of
/// recent apps, Android starts it with what it was started with before, so `again` is true: an invitation still fills the
/// form then, but nobody asked for the message or the document they went to that other time. Task T500.
pub fn opens(link: &str, again: bool) -> bool {
    let leads = [crewcraft_enroll::place_link::PREFIX, crewcraft_enroll::share_link::PREFIX];
    !again || !leads.iter().any(|prefix| link.trim_start().starts_with(prefix))
}

/// A path for `name` in `folder` that no file has yet: a number goes in front of the extension if it is taken, because
/// two picked files may have the same name. Task T431.
pub fn free_path(folder: &Path, name: &str) -> PathBuf {
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    let mut path = folder.join(name);
    let mut number = 2;
    while path.exists() {
        path = folder.join(format!("{stem} ({number}){extension}"));
        number += 1;
    }
    path
}

/// Whether the frame that produced `output` wants the soft keyboard: egui asks for text input (IME) while a text
/// field has the focus.
pub fn keyboard_wanted(output: &egui::PlatformOutput) -> bool {
    output.ime.is_some()
}

/// What to do with the soft keyboard: `Some(true)` show it, `Some(false)` hide it, `None` leave it as it is.
pub fn keyboard_change(shown: bool, wanted: bool) -> Option<bool> {
    (shown != wanted).then_some(wanted)
}

/// The soft keyboard as the app last asked for it. Task T408.
#[derive(Debug, Default)]
pub struct Keyboard {
    shown: bool,
}

impl Keyboard {
    /// After the app has drawn: what to do with the soft keyboard, as [`keyboard_change`] says. egui sometimes draws a
    /// frame twice and throws the first drawing away (the forms ask for that to keep the field in use in view above the
    /// keyboard); acting on that one too would close and open the keyboard at once.
    pub fn after_drawing(&mut self, ctx: &egui::Context) -> Option<bool> {
        if ctx.will_discard() {
            return None;
        }
        let wanted = ctx.output(keyboard_wanted);
        let change = keyboard_change(self.shown, wanted);
        self.shown = wanted;
        change
    }
}

/// How much of the window Android covers at each edge, in pixels: its status and navigation bars, a camera cutout,
/// and the soft keyboard while it is up. Task T408.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Covered {
    pub top: i32,
    pub left: i32,
    pub right: i32,
    pub bottom: i32,
}

/// How far the keyboard reaches up into the window. On a phone held sideways, Android keyboards by default claim the
/// whole screen for a text box of their own. They show it only over Android's own text fields, so not here, but Android
/// then reports the whole window as covered while the app is still seen above the keyboard. Task T408.
#[derive(Debug, Default)]
pub struct KeyboardReach {
    /// The height of the window and the part of it the keyboard covered, when Android last gave a believable answer.
    last: Option<(i32, i32)>,
}

impl KeyboardReach {
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// `bottom` as Android reports it for a window `height` pixels high, or, when that leaves less than a quarter of
    /// the window, what the keyboard covered just before (Android gives the true answer while the keyboard slides in);
    /// without one, three fifths of the window, about what a keyboard covers sideways.
    pub fn believable(&mut self, bottom: i32, height: i32) -> i32 {
        let quarter = height / 4;
        if height <= 0 || bottom <= height - quarter {
            if bottom > quarter {
                self.last = Some((height, bottom));
            }
            return bottom;
        }
        self.last.filter(|(known, _)| *known == height).map_or(height / 5 * 3, |(_, covered)| covered)
    }
}

/// `pixels` in egui points on a screen of `density` dots per inch, by the rule winit takes its scale factor from (160
/// dots per inch are one pixel per point, also when Android does not say). Never negative.
pub fn points(pixels: i32, density: Option<u32>) -> f32 {
    let density = density.filter(|density| *density > 0).unwrap_or(160);
    pixels.max(0) as f32 * 160.0 / density as f32
}

/// When to look at [`Covered`] again although nothing else asks for a frame. Android tells the app neither when it
/// has the first answer (the first frame can come before it) nor when the answer follows a rotation or a fold, which
/// can be a moment after the frame at the new size. Task T408.
#[derive(Debug, Default)]
pub struct Recheck {
    size: egui::Vec2,
    frames: u8,
}

impl Recheck {
    /// How many more frames ask after a change of the window's size.
    pub const FRAMES: u8 = 12;

    /// After a frame of a window of `size`, in which Android's answer was `known`: whether to draw another one soon.
    pub fn after_frame(&mut self, size: egui::Vec2, known: bool) -> bool {
        if size != self.size {
            self.size = size;
            self.frames = Self::FRAMES;
        }
        let again = !known || self.frames > 0;
        self.frames = self.frames.saturating_sub(1);
        again
    }
}

/// Whether a file that starts with these 12 bytes is a HEIC picture (task T438): not a film or a series of pictures, and not
/// the JPEG some apps save under a HEIC name.
pub fn is_heic(start: &[u8]) -> bool {
    start.get(4..8) == Some(b"ftyp") && matches!(start.get(8..12), Some(b"heic" | b"heix" | b"heim" | b"heis" | b"mif1"))
}

/// The line the app writes to the log when it starts, as `crewcraft --version` prints it on the desktop.
pub fn version_line() -> String {
    let (major, minor) = crewcraft_client_core::PROTOCOL_VERSION;
    format!("crewcraft {} (protocol {major}.{minor}) on Android", option_env!("CREWCRAFT_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")))
}
