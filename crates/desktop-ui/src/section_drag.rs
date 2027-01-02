//! Dragging rooms and sections in the room list with the mouse (task T515).
//!
//! Owns: what is being dragged, where it would land, and drawing that. `room_list.rs` tells it of each line as it draws
//! it; the change itself is one more `Edit`, sent like those of the dialog (`sections.rs`), which does the same by
//! keyboard. A finger scrolls the list instead.

use crewcraft_client_core::sections::{Edit, edited, section_of};
use egui::{Align2, CursorIcon, Id, Key, Modifiers, Order, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, vec2};

use crate::Window;

/// How near the edge of the list the pointer scrolls it, and by how much a frame.
const EDGE: f32 = 24.0;
const STEP: f32 = 6.0;
/// The most width for what is said beside the pointer.
const NOTE: f32 = 320.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dragged {
    Room(String),
    Section(String),
}

/// Where in the list a line is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    Pinned,
    Section(String),
    /// A team, by its short name (T534).
    Team(String),
    Others,
    Archive,
}

/// A line of the list, as it was drawn: a room, or a heading with what belongs to it.
struct Line {
    rect: Rect,
    part: Part,
    room: Option<String>,
}

#[derive(Default)]
pub(crate) struct Drag {
    what: Option<Dragged>,
    lines: Vec<Line>,
}

/// What letting go would do.
struct Landing {
    edit: Edit,
    /// Said while the pointer is there, and once it is done.
    would: String,
    done: String,
    /// Between two lines, or on a whole one.
    between: Option<f32>,
    rect: Rect,
}

impl Window {
    /// Begin drawing the list.
    pub(crate) fn drag_begins(&mut self) {
        self.drag.lines.clear();
    }

    /// Whether a room that is in a section is dragged.
    pub(crate) fn drags_out(&self) -> bool {
        matches!(&self.drag.what, Some(Dragged::Room(room)) if section_of(&self.sections.list, room).is_some())
    }

    /// A line of the list was drawn as `response`. It can be dragged when the person has sections, but not in the phone
    /// layout, where the list is for a finger.
    pub(crate) fn drag_line(&mut self, ui: &Ui, response: &Response, narrow: bool, part: Part, room: Option<&str>) {
        if narrow || !self.sections.offered || self.sections.list.is_empty() {
            return;
        }
        let what = match (&part, room) {
            (Part::Pinned, _) => None,
            (_, Some(room)) => Some(Dragged::Room(room.to_owned())),
            (Part::Section(name), None) => Some(Dragged::Section(name.clone())),
            _ => None,
        };
        if let Some(what) = what {
            // The same button, which can be dragged too: one laid over it would take its clicks.
            let handle = response.interact(Sense::DRAG);
            if handle.drag_started() && !ui.input(|input| input.any_touches()) {
                self.drag.what = Some(what);
            }
        }
        let rect = Rect::from_x_y_ranges(ui.max_rect().x_range(), response.rect.y_range());
        self.drag.lines.push(Line { rect, part, room: room.map(str::to_owned) });
    }

