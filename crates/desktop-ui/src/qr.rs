//! A text as a QR code, for a phone's camera (task T631): the authenticator entry and the link of an invitation, which nobody
//! wants to type.
//!
//! Owns: `picture`. Called by `lib.rs` (setting up the authenticator) and `administration` (`link_ui`). The code itself is made
//! by the `qrcodegen` crate, anew in every frame it is shown: what it says is secret, so nothing keeps it.
//!
//! It is black on white in every theme, with the empty edge the standard asks for, because many cameras do not read anything
//! else. The text stays beside it for everybody who has no camera at hand.

use egui::accesskit::Role;
use egui::{Color32, Rect, Sense, Ui, WidgetInfo, pos2, vec2};
use qrcodegen::{QrCode, QrCodeEcc};

/// The empty modules on each side.
const EDGE: i32 = 4;
/// How wide and high it is at most, in points.
const SIZE: f32 = 260.0;

/// Dark modules beside each other.
struct Run {
    row: i32,
    column: i32,
    length: i32,
}

/// The dark runs of the code of `text`, and how many modules a side has with its edge. `None` for a text that fits no code.
fn runs(text: &str) -> Option<(Vec<Run>, i32)> {
    let code = QrCode::encode_text(text, QrCodeEcc::Low).ok()?;
    let mut runs = Vec::new();
    for row in 0..code.size() {
        let mut start = None;
        // One past the end is light, and ends the last run.
        for column in 0..=code.size() {
            match (code.get_module(column, row), start) {
                (true, None) => start = Some(column),
                (false, Some(from)) => {
                    runs.push(Run { row: row + EDGE, column: from + EDGE, length: column - from });
                    start = None;
                }
                _ => {}
            }
        }
    }
    Some((runs, code.size() + 2 * EDGE))
}

/// Draw `text` as a code, as large as there is room, up to `SIZE`. `name` is what a screen reader says of it. Nothing is drawn
/// for a text that is too long.
pub(crate) fn picture(ui: &mut Ui, name: &str, text: &str) {
    let Some((runs, side)) = runs(text) else { return };
    // Each module covers the same whole number of the screen's pixels: a camera reads uneven ones badly.
    let pixels = ui.ctx().pixels_per_point();
    let module = (ui.available_width().min(SIZE) * pixels / side as f32).floor().max(1.0) / pixels;
    let (area, response) = ui.allocate_exact_size(vec2(module, module) * side as f32, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, name));
    let at = (area.min.to_vec2() * pixels).round() / pixels;
    let place = |column: i32, row: i32| pos2(at.x + module * column as f32, at.y + module * row as f32);
    let painter = ui.painter();
    painter.rect_filled(Rect::from_min_max(place(0, 0), place(side, side)), 0.0, Color32::WHITE);
    for Run { row, column, length } in runs {
        painter.rect_filled(Rect::from_min_max(place(column, row), place(column + length, row + 1)), 0.0, Color32::BLACK);
    }
}
