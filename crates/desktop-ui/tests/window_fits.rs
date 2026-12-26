//! The wide layout fits at every size the desktop window can have: nothing covers anything else, nothing is cut off at
//! the window's edge, and what a short window scrolls out of view comes into view when it gets the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::appearance::Appearance;
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{PHONE_MAX_WIDTH, TITLE_BAR_SERVER_WIDTH, Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Key, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};

/// The narrowest window with the wide layout: the space at the window's sides comes on top.
const NARROWEST: f32 = PHONE_MAX_WIDTH + 16.0;
const ADDRESS: &str = "annemarie.van-den-hoogenhuyze.workshop@example.org";

fn chat(width: f32, height: f32, unread: u32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, height])
        .with_context_setup(|ctx| {
            ctx.set_fonts(fonts());
            Appearance::resolve(None, None).0.install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_quiet_times(QuietTimes::default());
    for update in [
        Update::Enrolled { server: "chat.branch-office.example.org:8444".into() },
        Update::SignedIn { email: ADDRESS.into(), rooms: vec!["general".into(), "site".into()] },
        Update::Unread { room: "site".into(), unread },
    ] {
        h.state_mut().apply(update);
    }
    h.run_steps(4);
    h
}

/// Every control, and every text, with its place.
fn drawn(h: &Harness<'_, Window>) -> Vec<(String, Rect)> {
    let of_interest = |role| matches!(role, Role::Button | Role::RadioButton | Role::TextInput | Role::MultilineTextInput | Role::Label);
    h.root()
        .children_recursive()
        .filter(|node| of_interest(node.accesskit_node().role()))
        .map(|node| (node.accesskit_node().label().or(node.accesskit_node().value()).unwrap_or_default(), node.rect()))
        .filter(|(_, rect)| rect.is_positive())
        .collect()
}

fn assert_fits(h: &Harness<'_, Window>, what: &str) {
    let (drawn, window) = (drawn(h), h.ctx.content_rect().expand(0.5));
    assert!(drawn.len() > 15, "{what}: {drawn:?}");
    for (at, (name, rect)) in drawn.iter().enumerate() {
        assert!(window.contains_rect(*rect), "{what}: {name:?} is cut off: {rect:?}");
        for (other, covered) in &drawn[at + 1..] {
            assert!(!rect.shrink(1.0).intersects(covered.shrink(1.0)), "{what}: {name:?} and {other:?} cover each other: {rect:?} {covered:?}");
        }
    }
}

#[test]
fn nothing_is_covered_or_cut_off_at_any_width() {
    for unread in [0, 1280] {
        for width in [NARROWEST, 720.0, 840.0, 960.0, TITLE_BAR_SERVER_WIDTH, TITLE_BAR_SERVER_WIDTH + 16.0, 1400.0] {
            let mut h = chat(width, 640.0, unread);
            assert_fits(&h, &format!("{width} wide, {unread} unread"));
            h.get_by_label("Attach file").click();
            h.run_steps(4);
            h.get_by_label("Path of the file to attach");
            assert_fits(&h, &format!("{width} wide, attaching"));
        }
    }
}

#[test]
fn what_a_short_window_scrolls_away_comes_into_view_with_the_keyboard() {
    let mut h = chat(NARROWEST, 260.0, 0);
    let seen = |h: &Harness<'_, Window>, name: &str| h.ctx.content_rect().contains_rect(h.get_by_label(name).rect());
    assert!(!seen(&h, "Quiet"));
    h.get_by_label("Saved").focus();
    h.run_steps(4);
    assert!(seen(&h, "Saved"));
    h.key_press(Key::Tab);
    h.run_steps(4);
    assert!(h.get_by_label("Quiet").is_focused() && seen(&h, "Quiet"));
}