    /// The list is drawn: show where what is dragged would land, or put it there when the button is let go.
    pub(crate) fn drag_ui(&mut self, ui: &mut Ui) {
        let Some(what) = self.drag.what.clone() else { return };
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.drag.what = None;
            return;
        }
        let list = ui.clip_rect();
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let landing = pointer.filter(|pointer| list.contains(*pointer)).and_then(|pointer| self.landing(&what, pointer));
        if !ui.input(|input| input.pointer.any_down()) {
            self.drag.what = None;
            // Not when it was let go while another page was shown.
            let now = ui.input(|input| input.pointer.any_released());
            if let Some(Landing { edit, done, .. }) = landing.filter(|_| now) {
                self.drag_ends(edit, done);
            }
            return;
        }
        let Some(pointer) = pointer else { return };
        let color = ui.visuals().strong_text_color();
        if let Some(landing) = &landing {
            match landing.between {
                Some(y) => ui.painter().hline(landing.rect.x_range(), y, Stroke::new(3.0, color)),
                None => ui.painter().rect_stroke(landing.rect, 4.0, Stroke::new(2.0, color), StrokeKind::Inside),
            };
        }
        ui.ctx().set_cursor_icon(if landing.is_some() { CursorIcon::Grabbing } else { CursorIcon::NoDrop });
        let says = landing.map_or_else(|| self.name_of(&what), |landing| landing.would);
        egui::Area::new(Id::unique("crewcraft-dragged"))
            .order(Order::Tooltip)
            .interactable(false)
            .pivot(Align2::LEFT_TOP)
            .fixed_pos(pointer + vec2(14.0, 14.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // Not as wide as what is left beside the pointer.
                    ui.set_max_width(NOTE);
                    ui.add(egui::Label::new(says).wrap());
                });
            });
        let scroll = if pointer.y < list.top() + EDGE {
            STEP
        } else if pointer.y > list.bottom() - EDGE {
            -STEP
        } else {
            return;
        };
        ui.scroll_with_delta(vec2(0.0, scroll));
        ui.ctx().request_repaint();
    }

    fn name_of(&self, what: &Dragged) -> String {
        match what {
            Dragged::Room(room) => self.label(room).to_owned(),
            Dragged::Section(name) => name.clone(),
        }
    }

    /// What letting go at `pointer` would do, if anything.
    fn landing(&self, what: &Dragged, pointer: Pos2) -> Option<Landing> {
        let far = |line: &Line| (line.rect.y_range().clamp(pointer.y) - pointer.y).abs();
        let line = self.drag.lines.iter().min_by(|a, b| far(a).total_cmp(&far(b)))?;
        let label = self.name_of(what);
        let landing = match (what, &line.part, &line.room) {
            (Dragged::Room(_), Part::Pinned, _) => return None,
            (Dragged::Room(room), Part::Section(section), Some(other)) => {
                let after = pointer.y > line.rect.center().y;
                let edit = Edit::PutBeside { room: room.clone(), section: section.clone(), other: other.clone(), after };
                let at = if after { line.rect.bottom() } else { line.rect.top() };
                self.put_in(edit, &label, section, Some(at), line.rect)
            }
            (Dragged::Room(room), Part::Section(section), None) => {
                let edit = Edit::Put { room: room.clone(), section: Some(section.clone()) };
                self.put_in(edit, &label, section, None, line.rect)
            }
            // The archive is not a place to put a room by hand (T509 archives one); one that is in it goes back there.
            (Dragged::Room(room), Part::Archive, _) if !self.archived.contains(room) => return None,
            // Nor is a team: its channels go back there out of a section.
            (Dragged::Room(room), Part::Team(team), _) if self.teams.of(room).is_none_or(|of| of.team != *team) => return None,
            (Dragged::Room(room), Part::Team(_) | Part::Others | Part::Archive, _) => {
                let mut lines = self.drag.lines.iter().filter(|other| other.part == line.part).map(|line| line.rect);
                let first = lines.next()?;
                Landing {
                    edit: Edit::Put { room: room.clone(), section: None },
                    would: format!("Take {label} out of its section"),
                    done: format!("{label} is in no section now."),
                    between: None,
                    rect: lines.fold(first, Rect::union),
                }
            }
            (Dragged::Section(name), part, _) => {
                let all = &self.sections.list;
                let (other, after) = match part {
                    Part::Pinned => (all.first()?.name.clone(), Some(false)),
                    Part::Section(other) => (other.clone(), None),
                    Part::Team(_) | Part::Others | Part::Archive => (all.last()?.name.clone(), Some(true)),
                };
                let mut lines = self.drag.lines.iter().filter(|line| line.part == Part::Section(other.clone())).map(|line| line.rect);
                let first = lines.next()?;
                let rect = lines.fold(first, Rect::union);
                let after = after.unwrap_or(pointer.y > rect.center().y);
                let place = if after { "after" } else { "before" };
                Landing {
                    edit: Edit::MoveBeside { name: name.clone(), other: other.clone(), after },
                    would: format!("Move {label} {place} {other}"),
                    done: format!("{label} is {place} {other} now."),
                    between: Some(if after { rect.bottom() } else { rect.top() }),
                    rect,
                }
            }
        };
        let changes = edited(&self.sections.list, &landing.edit).is_ok_and(|after| after != self.sections.list);
        changes.then_some(landing)
    }

    fn put_in(&self, edit: Edit, label: &str, section: &str, between: Option<f32>, rect: Rect) -> Landing {
        Landing { edit, would: format!("Put {label} in {section}"), done: format!("{label} is in {section} now."), between, rect }
    }
}
