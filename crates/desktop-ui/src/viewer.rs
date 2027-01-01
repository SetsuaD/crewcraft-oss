//! A picture as large as the window (task T644, REQUIREMENTS 2.4): one from a message or the Files area, closer or further
//! away, and the ones before and after it there.
//!
//! Owns: which pictures can be looked at (`viewable`), the dialog, and the one picture that is decoded for it. Called by the
//! message rows and `files_page`, which have the View button, and by `lib.rs`, which draws it and hands it the bytes. Calls:
//! `Command::Preview` for the whole file, as the small picture under a message is not kept in full. A picture that moves plays
//! here from `moving`, in full size.

use egui::{Align2, EventFilter, Id, Image, Key, Rect, RichText, Sense, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, vec2};
use image::DynamicImage;

use crate::{Action, FileChip, Return, Window, decode_image, drawable, focus_if, is_picture, live_label, moving, small, text_width, touch_sized};
use crewcraft_ui_model::{Command, MAX_VIEW_BYTES};

/// The longest side that is kept, in pixels: more than a screen has, and what a phone's graphics can take.
const MAX_SIDE: u32 = 4096;
/// How much closer one press of Zoom in goes, and how close at most.
const STEP: f32 = 1.5;
const CLOSEST: f32 = 12.0;
/// How far an arrow key moves a picture that is larger than its place.
const ARROW: f32 = 60.0;

/// Whether `chip` can be looked at in full.
pub(crate) fn viewable(chip: &FileChip) -> bool {
    is_picture(&chip.name) && chip.file != [0; 16] && (1..=MAX_VIEW_BYTES).contains(&chip.size)
}

enum Picture {
    Coming,
    Decoded(DynamicImage),
    Here(TextureHandle),
    /// It could not be fetched, or is no picture.
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Close,
}

/// Which part of the picture is looked at, and how close.
struct Look {
    /// 1 is the whole picture.
    zoom: f32,
    /// How close it was drawn last.
    drawn: f32,
    /// How far its middle is from the middle of its place.
    moved: Vec2,
}

const WHOLE: Look = Look { zoom: 1.0, drawn: 1.0, moved: Vec2::ZERO };

struct Open {
    pictures: Vec<FileChip>,
    at: usize,
    picture: Picture,
    look: Look,
    focus: Option<Focus>,
    /// What gets the keyboard afterwards.
    back: Return,
}

#[derive(Default)]
pub(crate) struct Viewer(Option<Open>);

impl Viewer {
    pub(crate) fn open(&self) -> bool {
        self.0.is_some()
    }

    /// The picture that is looked at.
    pub(crate) fn file(&self) -> Option<[u8; 16]> {
        self.0.as_ref().and_then(|open| open.pictures.get(open.at)).map(|chip| chip.file)
    }

    /// Take the bytes of `file`, if it is the picture that is waited for; empty when they could not be fetched.
    pub(crate) fn took(&mut self, file: &[u8; 16], bytes: &[u8]) -> bool {
        let waits = self.file().as_ref() == Some(file);
        let Some(open) = self.0.as_mut().filter(|open| waits && matches!(open.picture, Picture::Coming)) else { return false };
        open.picture = decode_image(bytes).map_or(Picture::Not, |(image, turn)| {
            let mut image = if image.width().max(image.height()) > MAX_SIDE { image.thumbnail(MAX_SIDE, MAX_SIDE) } else { image };
            image.apply_orientation(turn);
            Picture::Decoded(image)
        });
        true
    }
}

/// View for `chip`, when it can be looked at. Whether it was pressed.
pub(crate) fn button(ui: &mut Ui, focus_to: &mut Option<Return>, chip: &FileChip) -> bool {
    if !viewable(chip) {
        return false;
    }
    let button = ui.add(small(ui, "View"));
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("View {}", chip.name)));
    focus_if(focus_to, Return::View(chip.file), &button);
    button.clicked()
}

/// The width the button takes beside `chip`.
pub(crate) fn width(ui: &Ui, chip: &FileChip) -> f32 {
    if viewable(chip) { text_width(ui, "View") + 30.0 } else { 0.0 }
}

impl Window {
    /// Show `file`, one of `pictures`, as large as the window.
    pub(crate) fn look_at(&mut self, pictures: impl Iterator<Item = FileChip>, file: [u8; 16]) {
        self.look_at_from(pictures, file, Return::View(file));
    }

    /// The same, from another control than a View button: `back` gets the keyboard afterwards.
    pub(crate) fn look_at_from(&mut self, pictures: impl Iterator<Item = FileChip>, file: [u8; 16], back: Return) {
        let pictures: Vec<FileChip> = pictures.filter(viewable).collect();
        if let Some(at) = pictures.iter().position(|chip| chip.file == file) {
            let (picture, focus) = (Picture::Coming, Some(Focus::Close));
            self.viewer.0 = Some(Open { pictures, at, picture, look: WHOLE, focus, back });
            self.ask_for_the_picture();
        }
    }

    /// Show `file` of a message in `room`, and the other pictures of the room before and after it.
    pub(crate) fn view_in(&mut self, room: &str, file: [u8; 16]) {
        let pictures: Vec<FileChip> = self.message_files.get(room).into_iter().flat_map(|files| files.values().flatten()).cloned().collect();
        self.look_at(pictures.into_iter(), file);
    }

