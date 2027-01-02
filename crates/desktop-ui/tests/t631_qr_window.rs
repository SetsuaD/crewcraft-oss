//! T631: the picture for a phone's camera is the QR code of what it stands for, square, with its white edge, and large enough
//! to be read on a phone's screen too. What it is drawn from is compared part by part.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [360.0, 640.0];
const ENTRY: &str = "otpauth://totp/CrewCraft:ana%40example.org?secret=MADEUPMADEUPMADEUP&issuer=CrewCraft";

/// The dark and light parts of what is painted in `area`, `side` to a row.
fn painted(h: &Harness<'_, Window>, area: egui::Rect, side: i32) -> Vec<bool> {
    let mut dark = vec![false; (side * side) as usize];
    let module = area.width() / side as f32;
    for shape in &h.output().shapes {
        let egui::Shape::Rect(painted) = &shape.shape else { continue };
        if !area.expand(0.5).contains_rect(painted.rect) || (painted.fill != egui::Color32::BLACK && painted.fill != egui::Color32::WHITE) {
            continue;
        }
        for row in 0..side {
            for column in 0..side {
                let middle = area.min + egui::vec2(column as f32 + 0.5, row as f32 + 0.5) * module;
                if painted.rect.contains(middle) {
                    dark[(row * side + column) as usize] = painted.fill == egui::Color32::BLACK;
                }
            }
        }
    }
    dark
}

#[test]
fn the_picture_says_the_entry_and_has_its_white_edge_on_a_phone_too() {
    for size in [WIDE, PHONE] {
        let mut h = Harness::builder()
            .with_size(size)
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        h.state_mut().apply(Update::NeedsEnrollment);
        h.state_mut().apply(Update::AuthenticatorSetup { otpauth_uri: ENTRY.into() });
        h.run();
        let area = h.get_by_role_and_label(Role::Image, "The authenticator entry as a picture for a camera").rect();
        assert!(area.left() >= 0.0 && area.right() <= size[0] && (area.width() - area.height()).abs() < 0.5, "{area:?}");
        let code = qrcodegen::QrCode::encode_text(ENTRY, qrcodegen::QrCodeEcc::Low).unwrap();
        let side = code.size() + 8;
        assert!(area.width() / side as f32 >= 3.0, "a camera can tell the parts apart: {area:?}");
        let dark = painted(&h, area, side);
        for row in 0..side {
            for column in 0..side {
                assert_eq!(dark[(row * side + column) as usize], code.get_module(column - 4, row - 4), "{row} {column}");
            }
        }
    }
}
