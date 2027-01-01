//! T643: any emoji as a reaction in the window: More reactions under a chosen message opens the emoji, and what is chosen
//! goes to that message; those of others show beside the six, with how many people, and a click adds yours or takes it back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{Command, Reaction};
use egui::{ColorImage, GlyphBitmap, GlyphRasterizer, Key, RasterizedGlyph, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";

/// Stands in for the emoji font of a device.
fn device_font() -> GlyphRasterizer {
    GlyphRasterizer::new("squares", |asked| {
        let size = asked.font_size_px as usize;
        let image = ColorImage::filled([size, size], egui::Color32::GOLD);
        Some(RasterizedGlyph { bitmap: GlyphBitmap { image, offset_px: Vec2::ZERO, is_color: true }, advance_px: asked.font_size_px })
    })
}

type Harnessed = Harness<'static, Window>;

fn window(offered: bool) -> Harnessed {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| {
            ctx.set_fonts(fonts());
            ctx.add_glyph_rasterizer(device_font());
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::AnyReaction(offered));
    let line = Shown::Line(Line { cursor: 5, author: BO.into(), html: "<p>lunch at noon</p>".into(), edited: false });
    h.state_mut().apply(Update::Snapshot { room: ROOM.to_owned(), shown: vec![line] });
    h.run();
    h
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

fn has(h: &mut Harnessed, reactions: &[(Reaction, &[&str])]) {
    let reactions = reactions.iter().map(|(reaction, people)| (*reaction, people.iter().map(|person| (*person).to_owned()).collect())).collect();
    h.state_mut().apply(Update::Reactions { room: ROOM.into(), reactions: vec![(5, reactions)] });
    h.run();
}

/// What was asked of the server about reactions since the last time.
fn asked(h: &mut Harnessed) -> Vec<(Reaction, bool)> {
    let reacts = |action| if let Action::Room(Command::React { target: 5, reaction, on, .. }) = action { Some((reaction, on)) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(reacts).collect()
}

fn party() -> Reaction {
    Reaction::of_emoji("\u{1F389}").unwrap()
}

#[test]
fn any_emoji_is_chosen_for_the_message_by_keyboard() {
    let mut h = window(true);
    press(&mut h, "lunch at noon");
    press(&mut h, "More reactions");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Find").is_none() && h.get_by_label("More reactions").is_focused());
    press(&mut h, "More reactions");
    h.get_by_label("Find").type_text("tada");
    h.run();
    press(&mut h, "party popper");
    assert_eq!(asked(&mut h), [(party(), true)]);
    assert!(h.query_by_label("Find").is_none() && h.get_by_label("lunch at noon").is_focused());

    // The same again takes it back, and a thumb is the one that has a name.
    has(&mut h, &[(party(), &[ME])]);
    for (name, expected) in [("party popper", (party(), false)), ("thumbs up", (Reaction::Named(1), true))] {
        press(&mut h, "lunch at noon");
        press(&mut h, "More reactions");
        h.get_by_label("Find").type_text(name);
        h.run();
        press(&mut h, name);
        assert_eq!(asked(&mut h), [expected]);
    }
}

#[test]
fn those_of_others_show_and_a_click_adds_yours() {
    let mut h = window(true);
    has(&mut h, &[(1.into(), &[BO]), (party(), &[BO, "cy@example.org"])]);
    h.get_by_label("Like 1");
    h.get_by_label("party popper 2").click();
    h.run();
    assert_eq!(asked(&mut h), [(party(), true)]);
    has(&mut h, &[(party(), &[ME, BO, "cy@example.org"])]);
    h.get_by_label("party popper 3").click();
    h.run();
    assert_eq!(asked(&mut h), [(party(), false)]);
}

#[test]
fn a_server_that_knows_only_the_six_is_not_asked_for_more() {
    let mut h = window(false);
    press(&mut h, "lunch at noon");
    assert!(h.query_by_label("Angry").is_some() && h.query_by_label("More reactions").is_none());
}
