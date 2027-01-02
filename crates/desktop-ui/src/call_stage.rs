//! The pictures of the call this app is in (task T459): everybody's camera and screen share between the call bar and the
//! pane that is open, whichever it is.
//!
//! Called by `lib.rs` in every frame while there is a call, with the app's `CallPictures` updates, and by `call_bar.rs`
//! and `go_to.rs` for the camera. The pictures themselves are on the [`CallStage`], which the call fills from its own
//! threads: here the newest of each becomes a texture.
//!
//! A tile is a button: pressing it makes that picture large with the others beside it, and pressing it again puts it
//! back. A screen share is large from the start, because it is there to be read.

use std::collections::BTreeMap;

use crewcraft_ui_model::{CallPicture, CallPicturesState, CallStage, Command, PictureOf};
use egui::accesskit::Role;
use egui::{Align2, Color32, ColorImage, FontId, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, pos2, vec2};

use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window};

/// Between two tiles, and around them.
const GAP: f32 = 6.0;
/// What is left of the window's height for the pane below, at least.
const PANE: f32 = 220.0;
/// The same on a phone, where the room's name, its call and the message box are to stay in view (T466).
const PHONE_PANE: f32 = 330.0;
/// Pictures lower than this show nothing: they come back when there is space.
const LEAST: f32 = 60.0;
/// The part of the window the pictures take, and the part when the person wants them larger.
const PART: f32 = 0.38;
const LARGE_PART: f32 = 0.75;
/// The width of the tiles beside a large one, and their height below it on a phone.
const BESIDE: f32 = 170.0;
const BELOW: f32 = 84.0;
/// The width of a tile by its height.
const SHAPE: f32 = 4.0 / 3.0;

#[derive(Default)]
pub(crate) struct Pictures {
    stage: Option<CallStage>,
    /// Whether this device has a camera the app can use.
    pub(crate) has_camera: bool,
    pub(crate) state: CallPicturesState,
    textures: BTreeMap<PictureOf, (u64, TextureHandle)>,
    /// The picture the person made large, or, with `None` inside, that none shall be.
    chosen: Option<Option<PictureOf>>,
    larger: bool,
    hidden: bool,
    /// The room whose video call this person started: their camera goes on once they are in it.
    video_wanted: Option<String>,
}

/// Where each of `count` tiles of `shape` (width by height) goes in `area`, all of one size and as large as they can be.
fn grid(area: Rect, count: usize, shape: f32) -> Vec<Rect> {
    let across = |columns: usize| {
        let rows = count.div_ceil(columns);
        let width = (area.width() - GAP * (columns - 1) as f32) / columns as f32;
        let height = (area.height() - GAP * (rows - 1) as f32) / rows as f32;
        (width.min(height * shape), columns)
    };
    let (width, columns) = (1..=count.max(1)).map(across).fold((0.0, 1), |best, next| if next.0 > best.0 { next } else { best });
    let size = vec2(width, width / shape);
    let rows = count.div_ceil(columns);
    let top = area.center().y - (size.y * rows as f32 + GAP * rows.saturating_sub(1) as f32) / 2.0;
    (0..count)
        .map(|at| {
            let (row, column) = (at / columns, at % columns);
            // The last row may be shorter: it is in the middle too.
            let here = columns.min(count - row * columns);
            let left = area.center().x - (size.x * here as f32 + GAP * (here - 1) as f32) / 2.0;
            Rect::from_min_size(pos2(left + (size.x + GAP) * column as f32, top + (size.y + GAP) * row as f32), size)
        })
        .collect()
}

/// `inner` as large as it can be in the middle of `area`, keeping its shape.
fn fitted(area: Rect, inner: egui::Vec2) -> Rect {
    let scale = (area.width() / inner.x).min(area.height() / inner.y);
    Rect::from_center_size(area.center(), inner * scale)
}

/// `person` is what they are called.
fn name(person: Option<&str>, picture: CallPicture) -> String {
    match (person, picture) {
        (None, CallPicture::Camera) => "Your camera".to_owned(),
        (None, CallPicture::Screen) => "Your screen".to_owned(),
        (Some(person), CallPicture::Camera) => format!("Camera of {person}"),
        (Some(person), CallPicture::Screen) => format!("Screen of {person}"),
    }
}

impl Window {
    /// Where the pictures of a call are, and whether this device has a camera to offer.
    pub fn set_call_stage(&mut self, stage: CallStage, has_camera: bool) {
        self.pictures = Pictures { stage: Some(stage), has_camera, ..Pictures::default() };
    }

    /// Whether the camera is on in the call this app is in; `None` where there is nothing to turn on.
    pub fn camera_on(&self) -> Option<bool> {
        (self.pictures.has_camera && self.call_muted().is_some()).then_some(self.pictures.state.camera_on)
    }

    /// Where the camera that is on looks away from the person (`true`) or towards them, and there is another on the other
    /// side of the phone.
    pub fn camera_looks_away(&self) -> Option<bool> {
        let there = self.camera_on() == Some(true) && self.pictures.state.other_camera;
        there.then_some(self.pictures.state.camera_away)
    }

