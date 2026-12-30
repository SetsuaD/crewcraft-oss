//! T470: light, dark or automatic colors and the theme, chosen in the window: it shows at once, by keyboard too, and the app
//! is told what to keep.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::appearance::{Appearance, Choice, Mode};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Context, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const WIDE: [f32; 2] = [1000.0, 700.0];
const PHONE: [f32; 2] = [360.0, 640.0];
const AUTO: &str = "Auto: light or dark as this device is set";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn chat(size: [f32; 2], given: Appearance, choice: &Choice) -> Harness<'static, Window> {
    let mut window = Window::new();
    let look = given.chosen(choice);
    window.offer_colors(given, choice.clone());
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(move |ctx: &Context| {
            ctx.set_fonts(fonts());
            look.install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    settle(&mut h);
    h
}

fn key(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn radio(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_role_and_label(Role::RadioButton, name).click();
    settle(h);
}

fn open(h: &mut Harness<'_, Window>) {
    h.get_by_role_and_label(Role::Button, "Display").click();
    settle(h);
}

/// The colour behind the panes.
fn pane(h: &Harness<'_, Window>) -> egui::Color32 {
    h.ctx.global_style().visuals.panel_fill
}

#[test]
fn a_choice_shows_at_once_and_is_told_once() {
    let mut h = chat(WIDE, Appearance::default(), &Choice::default());
    open(&mut h);
    assert!(h.get_by_role_and_label(Role::RadioButton, AUTO).is_focused(), "the one that is set has the focus");
    assert_eq!(h.state_mut().take_colors(), None);
    radio(&mut h, "Light");
    let light = pane(&h);
    assert_eq!(h.state_mut().take_colors(), Some(Choice { mode: Some(Mode::Light), theme: None, size: None }));
    assert_eq!(h.state_mut().take_colors(), None);
    radio(&mut h, "Dark");
    assert_ne!(pane(&h), light);
    let dark = pane(&h);
    radio(&mut h, "High contrast");
    assert_ne!(pane(&h), dark);
    let chosen = h.state_mut().take_colors();
    assert_eq!(chosen, Some(Choice { mode: Some(Mode::Dark), theme: Some("crewcraft-high-contrast".into()), size: None }));

    // The same look at the next start, over whatever the device was given.
    let (given, _) = Appearance::resolve(Some("[appearance]\nmode = \"light\"\n"), None);
    let next = chat(WIDE, given, &chosen.unwrap());
    assert_eq!(pane(&next), pane(&h));
}

#[test]
fn the_keyboard_opens_it_chooses_and_comes_back() {
    let mut h = chat(WIDE, Appearance::default(), &Choice::default());
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Room, person or command").type_text("dark");
    settle(&mut h);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Tab);
    key(&mut h, Key::Space);
    assert_eq!(h.state_mut().take_colors().unwrap().mode, Some(Mode::Dark));
    key(&mut h, Key::Escape);
    assert!(h.query_by_label(AUTO).is_none());

    h.get_by_role_and_label(Role::Button, "Display").focus();
    settle(&mut h);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Escape);
    assert!(h.get_by_role_and_label(Role::Button, "Display").is_focused());
}

#[test]
fn a_phone_has_it_in_the_account_pane_with_choices_a_finger_can_hit() {
    let mut h = chat(PHONE, Appearance::default(), &Choice::default());
    h.get_by_label("Account").click();
    settle(&mut h);
    open(&mut h);
    for name in ["Light", AUTO, "Dark", "CrewCraft", "High contrast"] {
        let rect = h.get_by_role_and_label(Role::RadioButton, name).rect();
        assert!(rect.height() >= 44.0 && rect.right() <= PHONE[0], "{name} {rect:?}");
    }
    h.get_by_role_and_label(Role::Button, "Done").click();
    settle(&mut h);
    assert!(h.query_by_label(AUTO).is_none());
}