    fn ask_for_the_picture(&mut self) {
        if let Some(chip) = self.viewer.0.as_ref().and_then(|open| open.pictures.get(open.at)) {
            self.actions.push(Action::Room(Command::Preview { file: chip.file, size: chip.size }));
        }
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn viewer_ui(&mut self, ui: &mut Ui) {
        let Some(mut open) = self.viewer.0.take() else { return };
        let Some(chip) = open.pictures.get(open.at).cloned() else { return };
        if let Picture::Decoded(image) = &mut open.picture {
            let most = ui.input(|input| input.max_texture_side) as u32;
            let image = std::mem::take(image);
            let image = if image.width().max(image.height()) > most { image.thumbnail(most, most) } else { image };
            open.picture = Picture::Here(ui.ctx().load_texture("picture in full", drawable(image), TextureOptions::LINEAR));
        }
        let playing = self.moving.playing(self.less_motion());
        let (mut close, mut save, mut play, mut step) = (false, false, false, 0);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-viewer");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, Vec2::ZERO);
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width(screen.x - 32.0);
            touch_sized(ui);
            let count = open.pictures.len();
            let says = if count > 1 { format!("{}, {} of {count}", chip.name, open.at + 1) } else { chip.name.clone() };
            live_label(ui, "crewcraft-viewer-name", RichText::new(says));
            ui.horizontal_wrapped(|ui| {
                let button = ui.button("Close");
                focus_if(&mut open.focus, Focus::Close, &button);
                close = button.clicked();
                save = ui.button("Save").clicked();
                // They go round, so neither is ever disabled and loses the keyboard.
                if count > 1 {
                    if ui.button("Previous").clicked() {
                        step = count - 1;
                    }
                    if ui.button("Next").clicked() {
                        step = 1;
                    }
                }
                if ui.button("Zoom in").clicked() {
                    open.look.zoom *= STEP;
                }
                if ui.button("Zoom out").clicked() {
                    open.look.zoom /= STEP;
                }
                play = moving::button(ui, &playing, &chip);
            });
            let place = vec2(ui.available_width(), (screen.y - 48.0 - ui.min_rect().height()).max(120.0));
            let texture = match &open.picture {
                Picture::Here(texture) => texture,
                other => {
                    ui.allocate_ui(place, |ui| {
                        ui.set_min_size(place);
                        let says = if matches!(other, Picture::Not) {
                            "This picture cannot be shown here. Save it to open it with another program."
                        } else {
                            "Opening the picture..."
                        };
                        live_label(ui, "crewcraft-viewer-says", RichText::new(says));
                    });
                    return;
                }
            };
            let small_one = self.previews.get(&chip.file).filter(|_| playing.contains_key(&chip.file));
            let drawn = if let Some(crate::Preview::Shown(moves)) = small_one { moves } else { texture };
            picture_ui(ui, (texture, drawn), &chip, place, &mut open.look);
            if playing.contains_key(&chip.file) {
                moving::drawn(ui, chip.file);
            }
        });
        if save {
            let chip = chip.clone();
            self.actions.push(Action::Room(Command::Save { file: chip.file, size: chip.size, name: chip.name, to: None }));
        }
        if play {
            self.play_or_pause(chip.file);
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.focus_to = Some(open.back);
            return;
        }
        if step > 0 {
            (open.at, open.picture, open.look) = ((open.at + step) % open.pictures.len(), Picture::Coming, WHOLE);
        }
        self.viewer.0 = Some(open);
        if step > 0 {
            self.ask_for_the_picture();
        }
    }
}

/// The picture in its `place`: whole, or a part of it that is moved with the mouse, a finger, the wheel or the arrow keys.
/// `whole` says how large it is, and `drawn` is what is shown of it now.
fn picture_ui(ui: &mut Ui, (whole, drawn): (&TextureHandle, &TextureHandle), chip: &FileChip, place: Vec2, look: &mut Look) {
    let (place, _) = ui.allocate_exact_size(place, Sense::hover());
    let over = ui.ctx().pointer_latest_pos().filter(|_| ui.rect_contains_pointer(place));
    let (pinch, wheel) = ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta()));
    if over.is_some() {
        look.zoom *= pinch;
        look.moved += wheel;
    }
    look.zoom = look.zoom.clamp(1.0, CLOSEST);
    // What is in the middle stays there when it comes closer, or with a pinch or the wheel what is under the pointer.
    let stays = over.filter(|_| pinch != 1.0).map_or(Vec2::ZERO, |pointer| pointer - place.center());
    look.moved = stays + (look.moved - stays) * (look.zoom / look.drawn);
    look.drawn = look.zoom;

    let size = whole.resolution_vec2() / ui.ctx().pixels_per_point();
    let fits = (place.width() / size.x).min(place.height() / size.y).min(1.0);
    let size = size * fits * look.zoom;
    let most = ((size - place.size()) / 2.0).max(Vec2::ZERO);
    look.moved = look.moved.clamp(-most, most);
    let before = look.moved;
    let mut part = ui.new_child(UiBuilder::new().max_rect(place));
    part.shrink_clip_rect(place);
    let picture = Image::new((drawn.id(), size)).alt_text(chip.name.clone()).sense(Sense::drag());
    let picture = part.put(Rect::from_center_size(place.center() + look.moved, size), picture);
    look.moved += picture.drag_delta();
    if picture.has_focus() {
        let arrows = EventFilter { horizontal_arrows: true, vertical_arrows: true, ..EventFilter::default() };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(picture.id, arrows));
        let [left, right, up, down] =
            ui.input(|input| [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown].map(|key| f32::from(input.key_pressed(key))));
        look.moved += vec2(left - right, up - down) * ARROW;
        part.painter().rect_stroke(picture.rect.intersect(place), 2.0, ui.visuals().selection.stroke, StrokeKind::Inside);
    }
    if look.moved != before {
        ui.ctx().request_repaint();
    }
}