    /// Everybody who shows a camera or a screen, this person among them.
    pub(crate) fn people_shown(&self) -> std::collections::BTreeSet<String> {
        let state = &self.pictures.state;
        let own = (state.camera_on || state.screen_on).then(|| self.email.clone());
        state.shown.iter().map(|(person, _)| person.clone()).chain(own).collect()
    }

    pub(crate) fn toggle_camera(&mut self) {
        if let Some(on) = self.camera_on()
            && (on || self.may_in_call(crewcraft_client_core::call_roles::SHOW))
        {
            self.actions.push(Action::Room(Command::CallCamera { on: !on }));
        }
    }

    pub(crate) fn video_call_started(&mut self, room: &str) {
        self.pictures.video_wanted = Some(room.to_owned());
    }

    /// The app is in another call than before, or in none.
    pub(crate) fn call_pictures_anew(&mut self) {
        let wanted = self.pictures.video_wanted.take();
        let pictures = std::mem::take(&mut self.pictures);
        self.pictures = Pictures { stage: pictures.stage, has_camera: pictures.has_camera, larger: pictures.larger, ..Pictures::default() };
        let entered = self.in_call.as_ref().is_some_and(|(room, _)| Some(room) == wanted.as_ref());
        if entered && self.pictures.has_camera {
            self.actions.push(Action::Room(Command::CallCamera { on: true }));
        }
    }

    pub(crate) fn call_pictures(&mut self, state: CallPicturesState) {
        if self.in_call.is_none() {
            return;
        }
        let before = std::mem::replace(&mut self.pictures.state, state);
        let now = &self.pictures.state;
        let mut says = Vec::new();
        if now.camera_on != before.camera_on {
            says.push(if now.camera_on { "Your camera is on.".to_owned() } else { "Your camera is off.".to_owned() });
        }
        if now.screen_on != before.screen_on {
            says.push(if now.screen_on { "You are sharing your screen.".to_owned() } else { "Your screen is not shared any more.".to_owned() });
        }
        for (person, picture) in now.shown.iter().filter(|shown| !before.shown.contains(shown)) {
            let does = if *picture == CallPicture::Camera { "turned the camera on" } else { "shares a screen" };
            says.push(format!("{} {does}.", self.in_call_as(person)));
        }
        if !says.is_empty() {
            self.announce_of_call(says.join(" "));
        }
    }

    /// Take what is new from the stage.
    pub(crate) fn take_pictures(&mut self, ctx: &egui::Context) {
        let there = self.pictures.stage.as_ref().map(CallStage::pictures).unwrap_or_default();
        self.pictures.textures.retain(|of, _| there.contains_key(of));
        for (of, picture) in there {
            let size = [picture.image.width as usize, picture.image.height as usize];
            let shown = self.pictures.textures.get(&of).map(|(number, _)| *number);
            if shown == Some(picture.number) || picture.image.rgba.len() != size[0] * size[1] * 4 {
                continue;
            }
            let image = ColorImage::from_rgba_unmultiplied(size, &picture.image.rgba);
            match self.pictures.textures.get_mut(&of) {
                Some((number, texture)) => {
                    texture.set(image, TextureOptions::LINEAR);
                    *number = picture.number;
                }
                None => {
                    let texture = ctx.load_texture("crewcraft-call-picture", image, TextureOptions::LINEAR);
                    self.pictures.textures.insert(of, (picture.number, texture));
                }
            }
        }
    }

    /// Whose pictures there are, in the order they are drawn, and the one that is large.
    pub(crate) fn stage_tiles(&self) -> (Vec<PictureOf>, Option<PictureOf>) {
        // Screens first, one's own last.
        let mut tiles: Vec<PictureOf> = self.pictures.textures.keys().cloned().collect();
        tiles.sort_by_key(|(person, picture)| (*picture != CallPicture::Screen, person.is_none(), person.clone()));
        let screen = tiles.first().filter(|(person, picture)| *picture == CallPicture::Screen && person.is_some()).cloned();
        // Whoever leads the call chose them for everybody: their screen, or else their camera (T510).
        let spotlight = self.in_spotlight().and_then(|person| tiles.iter().find(|of| of.0 == person).cloned());
        let large = self.pictures.chosen.clone().unwrap_or(spotlight.or(screen)).filter(|of| tiles.contains(of));
        (tiles, large)
    }

