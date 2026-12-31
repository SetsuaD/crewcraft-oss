//! Profile pictures in the window (task T561, REQUIREMENTS 2.3): a small round picture beside a person's name, or their first
//! letters when they gave none, and the picture a person gives of themself.
//!
//! Owns: who has a picture and the pictures read so far (`Faces`), how one is drawn, making one from an image file
//! (`picture_file`), and the controls on the person's own card. Called by `lib.rs`, `posts`, `members` and `directory`; the
//! app's worker and command line call `picture_file`. Calls: `Command::ShowPicture` for each picture that is drawn and not
//! there yet, `Command::SetPicture`, and on a phone `Action::PickPicture`.
//!
//! A picture stands beside a name that says who it is, so it has no name of its own for a screen reader and takes no focus.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewcraft_client_core::pictures::{MAX_PICTURE, MAX_SIDE};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, ColorImage, FontId, Id, Key, Sense, TextEdit, TextureHandle, TextureOptions, Ui, Vec2};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder as _, Rgba};

use crate::attach::{FilesFor, FilesFrom};
use crate::directory::Directory;
use crate::{Action, Window, attach_path, decode_image, decode_preview};

/// The side of a picture that `picture_file` makes, in pixels.
const SIDE: u32 = 256;
const _: () = assert!(SIDE <= MAX_SIDE);

/// Beside the name above a message, in points.
pub(crate) const SMALL: f32 = 24.0;
/// In a list of people.
pub(crate) const IN_LIST: f32 = 32.0;
/// On a card.
pub(crate) const ON_CARD: f32 = 72.0;

/// The image file `bytes` as a profile picture: its middle as a square of at most `SIDE` pixels, upright, on white where it is
/// see-through, as a JPEG file of at most `MAX_PICTURE` bytes. Nothing else of the file is kept, such as where a photo was
/// taken. `None` for what is not an image, or a very large one.
pub fn picture_file(bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut image, turn) = decode_image(bytes)?;
    // Before it is scaled, or what is under the see-through part would show at its edge.
    if image.color().has_alpha() {
        let mut pixels = image.into_rgba8();
        for Rgba([red, green, blue, alpha]) in pixels.pixels_mut() {
            let on_white = |channel: u8| ((u32::from(channel) * u32::from(*alpha) + 255 * (255 - u32::from(*alpha))) / 255) as u8;
            (*red, *green, *blue) = (on_white(*red), on_white(*green), on_white(*blue));
        }
        image = DynamicImage::ImageRgba8(pixels);
    }
    let (width, height) = (image.width(), image.height());
    let whole = width.min(height);
    let side = whole.min(SIDE);
    let mut square = image.crop_imm((width - whole) / 2, (height - whole) / 2, whole, whole).resize_exact(side, side, FilterType::Triangle);
    square.apply_orientation(turn);
    let pixels = square.into_rgb8();
    [88, 70, 50, 30].into_iter().find_map(|quality| {
        let mut file = Vec::new();
        JpegEncoder::new_with_quality(&mut file, quality).write_image(&pixels, side, side, ExtendedColorType::Rgb8).ok()?;
        (file.len() <= MAX_PICTURE).then_some(file)
    })
}

/// The first letters of the first and the last word of `name`; of an address, of what is before its `@`.
fn letters(name: &str) -> String {
    let name = crewcraft_proto::service::name_of(name).unwrap_or_else(|| name.split('@').next().unwrap_or(name));
    let mut words = name.split(|character: char| !character.is_alphanumeric()).filter_map(|word| word.chars().next());
    let first = words.next();
    first.into_iter().chain(words.next_back()).flat_map(char::to_uppercase).collect()
}

/// What is known of the picture of somebody who has one.
enum Face {
    /// It was to be drawn, and is not asked for yet.
    Wanted,
    Asked,
    Decoded(ColorImage),
    Shown(TextureHandle),
    /// It could not be read, or is no image.
    Failed,
}

#[derive(Default)]
struct Known {
    offered: bool,
    /// Who has a picture. The number is another one once they gave another.
    marks: HashMap<String, u64>,
    faces: HashMap<String, Face>,
}

/// The pictures of people, shared by whatever draws them.
#[derive(Clone, Default)]
pub(crate) struct Faces(Arc<Mutex<Known>>);

impl Faces {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn are_offered(&self) -> bool {
        self.known().offered
    }

    /// The app signed in, to a server that has pictures or has none. What was asked before is not answered any more.
    pub(crate) fn offered(&self, offered: bool) {
        let mut known = self.known();
        known.offered = offered;
        known.faces.retain(|_, face| matches!(face, Face::Decoded(_) | Face::Shown(_)));
    }

