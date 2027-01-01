//! A picture pasted into the message box (T472), such as a screenshot: it is attached to the message as a file.
//!
//! Owns: taking it from the paste, its name, and turning it into a PNG file. Called by the composer in `lib.rs`; `png` by the
//! app's worker, off the window's thread, since a large screenshot takes a moment. The picture is never written to the disk.
//! egui passes a picture on only when the clipboard has no text: what Word or Excel copy is pasted as text.

use std::sync::Arc;

use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_proto::rules::Doing;
pub use egui::ColorImage;
use egui::{Event, Id, Ui};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder as _};

use crate::attach::NO_FILES;
use crate::clock::Clock;
use crate::{Action, Window, utc_time};

impl Window {
    /// Send pictures pasted into the new message for `room`, whose text box is `composer`, on their way to it. `new`: the
    /// message there is one, not an older one being edited.
    pub(crate) fn take_pasted_pictures(&mut self, ui: &Ui, room: &str, composer: Id, new: bool) {
        if self.dialog_open() || self.go_to_open() {
            return;
        }
        let mut pictures = Vec::new();
        ui.input_mut(|input| {
            input.events.retain(|event| {
                let Event::PasteImage(picture) = event else { return true };
                pictures.push(Arc::clone(picture));
                false
            });
        });
        // Somebody who pastes with the focus on no text means the message.
        let elsewhere = ui.ctx().text_edit_focused() && !ui.memory(|memory| memory.has_focus(composer));
        for picture in pictures {
            if !self.may(Doing::SendFiles) {
                self.notice = Some(NO_FILES.to_owned());
                return;
            }
            if elsewhere || !new {
                self.notice = Some("A picture can be pasted only into a new message.".to_owned());
                return;
            }
            if self.pending_files(room).len() + self.phone_files.adding_to(room) >= MAX_ATTACHMENTS {
                self.notice = Some(format!("A message takes at most {MAX_ATTACHMENTS} files."));
                return;
            }
            self.phone_files.adding(room.to_owned(), 1);
            self.actions.push(Action::AttachPicture { room: room.to_owned(), name: name(self.clock), picture });
        }
    }
}

/// `picture-2026-12-27-140705.png`, by the clock on the wall, so that it says when it was taken wherever it is saved.
fn name(clock: Option<Clock>) -> String {
    wall_time(clock).map_or("picture.png".to_owned(), |time| format!("picture-{time}.png"))
}

/// `2026-12-27-140705`: now, by the clock on the wall, for the name of a file.
pub(crate) fn wall_time(clock: Option<Clock>) -> Option<String> {
    let clock = clock?;
    let now = (clock.now_ms)();
    let here = now.saturating_add_signed(i64::from((clock.offset_seconds)(now)) * 1000);
    let minute = utc_time(here).trim_end_matches(" UTC").replace(' ', "-").replace(':', "");
    Some(format!("{minute}{:02}", here / 1000 % 60))
}

/// `picture` as a PNG file of at most `most` bytes, made smaller until it is. `None` for one with no pixels.
pub fn png_within(picture: &ColorImage, most: usize) -> Option<Vec<u8>> {
    let mut file = png(picture)?;
    let [width, height] = picture.resolution();
    let whole: Vec<u8> = picture.pixels().iter().flat_map(|pixel| pixel.to_srgba_unmultiplied()).collect();
    let whole = image::RgbaImage::from_raw(u32::try_from(width).ok()?, u32::try_from(height).ok()?, whole)?;
    let mut scale = 1.0;
    while file.len() > most {
        // The file shrinks about as the number of pixels does; a little more, so that one step is mostly enough.
        scale *= (most as f64 / file.len() as f64).sqrt() * 0.9;
        let side = |side: u32| ((f64::from(side) * scale) as u32).max(1);
        let (width, height) = (side(whole.width()), side(whole.height()));
        let smaller = image::imageops::resize(&whole, width, height, image::imageops::FilterType::Triangle);
        file = png(&ColorImage::from_rgba_unmultiplied([width as usize, height as usize], smaller.as_raw()))?;
        if width == 1 && height == 1 {
            break;
        }
    }
    (file.len() <= most).then_some(file)
}

/// `picture` as a PNG file, without a layer for transparency when it has none. `None` for one with no pixels.
pub fn png(picture: &ColorImage) -> Option<Vec<u8>> {
    let [width, height] = picture.resolution();
    let opaque = picture.pixels().iter().all(|pixel| pixel.is_opaque());
    let bytes: Vec<u8> = if opaque {
        picture.pixels().iter().flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b()]).collect()
    } else {
        picture.pixels().iter().flat_map(|pixel| pixel.to_srgba_unmultiplied()).collect()
    };
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    let mut file = Vec::new();
    let color = if opaque { ExtendedColorType::Rgb8 } else { ExtendedColorType::Rgba8 };
    PngEncoder::new(&mut file).write_image(&bytes, width, height, color).ok()?;
    Some(file)
}
