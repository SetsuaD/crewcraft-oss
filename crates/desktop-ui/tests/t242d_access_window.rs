//! T242d: what the window says before this device's access runs out: at the sign-in screen, and in the chat only when
//! renewing it did not work. Driven headless through egui's accessibility tree, on a desktop's and a phone's window.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{AccessEnds, Update, Window, fonts};
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ACCESS: &str = "This device's access";

fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Enrolled { server: "chat.example.org:7443".into() });
    h
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn soon(days: u32, renewable: bool) -> Update {
    Update::Access(Some(AccessEnds::In { days, renewable }))
}

/// What the window says of this device's access, and whether a screen reader is told and the whole of it is in view.
fn said(h: &Harness<'_, Window>) -> Option<String> {
    let line = h.query_by_label_contains(ACCESS)?;
    assert_eq!(line.accesskit_node().live(), Live::Polite);
    assert!(h.ctx.content_rect().contains_rect(line.rect()), "{:?}", line.rect());
    line.accesskit_node().value().or_else(|| line.accesskit_node().label())
}

#[test]
fn the_sign_in_screen_says_what_to_do_while_there_is_time_and_afterwards() {
    for size in [[1100.0, 700.0], [390.0, 800.0]] {
        let mut h = window(size);
        assert_eq!(said(&h), None);
        // It comes while the person types: they go on typing in the same field.
        h.get_by_label("Email").click();
        h.run();
        h.get_by_label("Email").type_text("ana@");
        h.run();
        apply(&mut h, soon(9, true));
        assert!(h.get_by_label("Email").is_focused());
        let text = said(&h).unwrap();
        assert!(text.contains("9 days") && text.contains("Sign in before then"), "{text}");
        // One day and less than one are said as such.
        apply(&mut h, soon(1, true));
        assert!(said(&h).unwrap().contains("in 1 day."));
        apply(&mut h, soon(0, true));
        assert!(said(&h).unwrap().contains("less than a day"));
        // Too late: the message names the button that helps, and it is there.
        apply(&mut h, Update::Access(Some(AccessEnds::Over)));
        let text = said(&h).unwrap();
        assert!(text.contains("ran out") && text.contains("administrator") && text.contains("Use a new invitation link"), "{text}");
        assert!(h.query_by_label("Use a new invitation link").is_some());
        apply(&mut h, Update::Access(None));
        assert_eq!(said(&h), None);
    }
}

#[test]
fn the_chat_says_it_only_when_renewing_did_not_work() {
    for size in [[1100.0, 700.0], [390.0, 800.0]] {
        let mut h = window(size);
        apply(&mut h, soon(9, true));
        apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
        assert_eq!(said(&h), None, "the app is renewing it");
        apply(&mut h, soon(9, false));
        assert!(said(&h).unwrap().contains("could not renew it"));
        apply(&mut h, Update::Access(Some(AccessEnds::Over)));
        assert!(said(&h).unwrap().contains("sign out"));
        apply(&mut h, Update::Access(None));
        assert_eq!(said(&h), None);
    }
}
