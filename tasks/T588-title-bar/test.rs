//! T588: the title bar of a wide window covers nothing with anything, at any width, in either theme and with everything
//! a server can offer in it; a good part of the server's name is there or none of it; and the keyboard stays where it is
//! when the search boxes move to a row of their own.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::presence::{Choice as Status, Presence, Shown, State};
use crewcraft_desktop_ui::appearance::{Appearance, Choice};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Context, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const LONG: &str = "annemarie.van-den-hoogenhuyze.workshop@example.org";
const SERVER: &str = "chat.example.org:7443";
const HIGH_CONTRAST: Option<&str> = Some("crewcraft-high-contrast");

fn window(email: &str, state: State, unread: u32, theme: Option<&str>, width: f32) -> Harness<'static, Window> {
    let choice = Choice { theme: theme.map(str::to_owned), ..Choice::default() };
    let mut h = Harness::builder()
        .with_size(vec2(width, 700.0))
        .with_context_setup(move |ctx: &Context| {
            ctx.set_fonts(fonts());
            Appearance::default().chosen(&choice).install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let own = Shown { state, text: String::new(), until_ms: 0 };
    for update in [
        Update::Enrolled { server: SERVER.into() },
        Update::PresenceOffered(true),
        Update::OwnDevicesOffered(true),
        Update::SignedIn { email: email.into(), rooms: vec!["plans".into(), "site".into()] },
        Update::Unread { room: "site".into(), unread },
        Update::Presence(Some(Presence { choice: Status::Automatic, own, people: vec![], absence: None, absent: vec![] })),
    ] {
        h.state_mut().apply(update);
    }
    h.run_steps(3);
    h
}

/// What stands above the tabs: every text, box and button with its place.
fn title_bar(h: &Harness<'_, Window>) -> Vec<(String, Rect)> {
    let tabs = h.get_by_role_and_label(Role::Button, "Calendar").rect().top() - 80.0;
    let nodes = h.root().children_recursive();
    nodes
        .filter(|node| matches!(node.accesskit_node().role(), Role::Button | Role::TextInput | Role::Label))
        .map(|node| (node.accesskit_node().label().or(node.accesskit_node().value()).unwrap_or_default(), node.rect()))
        .filter(|(_, rect)| rect.bottom() < tabs)
        .collect()
}

#[test]
fn nothing_in_the_title_bar_covers_anything() {
    for theme in [None, HIGH_CONTRAST] {
        for (email, state, unread) in [(ANA, State::Available, 0), (LONG, State::DoNotDisturb, 1280)] {
            for step in 0..22 {
                let width = 640.0 + 40.0 * step as f32;
                let bar = title_bar(&window(email, state, unread, theme, width));
                for word in ["Search", "Search rooms", "Sign out", "Your devices", email] {
                    assert!(bar.iter().any(|(name, _)| name == word), "{width}: no {word:?} in {bar:?}");
                }
                // In one row with the search boxes a good part of the address is left.
                let place = |word: &str| bar.iter().find(|(name, _)| name == word).unwrap().1;
                let one_row = (place("Search").center().y - place("Sign out").center().y).abs() < 4.0;
                assert!(!one_row || place(email).width() > 100.0, "{width}: {bar:?}");
                for (at, (name, rect)) in bar.iter().enumerate() {
                    assert!(rect.left() >= 0.0 && rect.right() <= width, "{width}: {name:?} is cut off");
                    for (other, covered) in &bar[at + 1..] {
                        assert!(
                            !rect.shrink(1.0).intersects(covered.shrink(1.0)),
                            "{width}: {name:?} and {other:?} cover each other: {rect:?} {covered:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn no_crumb_of_the_servers_name_is_shown() {
    let server = |width: f32| {
        let bar = title_bar(&window(ANA, State::Available, 0, None, width));
        bar.into_iter().find(|(name, _)| name == SERVER).map(|(_, rect)| rect.width())
    };
    assert!(server(1600.0).unwrap() > 120.0);
    let widths: Vec<Option<f32>> = (0..20).map(|step| server(660.0 + 40.0 * step as f32)).collect();
    assert!(widths.iter().flatten().all(|width| *width > 50.0), "{widths:?}");
    assert!(widths.iter().any(Option::is_none) && widths.iter().any(Option::is_some));
}

#[test]
fn the_keyboard_stays_in_the_search_box_when_it_moves_to_the_other_row() {
    let mut h = window(ANA, State::Available, 0, None, 1300.0);
    let beside = |h: &Harness<'_, Window>| h.get_by_label("Search rooms").rect().center().y - h.get_by_label("Sign out").rect().center().y;
    for typed in ["pl", "ans"] {
        assert!(typed == "ans" || beside(&h).abs() < 4.0);
        h.get_by_role_and_label(Role::TextInput, "Search rooms").focus();
        h.run_steps(2);
        h.get_by_role_and_label(Role::TextInput, "Search rooms").type_text(typed);
        h.run_steps(2);
        // Narrower, or with more to say, the boxes go below.
        h.set_size(vec2(900.0, 700.0));
        h.run_steps(3);
        assert!(beside(&h) > 10.0 && h.get_by_role_and_label(Role::TextInput, "Search rooms").is_focused());
    }
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Search rooms").value().as_deref(), Some("plans"));
    for button in ["Sign out", "Your devices", "Status: Available"] {
        h.get_by_label(button).focus();
        h.set_size(vec2(1300.0, 700.0));
        h.run_steps(3);
        assert!(h.get_by_label(button).is_focused(), "{button}");
        h.set_size(vec2(900.0, 700.0));
        h.run_steps(3);
        assert!(h.get_by_label(button).is_focused(), "{button}");
    }
}
