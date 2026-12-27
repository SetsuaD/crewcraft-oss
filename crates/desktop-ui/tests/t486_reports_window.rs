//! T486 in the window: somebody else's message can be reported, by keyboard too; and a moderator sees what was reported, and
//! closes a report or, asked once more, deletes the message.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::reports::{Handle, Report, Reports};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::ReportsOffered(true));
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown: vec![line(1, ANA, "my words"), line(2, BO, "his words")] });
    h.run();
    h
}

fn sent(h: &mut Harnessed) -> Vec<Command> {
    let actions = h.state_mut().take_actions();
    let of = |action| match action {
        Action::Room(command @ (Command::Report { .. } | Command::HandleReport { .. })) => Some(command),
        _ => None,
    };
    actions.into_iter().filter_map(of).collect()
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn report(number: u64, text: &str, deletable: bool) -> Report {
    let (author, reporter) = (BO.to_owned(), "cy@example.org".to_owned());
    Report { number, room: "Plans".into(), deletable, author, reporter, reported_ms: 5, text: text.into(), reason: "Why".into() }
}

fn told(h: &mut Harnessed, open: u32, listed: Vec<Report>) {
    h.state_mut().apply(Update::Reports(Some(Reports { open, listed })));
    h.run();
}

#[test]
fn somebody_elses_message_is_reported() {
    let mut h = window([1100.0, 800.0]);
    press(&mut h, "my words");
    assert!(h.query_by_label("Delete").is_some() && h.query_by_label("Report").is_none(), "nobody reports their own");
    press(&mut h, "his words");
    let report = h.get_by_label("Report");
    report.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let reason = h.get_by_label("What is wrong with it? (optional)");
    assert!(reason.accesskit_node().is_focused());
    reason.type_text("Not nice");
    h.run();
    press(&mut h, "Send report");
    let wanted = Command::Report { room: "general".into(), target: 2, reason: "Not nice".into() };
    assert_eq!(sent(&mut h), std::slice::from_ref(&wanted));
    // It says why not, and what was written is still there.
    h.state_mut().apply(Update::Reported(Err("No moderators.".into())));
    h.run();
    assert!(h.query_by_label("No moderators.").is_some());
    press(&mut h, "Send report");
    assert_eq!(sent(&mut h), [wanted]);
    h.state_mut().apply(Update::Reported(Ok(())));
    h.run();
    assert!(h.query_by_label("Send report").is_none());
    assert!(h.get_by_label("Report").accesskit_node().is_focused());
    assert_eq!(h.state().announcement(), Some("The message is reported to the moderators."));
    press(&mut h, "Report");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Send report").is_none() && sent(&mut h).is_empty());

    h.state_mut().apply(Update::ReportsOffered(false));
    h.run();
    assert!(h.query_by_label("Report").is_none());
}

#[test]
fn a_moderator_handles_what_was_reported() {
    for size in [[1100.0, 800.0], [390.0, 700.0]] {
        let phone = size[0] < 600.0;
        let mut h = window(size);
        if phone {
            press(&mut h, "Account");
        }
        assert!(h.query_by_label("Reports").is_none(), "only a moderator has it");
        told(&mut h, 0, Vec::new());
        assert!(h.query_by_label("Reports").is_some());
        told(&mut h, 21, vec![report(1, "First", true), report(2, "Second", false)]);
        assert_eq!(h.state().announcement(), Some("A message was reported to the moderators."));
        press(&mut h, "Reports: 21");
        assert!(h.query_by_label("First").is_some() && h.query_by_label("19 more come after these.").is_some());
        assert_eq!(h.query_all_by_label_contains("Delete the message").count(), 1, "the second is gone already");
        let delete = format!("Delete the message: {BO}, report 1");
        if phone {
            assert!(h.get_by_label(&delete).rect().height() >= 44.0);
        }

        // Asked first; Esc and Keep take it back, and nothing is sent.
        press(&mut h, &delete);
        assert!(h.get_by_label(&format!("Keep: {BO}, report 1")).accesskit_node().is_focused());
        h.key_press(Key::Escape);
        h.run();
        assert!(h.get_by_label(&delete).accesskit_node().is_focused() && sent(&mut h).is_empty());
        press(&mut h, &delete);
        press(&mut h, &format!("Delete: {BO}, report 1"));
        assert_eq!(sent(&mut h), [Command::HandleReport { handle: Handle::Delete, number: 1 }]);
        told(&mut h, 1, vec![report(2, "Second", false)]);
        assert!(h.query_by_label("The message is deleted.").is_some() && h.query_by_label("First").is_none());
        assert!(h.get_by_label("Done").accesskit_node().is_focused());

        press(&mut h, &format!("Close the report: {BO}, report 2"));
        assert_eq!(sent(&mut h), [Command::HandleReport { handle: Handle::Close, number: 2 }]);
        h.state_mut().apply(Update::ReportsFailed("Not now.".into()));
        h.run();
        assert!(h.query_by_label("Not now.").is_some() && h.query_by_label("Second").is_some());
        told(&mut h, 0, Vec::new());
        assert!(h.query_by_label("There are no open reports.").is_some());

        // Whoever is no moderator any more sees none of it.
        h.state_mut().apply(Update::Reports(None));
        h.run();
        assert!(h.query_by_label("Reported messages").is_none() && h.query_by_label("Reports").is_none());
    }
}

#[test]
fn the_keyboard_opens_them() {
    let mut h = window([1100.0, 800.0]);
    told(&mut h, 1, vec![report(1, "First", true)]);
    assert_ne!(h.state().announcement(), Some("A message was reported to the moderators."), "it was there before");
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("reported");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label("Reported messages").is_some());
}
