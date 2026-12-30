//! T579: a message shows a card for what is behind its link: the page's title, what it says of itself, and its site. A screen
//! reader and the keyboard meet it as one link, and pressing it opens the page.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::link_cards::LinkCard;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Key, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ROOM: &str = "general";
const PAGE: &str = "https://wiki.example.org/plan?of=garden";

fn card(text: &str) -> LinkCard {
    LinkCard { address: PAGE.into(), title: "The plan for the garden".into(), text: text.into() }
}

fn chat(size: Vec2, cards: Vec<(u64, LinkCard)>) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec![ROOM.to_owned()] });
    h.run();
    if size.x < 600.0 {
        h.get_by_role_and_label(Role::Button, ROOM).click();
        h.run();
    }
    let html = "Look at the plan".to_owned();
    let line = Line { cursor: 5, author: "bo@example.org".to_owned(), html, edited: false };
    h.state_mut().apply(Update::Snapshot { room: ROOM.to_owned(), shown: vec![Shown::Line(line)] });
    h.state_mut().apply(Update::LinkCards { room: ROOM.to_owned(), cards });
    h.run();
    h.state_mut().take_actions();
    h
}

#[test]
fn a_card_is_one_link_that_says_what_the_page_is_and_opens_it() {
    let mut h = chat(Vec2::new(900.0, 600.0), vec![(5, card("Beds and paths"))]);
    let name = "The plan for the garden, Beds and paths, wiki.example.org";
    h.get_by_role_and_label(Role::Link, name).click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::OpenLink { address: PAGE.into() }]);
    h.get_by_role_and_label(Role::Link, name).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::OpenLink { address: PAGE.into() }]);

    // The message was edited, and its link is gone.
    h.state_mut().apply(Update::LinkCards { room: ROOM.to_owned(), cards: Vec::new() });
    h.run();
    assert!(h.query_by_role(Role::Link).is_none());
}

#[test]
fn a_long_card_stays_in_a_narrow_window() {
    let words = "A page that has a great deal to say of itself, more than anybody would read under a message. ".repeat(3);
    let h = chat(Vec2::new(360.0, 640.0), vec![(5, card(&words))]);
    let drawn = h.get_by_role(Role::Link).rect();
    assert!(drawn.left() >= 0.0 && drawn.right() <= 360.0 && drawn.height() >= 44.0, "{drawn:?}");
}