    /// These people have a picture, and nobody else has.
    pub(crate) fn listed(&self, people: Vec<(String, u64)>) {
        let mut known = self.known();
        let before = std::mem::replace(&mut known.marks, people.into_iter().collect());
        let Known { marks, faces, .. } = &mut *known;
        faces.retain(|person, _| marks.get(person).is_some_and(|mark| before.get(person) == Some(mark)));
    }

    /// The picture of `person`; empty when it could not be read.
    pub(crate) fn told(&self, person: String, bytes: &[u8]) {
        self.known().faces.insert(person, decode_preview(bytes).map_or(Face::Failed, Face::Decoded));
    }

    fn has(&self, person: &str) -> bool {
        self.known().marks.contains_key(person)
    }

    /// Those whose picture was to be drawn and is not here.
    fn wanted(&self) -> Vec<String> {
        let mut known = self.known();
        let wanted = known.faces.iter_mut().filter(|(_, face)| matches!(face, Face::Wanted));
        wanted
            .map(|(person, face)| {
                *face = Face::Asked;
                person.clone()
            })
            .collect()
    }

    /// Draw the picture of `person`, who is called `name`, `side` points wide; nothing on a server without pictures.
    pub(crate) fn draw(&self, ui: &mut Ui, person: &str, name: &str, side: f32) {
        let mut known = self.known();
        if !known.offered {
            return;
        }
        let (place, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::empty());
        if !ui.is_rect_visible(place) {
            return;
        }
        if known.marks.contains_key(person) {
            let face = known.faces.entry(person.to_owned()).or_insert_with(|| {
                ui.ctx().request_repaint();
                Face::Wanted
            });
            if let Face::Decoded(image) = face {
                *face = Face::Shown(ui.ctx().load_texture("face", std::mem::take(image), TextureOptions::LINEAR));
            }
            if let Face::Shown(texture) = face {
                egui::Image::new(&*texture).corner_radius(side / 2.0).paint_at(ui, place);
                return;
            }
        }
        let visuals = ui.visuals();
        // With an edge, as the ground of a dialog has the color of a button.
        let button = &visuals.widgets.inactive;
        ui.painter().circle(place.center(), side / 2.0 - 0.5, button.weak_bg_fill, button.bg_stroke);
        ui.painter().text(place.center(), Align2::CENTER_CENTER, letters(name), FontId::proportional(side * 0.42), visuals.text_color());
    }
}

/// The controls for the person's own picture, on their card.
#[derive(Default)]
pub(crate) struct OwnPicture {
    /// The path of the file, as it is typed.
    path: Option<String>,
    /// It was sent and is not answered. With what is said once it is.
    sent: Option<&'static str>,
    pub(crate) focus: Option<Focus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    Change,
    Path,
}

/// What was pressed.
pub(crate) enum Did {
    Ask(Action),
    Say(&'static str),
}

impl OwnPicture {
    /// Put the field for the path away; whether it was there.
    pub(crate) fn put_away(&mut self) -> bool {
        let open = self.path.take().is_some();
        if open {
            self.focus = Some(Focus::Change);
        }
        open
    }

    pub(crate) fn give(&mut self, path: Option<std::path::PathBuf>) -> Action {
        self.sent = Some(if path.is_some() { "Your picture is saved." } else { "Your picture is gone." });
        Action::Room(Command::SetPicture { path })
    }

    pub(crate) fn type_a_path(&mut self) {
        (self.path, self.focus) = (Some(String::new()), Some(Focus::Path));
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui, has: bool, from: FilesFrom) -> Option<Did> {
        let mut did = None;
        let free = self.sent.is_none();
        if let Some(mut path) = self.path.take() {
            let label = ui.label("Path of the picture");
            let field = ui.add(TextEdit::singleline(&mut path).id(Id::unique("crewcraft-picture-path")).desired_width(f32::INFINITY));
            let field = field.labelled_by(label.id);
            if self.focus.take_if(|focus| *focus == Focus::Path).is_some() {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            ui.horizontal_wrapped(|ui| {
                let used = ui.add_enabled(free, Button::new("Use this picture")).clicked();
                if ui.button("Cancel").clicked() {
                    self.focus = Some(Focus::Change);
                    return;
                }
                if used || enter {
                    match attach_path(&path) {
                        Ok(file) => {
                            did = Some(Did::Ask(self.give(Some(file))));
                            self.focus = Some(Focus::Change);
                            return;
                        }
                        Err(why) => (did, self.focus) = (Some(Did::Say(why)), Some(Focus::Path)),
                    }
                }
                self.path = Some(path);
            });
            return did;
        }
        ui.horizontal_wrapped(|ui| {
            // Never disabled, so that focus stays on it while the server answers.
            let change = ui.button(if has { "Change your picture" } else { "Add a picture" });
            if self.focus.take_if(|focus| *focus == Focus::Change).is_some() {
                change.request_focus();
            }
            if change.clicked() && free {
                match from {
                    FilesFrom::Phone => did = Some(Did::Ask(Action::PickPicture)),
                    FilesFrom::Chooser => did = Some(Did::Ask(Action::ChooseFiles(FilesFor::Picture))),
                    FilesFrom::Path => self.type_a_path(),
                }
            }
            if has && ui.button("Remove your picture").clicked() && free {
                did = Some(Did::Ask(self.give(None)));
                self.focus = Some(Focus::Change);
            }
        });
        did
    }
}

impl Window {
    /// Ask for the pictures that were to be drawn in this frame.
    pub(crate) fn ask_for_pictures(&mut self) {
        let wanted = self.faces.wanted();
        self.actions.extend(wanted.into_iter().map(|person| Action::Room(Command::ShowPicture { person })));
    }