    /// Everybody's pictures, while there are any, and they are not in the call's own window.
    pub(crate) fn call_stage(&mut self, ui: &mut Ui) {
        if self.in_call.is_none() || self.call_popped_out() == Some(true) {
            return;
        }
        self.take_pictures(ui.ctx());
        if self.pictures.textures.is_empty() {
            return;
        }
        let phone = ui.available_width() < PHONE_MAX_WIDTH;
        let button = vec2(0.0, if phone { TOUCH_TARGET } else { 0.0 });
        let (tiles, large) = self.stage_tiles();
        let height = ui.available_height();
        let part = if self.pictures.larger { LARGE_PART } else { PART };
        // Whoever wants them larger on a phone sees less of what is below.
        let (pane, least) = if phone && !self.pictures.larger { (PHONE_PANE, 0.0) } else { (PANE, 120.0) };
        let height = (height * part).min(height - pane).max(least);

        let scope = UiBuilder::new().scope_id(egui::Id::unique("crewcraft-call-stage-tiles"));
        egui::Panel::top("crewcraft-call-stage").show(ui, |ui| {
            ui.scope_builder(scope, |ui| {
                ui.horizontal(|ui| {
                    let text = if self.pictures.hidden { "Show pictures" } else { "Hide pictures" };
                    if ui.add(egui::Button::new(text).min_size(button)).clicked() {
                        self.pictures.hidden = !self.pictures.hidden;
                    }
                    if !self.pictures.hidden {
                        let text = if self.pictures.larger { "Smaller pictures" } else { "Larger pictures" };
                        if ui.add(egui::Button::new(text).min_size(button)).clicked() {
                            self.pictures.larger = !self.pictures.larger;
                        }
                    }
                });
                if self.pictures.hidden || height < LEAST {
                    return;
                }
                // Pictures of one size that fill the width leave some of the height to the pane below.
                let most = Rect::from_min_size(pos2(0.0, 0.0), vec2(ui.available_width(), height));
                let used = grid(most, tiles.len(), SHAPE).into_iter().reduce(Rect::union).map_or(height, |used| used.height());
                let size = vec2(most.width(), if large.is_some() { height } else { used });
                self.tiles_ui(ui, tiles, large, size, phone);
            });
        });
    }

    /// `tiles` in `size`, with the `large` one beside the others, or above them on a `phone`.
    pub(crate) fn tiles_ui(&mut self, ui: &mut Ui, tiles: Vec<PictureOf>, large: Option<PictureOf>, size: egui::Vec2, phone: bool) {
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        let places = match &large {
            None => {
                let grid = grid(area, tiles.len(), SHAPE);
                tiles.into_iter().zip(grid).collect::<Vec<_>>()
            }
            Some(large) => {
                let others: Vec<_> = tiles.into_iter().filter(|of| of != large).collect();
                let (mut most, mut rest) = (area, area);
                if !others.is_empty() && phone {
                    most.max.y -= BELOW + GAP;
                    rest.min.y = most.max.y + GAP;
                } else if !others.is_empty() {
                    most.max.x -= BESIDE + GAP;
                    rest.min.x = most.max.x + GAP;
                }
                let beside = grid(rest, others.len(), SHAPE);
                std::iter::once((large.clone(), most)).chain(others.into_iter().zip(beside)).collect()
            }
        };
        for (of, place) in places {
            self.tile(ui, &of, place, large.as_ref() == Some(&of));
        }
    }

    fn tile(&mut self, ui: &mut Ui, of: &PictureOf, place: Rect, large: bool) {
        let Some((_, texture)) = self.pictures.textures.get(of) else { return };
        let speaking = of.1 == CallPicture::Camera
            && self.call_sound.as_ref().is_some_and(|sound| of.0.as_ref().is_some_and(|who| sound.speaking.contains(who)));
        let mut text = name(of.0.as_deref().map(|person| self.in_call_as(person)), of.1);
        if speaking {
            text.push_str(", speaking");
        }
        if of.1 == CallPicture::Camera {
            text.push_str(&self.act_words(of.0.as_ref()));
        }
        let response = ui.interact(place, ui.scope_id().with(of), Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, large, &text));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_role(Role::Button);
            node.set_description(if large { "Press to show all pictures in one size" } else { "Press to make this picture large" });
        });
        let visuals = ui.visuals();
        let painter = ui.painter_at(place.expand(2.0));
        painter.rect_filled(place, 4.0, visuals.extreme_bg_color);
        let picture = fitted(place, texture.resolution_vec2());
        // One's own camera is a mirror, unless it looks at something else.
        let uv = if *of == (None, CallPicture::Camera) && !self.pictures.state.camera_away {
            Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0))
        } else {
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
        };
        painter.image(texture.id(), picture, uv, Color32::WHITE);
        let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(12.0), visuals.strong_text_color());
        job.wrap = egui::text::TextWrapping::truncate_at_width((place.width() - 16.0).max(0.0));
        let words = painter.layout_job(job);
        let corner = place.left_bottom() + vec2(4.0, -4.0);
        let behind = Align2::LEFT_BOTTOM.anchor_size(corner, words.size() + vec2(8.0, 4.0));
        painter.rect_filled(behind, 3.0, visuals.panel_fill);
        painter.galley(behind.min + vec2(4.0, 2.0), words, visuals.strong_text_color());
        let stroke = if response.has_focus() {
            Stroke::new(3.0, visuals.selection.stroke.color)
        } else if speaking {
            Stroke::new(2.0, visuals.hyperlink_color)
        } else if response.hovered() {
            visuals.widgets.hovered.bg_stroke
        } else {
            visuals.widgets.noninteractive.bg_stroke
        };
        painter.rect_stroke(place, 4.0, stroke, StrokeKind::Inside);
        if response.clicked() {
            self.pictures.chosen = Some((!large).then(|| of.clone()));
        }
    }
}
