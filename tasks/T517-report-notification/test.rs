//! T517: a moderator who is not looking at the reports gets a system notification when a message is reported. It says
//! nothing of the message, opens the reports when it is chosen, and goes when they are looked at or none is left.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::reports::{Report, Reports};
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, Notification, Update, Window, fonts};
use egui::{Key, UserAttentionType, ViewportCommand, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

type Harnessed = Harness<'static, Window>;

/// Ana, a moderator with nothing reported, whose window does not have the keyboard.
fn window() -> Harnessed {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    focus(&mut h, false);
    told(&mut h, &[]);
    h
}

fn focus(h: &mut Harnessed, focused: bool) {
    h.input_mut().focused = focused;
    h.run();
}

/// The open reports, by number and who reported.
fn told(h: &mut Harnessed, open: &[(u64, &str)]) {
    tell(h, open);
    h.run();
}

fn tell(h: &mut Harnessed, open: &[(u64, &str)]) {
    let report = |(number, reporter): &(u64, &str)| {
        let (room, author, text) = ("Plans".into(), BO.into(), "something bad".into());
        Report { number: *number, room, deletable: true, author, reporter: (*reporter).into(), reported_ms: 5, text, reason: "Rude".into() }
    };
    let listed: Vec<_> = open.iter().map(report).collect();
    h.state_mut().apply(Update::Reports(Some(Reports { open: u32::try_from(listed.len()).unwrap(), listed })));
}

/// What the system was asked: the title and the words of what to show, or `None` for a notification that goes.
fn asked(h: &mut Harnessed) -> Vec<Option<(String, String)>> {
    let asks = h.state_mut().take_notifications().into_iter();
    asks.map(|ask| match ask {
        Notification::Show { title, body, .. } => Some((title, body)),
        Notification::Clear { .. } => None,
    })
    .collect()
}

fn key(h: &mut Harnessed) -> String {
    let [Notification::Show { room, .. }] = &h.state_mut().take_notifications()[..] else { panic!("no notification") };
    room.clone()
}

#[test]
fn a_new_report_is_notified_once_and_without_the_message() {
    let mut h = window();
    assert_eq!(asked(&mut h), [], "nothing is reported");
    tell(&mut h, &[(1, CY)]);
    h.step();
    let flash = ViewportCommand::RequestUserAttention(UserAttentionType::Informational);
    assert!(h.output().viewport_output[&ViewportId::ROOT].commands.contains(&flash), "the taskbar entry asks for attention");
    let wanted = ("Reported messages".to_owned(), "A message was reported to the moderators.".to_owned());
    assert_eq!(asked(&mut h), [Some(wanted.clone())]);
    // The same reports told again are no news, and neither is one she made, however the server spells her address.
    told(&mut h, &[(1, CY)]);
    told(&mut h, &[(1, CY), (2, "Ana@Example.org")]);
    assert_eq!(asked(&mut h), []);
    told(&mut h, &[(1, CY), (2, ANA), (3, CY)]);
    assert_eq!(asked(&mut h), [Some(wanted)]);
    // Another moderator dealt with them all.
    told(&mut h, &[(3, CY)]);
    assert_eq!(asked(&mut h), [], "one is left");
    told(&mut h, &[]);
    assert_eq!(asked(&mut h), [None]);
}

#[test]
fn what_was_reported_before_she_signed_in_is_no_news_and_signing_out_takes_it_down() {
    let mut h = window();
    h.state_mut().apply(Update::SignedOut);
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    told(&mut h, &[(4, CY)]);
    assert_eq!(asked(&mut h), []);
    // The connection was lost, and somebody reported a message until it was back.
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    told(&mut h, &[(4, CY), (5, CY)]);
    let up = key(&mut h);
    h.state_mut().apply(Update::SignedOut);
    h.run();
    assert_eq!(asked(&mut h), [None]);
    assert!(!h.state_mut().open_notified(&up), "signed out");
}

#[test]
fn it_opens_the_reports_and_goes_when_she_looks() {
    let mut h = window();
    told(&mut h, &[(1, CY)]);
    let up = key(&mut h);
    // The window alone is not a look at the reports.
    focus(&mut h, true);
    assert_eq!(asked(&mut h), []);
    assert!(h.state_mut().open_notified(&up));
    h.run();
    h.get_by_label("something bad");
    assert!(h.get_by_label("Done").accesskit_node().is_focused());
    assert_eq!(asked(&mut h), [None]);
    // The next one comes into the list in front of her.
    told(&mut h, &[(1, CY), (2, CY)]);
    assert_eq!(asked(&mut h), []);
    // Behind another program she does not see it.
    focus(&mut h, false);
    told(&mut h, &[(1, CY), (2, CY), (3, CY)]);
    assert_eq!(asked(&mut h).len(), 1);
    focus(&mut h, true);
    assert_eq!(asked(&mut h), [None]);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("something bad").is_none());
    assert!(h.get_by_label("Reports: 3").accesskit_node().is_focused());

    // It leaves another dialog as it is, and opens nothing for whoever is no moderator any more.
    told(&mut h, &[(4, CY)]);
    let up = key(&mut h);
    h.get_by_label("Go to").click();
    h.run();
    assert!(h.state_mut().open_notified(&up));
    h.run();
    h.get_by_label("Room, person or command");
    assert!(h.query_by_label("something bad").is_none());
    h.state_mut().apply(Update::Reports(None));
    h.run();
    assert_eq!(asked(&mut h), [None]);
    assert!(!h.state_mut().open_notified(&up));
}

#[test]
fn it_is_quiet_when_she_asked_for_that() {
    let mut h = window();
    h.state_mut().set_clock(Clock { now_ms: || 1_000_000, offset_seconds: |_| 0 });
    let quiet = QuietTimes { paused_until: 4_000_000, ..Default::default() };
    h.state_mut().set_quiet_times(quiet);
    h.run();
    told(&mut h, &[(1, CY)]);
    assert_eq!(asked(&mut h), []);
    h.get_by_label("Reports: 1");
}