    /// The person's own picture is kept, or why not.
    pub(crate) fn picture_set(&mut self, answer: Result<(), String>) {
        let said = self.directory.picture.sent.take().unwrap_or("Your picture is saved.");
        let said = answer.map_or_else(|why| why, |()| said.to_owned());
        if self.directory.open { self.directory.says = said } else { self.notice = Some(said) }
    }

    pub(crate) fn own_picture_ui(ui: &mut Ui, dialog: &mut Directory, actions: &mut Vec<Action>, (faces, me): (&Faces, &str), from: FilesFrom) {
        if !faces.are_offered() {
            return;
        }
        match dialog.picture.ui(ui, faces.has(me), from) {
            None => {}
            Some(Did::Say(why)) => why.clone_into(&mut dialog.says),
            Some(Did::Ask(action)) => {
                dialog.says.clear();
                actions.push(action);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};

    fn file(image: RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image).write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_picture_is_the_middle_of_the_image_on_white() {
        // Red, then a see-through square in the middle, then blue.
        let wide = RgbaImage::from_fn(900, 300, |x, _| match x {
            0..300 => Rgba([255, 0, 0, 255]),
            300..600 => Rgba([0, 0, 0, 0]),
            _ => Rgba([0, 0, 255, 255]),
        });
        let picture = image::load_from_memory(&picture_file(&file(wide, ImageFormat::Png)).unwrap()).unwrap().to_rgb8();
        assert!(picture.width() == picture.height() && picture.width() < 300, "not as large as it was");
        assert!(picture.pixels().all(|pixel| pixel.0.iter().all(|channel| *channel > 240)));
        // A small one is not made larger.
        let small = RgbaImage::from_pixel(40, 60, Rgba([1, 2, 3, 255]));
        assert_eq!(image::load_from_memory(&picture_file(&file(small, ImageFormat::Png)).unwrap()).unwrap().width(), 40);
        assert_eq!(picture_file(b"not an image"), None);
    }

    #[test]
    fn a_photo_taken_with_the_phone_on_its_side_stands_upright() {
        // Its top is red and its bottom blue.
        let photo = image::RgbImage::from_fn(64, 64, |_, y| image::Rgb(if y < 32 { [255, 0, 0] } else { [0, 0, 255] }));
        let mut file = Vec::new();
        JpegEncoder::new(&mut file).encode_image(&photo).unwrap();
        // What a camera adds: turn it a quarter to the right to see it upright.
        let turn = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let length = (turn.len() as u16 + 2).to_be_bytes();
        file.splice(2..2, [&[0xff, 0xe1][..], &length, turn].concat());
        let picture = picture_file(&file).unwrap();
        assert!(!picture.windows(4).any(|part| part == b"Exif"), "what a photo says about itself stays here");
        let picture = image::load_from_memory(&picture).unwrap().to_rgb8();
        let (left, right) = (picture.get_pixel(4, 32), picture.get_pixel(59, 32));
        assert!(left[2] > left[0] && right[0] > right[2], "{left:?} {right:?}");
    }

    #[test]
    fn noise_still_fits_in_what_the_server_takes() {
        let mut state = 1_u32;
        let noise = RgbaImage::from_fn(256, 256, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = (state >> 7).to_be_bytes();
            Rgba([a, b, c, 255])
        });
        assert!(picture_file(&file(noise, ImageFormat::Png)).unwrap().len() <= MAX_PICTURE);
    }

    #[test]
    fn letters_stand_for_a_name_or_an_address() {
        for (name, expected) in [("ana.van.berg@example.org", "AB"), ("bo@example.org", "B"), ("Åsa Öberg", "ÅÖ"), ("...@example.org", "")] {
            assert_eq!(letters(name), expected, "{name}");
        }
    }
}
