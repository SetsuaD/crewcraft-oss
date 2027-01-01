//! T642: an emoji is found by its name and put into the message where the cursor was, by keyboard; with the skin tone that was
//! chosen; and those used lately come first the next time.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Color32, ColorImage, GlyphBitmap, GlyphRasterizer, Key, Modifiers, RasterizedGlyph, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// Stands in for the emoji font of a device: a square for whatever Inter does not have.
fn device_font() -> GlyphRasterizer {
    GlyphRasterizer::new("squares", |asked| {
        let size = asked.font_size_px as usize;
        let image = ColorImage::filled([size, size], Color32::GOLD);
        Some(RasterizedGlyph { bitmap: GlyphBitmap { image, offset_px: Vec2::ZERO, is_color: true }, advance_px: asked.font_size_px })
    })
}

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| {
            ctx.set_fonts(fonts());
            ctx.add_glyph_rasterizer(device_font());
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    h.run();
    if size[0] < 600.0 {
        assert!(h.state_mut().open_notified("general"));
        h.run();
    }
    h
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    key(h, Key::Enter);
}

fn write(h: &mut Harnessed, words: &str) {
    h.get_by_label("Message").focus();
    h.run();
    h.get_by_label("Message").type_text(words);
    h.run();
}

/// Send what is in the box: the message.
fn sent(h: &mut Harnessed) -> String {
    h.state_mut().take_actions();
    key(h, Key::Enter);
    let posted = |action| if let Action::Room(Command::Post { text, .. }) = action { Some(text) } else { None };
    h.state_mut().take_actions().into_iter().find_map(posted).unwrap()
}

#[test]
fn one_is_found_and_put_where_the_cursor_was_by_keyboard() {
    let mut h = window([1000.0, 700.0]);
    write(&mut h, "Well done!");
    key(&mut h, Key::ArrowLeft);
    press(&mut h, "Emoji");
    assert!(h.get_by_label("Find").is_focused());
    h.get_by_label("Find").type_text("tada");
    h.run();
    assert!(h.query_by_label("grinning face").is_none());
    h.get_by_label("party popper").focus();
    h.run();
    key(&mut h, Key::Enter);
    assert!(h.query_by_label("Find").is_none(), "the dialog is closed");
    assert!(h.get_by_label("Message").is_focused());
    h.get_by_label("Message").type_text(" Cake");
    h.run();
    assert_eq!(sent(&mut h), "Well done🎉 Cake!");
}

#[test]
fn it_takes_the_place_of_what_was_selected() {
    let mut h = window([1000.0, 700.0]);
    write(&mut h, "gone");
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    h.run();
    press(&mut h, "Emoji");
    press(&mut h, "grinning face");
    write(&mut h, " it is");
    assert_eq!(sent(&mut h), "😀 it is");
}

#[test]
fn a_skin_tone_is_kept_and_those_used_lately_come_first() {
    let mut h = window([1000.0, 700.0]);
    press(&mut h, "Emoji");
    assert!(h.query_by_label("Used lately").is_none() && h.query_by_label("Medium skin tone").is_none(), "smileys have no skin tone");
    press(&mut h, "People");
    press(&mut h, "Medium skin tone");
    press(&mut h, "thumbs up: medium skin tone");
    press(&mut h, "Emoji");
    assert!(h.query_by_label("waving hand: medium skin tone").is_none(), "only what was used");
    press(&mut h, "thumbs up: medium skin tone");
    press(&mut h, "Emoji");
    press(&mut h, "People");
    assert!(h.query_by_label("waving hand: medium skin tone").is_some());
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Find").is_none() && h.get_by_label("Emoji").is_focused());
    h.get_by_label("Message").focus();
    h.run();
    assert_eq!(sent(&mut h), "👍🏽👍🏽");
}

#[test]
fn a_phone_has_them_large_enough_for_a_finger() {
    let mut h = window([360.0, 740.0]);
    press(&mut h, "Emoji");
    let (one, screen) = (h.get_by_label("grinning face").rect(), h.ctx.content_rect());
    assert!(screen.contains_rect(one) && one.width() >= 44.0 && one.height() >= 44.0);
    h.get_by_label("Close").click();
    h.run();
    assert!(h.query_by_label("Find").is_none());
}
