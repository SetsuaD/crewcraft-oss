//! T537: a line of a message can be a title, or the headline of an announcement. Both are marks that are typed or written by
//! the Format buttons; previews and a screen reader have an announcement in words, and headings to go to.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::ops::Range;

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::format_bar::{How, change};
use crewcraft_desktop_ui::text::{Kind, formatted, html_to_text, source};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::MemberRole;
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_server_core::render::render;
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Color32, Event, Key, Modifiers, Rect, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [900.0, 700.0];
const PHONE: [f32; 2] = [390.0, 800.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const GENERAL: &str = "crew-general";

/// Each block: what it is, what stands before its words, and the words.
fn blocks(typed: &str) -> Vec<(Kind, String, String)> {
    let read = formatted(&render(typed));
    let piece = |range: &Range<usize>| read.text[range.clone()].to_owned();
    read.blocks.iter().map(|block| (block.kind, piece(&block.mark), piece(&block.range))).collect()
}

fn block(kind: Kind, mark: &str, words: &str) -> (Kind, String, String) {
    (kind, mark.to_owned(), words.to_owned())
}

#[test]
fn a_marked_line_is_a_title() {
    let typed = "#! Closed on **Friday**\nAll day.\n\n# Who to call\n- bo\n#  The gate \nend";
    assert_eq!(
        blocks(typed),
        [
            block(Kind::Announcement, "Announcement: ", "Closed on Friday"),
            block(Kind::Lines, "", "All day."),
            block(Kind::Title, "", "Who to call"),
            block(Kind::Item(0), "\u{2022} ", "bo"),
            block(Kind::Title, "", "The gate"),
            block(Kind::Lines, "", "end"),
        ]
    );
    // Editing gives back what was typed, and a preview has the words alone.
    assert_eq!(source(&render(typed)), typed);
    assert_eq!(html_to_text(&render("# Plan\nsee")), "Plan\nsee");
    assert_eq!(html_to_text(&render("#! Closed")), "Announcement: Closed");
    for other in ["#1 of 3", "#plans", "a # b", " a\n # b", "## two", "#!/bin/sh", "x\n# \ny", "x\n#!  \ny"] {
        assert!(blocks(other).iter().all(|(kind, ..)| *kind == Kind::Lines), "{other:?}");
    }
    assert_eq!(blocks("> # a")[0], block(Kind::Quote, "> ", "# a"));
    assert_eq!(blocks("```\n# a\n```")[0], block(Kind::Code, "", "# a"));
}

/// `before` and `after` have `<` and `>` around what is selected, or `|` for the cursor.
#[track_caller]
fn check(how: How, before: &str, after: &str) {
    let read = |marked: &str| {
        let start = marked.find(['<', '|']).unwrap();
        let end = marked.find('>').map_or(start, |end| end - 1);
        (marked.replace(['<', '>', '|'], ""), start..end)
    };
    let (mut text, selected) = read(before);
    let now = change(&mut text, selected, how);
    assert_eq!((text, now), read(after), "{how:?} {before:?}");
}

#[test]
fn the_buttons_mark_a_line_and_take_the_mark_off() {
    check(How::Title, "Pl|an\nsee", "# Pl|an\nsee");
    check(How::Title, "# Pl|an\nsee", "Pl|an\nsee");
    check(How::Title, "|", "# |");
    check(How::Announcement, "a\nClo|sed", "a\n#! Clo|sed");
    check(How::Announcement, "#! Clo|sed", "Clo|sed");
    check(How::Title, "<a\n\nb>", "<# a\n\n# b>");
    // A line is one thing: a title of either kind, an item or a quote.
    check(How::Announcement, "# Clo|sed", "#! Clo|sed");
    check(How::Title, "#! Clo|sed", "# Clo|sed");
    check(How::Title, "- mi|lk", "# mi|lk");
    check(How::Bullets, "# mi|lk", "- mi|lk");
    check(How::Numbers, "#! mi|lk", "1. mi|lk");
    // The mark of the line stays in front of the marks of its words.
    check(How::Bold, "<# Plan>", "# **<Plan>**");
    check(How::Bold, "<#! Plan>", "#! **<Plan>**");
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// Ana in the General channel of a team, or in a room of no team, where `author` wrote `typed`.
fn chat(size: [f32; 2], channel: bool, author: &str, typed: &str, edited: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let channels = vec![(GENERAL.to_owned(), ChannelKind::General)];
    let team = Team { team: "crew".into(), name: "Crew".into(), role: MemberRole::Member, channels };
    apply(&mut h, Update::Teams { offered: true, teams: if channel { vec![team] } else { Vec::new() } });
    let details = BTreeMap::from([(GENERAL.to_owned(), ("General".to_owned(), String::new()))]);
    apply(&mut h, Update::RoomDetails { offered: true, details });
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![GENERAL.into()] });
    h.get_by_role_and_label(Role::Button, if channel { "General, in Crew" } else { "General" }).click();
    settle(&mut h);
    let line = Line { cursor: 5, author: author.into(), html: render(typed), edited };
    apply(&mut h, Update::Snapshot { room: GENERAL.into(), shown: vec![Shown::Line(line)] });
    h.state_mut().take_actions();
    h
}

/// Where each piece of text called `text` is drawn, and how high its letters are.
#[track_caller]
fn drawn(h: &Harness<'_, Window>, text: &str) -> (Rect, f32) {
    let found = h.output().shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Text(shape) if shape.galley.text() == text => {
            Some((shape.visual_bounding_rect(), shape.galley.job.sections.first().map_or(0.0, |section| section.format.font_id.size)))
        }
        _ => None,
    });
    found.unwrap_or_else(|| panic!("{text:?} is not drawn"))
}

/// The filled shapes behind all of `inside`, the last drawn last.
fn behind(h: &Harness<'_, Window>, inside: Rect) -> Vec<(Rect, Color32)> {
    let shapes = h.output().shapes.iter();
    let filled = shapes.filter_map(|shape| if let Shape::Rect(rect) = &shape.shape { Some((rect.rect, rect.fill)) } else { None });
    filled.filter(|(rect, fill)| *fill != Color32::TRANSPARENT && rect.contains_rect(inside)).collect()
}

#[test]
fn a_title_is_larger_and_an_announcement_stands_on_a_band() {
    for (size, channel, author) in [(WIDE, true, BO), (PHONE, true, BO), (WIDE, false, BO), (WIDE, false, ANA), (PHONE, false, ANA)] {
        let h = chat(size, channel, author, "#! Closed\nAll day.\n# Calls\nTo bo.", false);
        let (headline, title, words) = (drawn(&h, "Closed"), drawn(&h, "Calls"), drawn(&h, "All day."));
        assert!(headline.1 > words.1 && title.1 > words.1);
        // The word for it is over the headline, and the band is behind both but not behind what follows.
        let word = drawn(&h, "Announcement").0;
        assert!(word.bottom() <= headline.0.top() + 2.0 && word.left() < headline.0.right(), "{word:?} {headline:?}");
        let (band, fill) = *behind(&h, headline.0.union(word)).last().unwrap();
        assert!(band.bottom() <= words.0.top() && band.width() > 2.0 * headline.0.width(), "{band:?}");
        assert!(band.right() <= size[0]);
        // It is seen on its message, whoever wrote that.
        assert_ne!(fill, behind(&h, words.0).last().unwrap().1, "{size:?} {author}");
        assert_ne!(behind(&h, title.0).last().unwrap().1, fill);
    }
    // The band covers nothing of what is before it.
    let h = chat(WIDE, true, BO, "Hello all\n#! Closed", false);
    let word = drawn(&h, "Announcement").0;
    assert!(behind(&h, word).last().unwrap().0.top() >= drawn(&h, "Hello all").0.bottom(), "{word:?}");
    // That it was edited is not part of the title.
    let h = chat(WIDE, true, BO, "# Calls", true);
    assert!(drawn(&h, "(edited)").1 < drawn(&h, "Calls").1);
}

#[test]
fn a_long_title_goes_on_over_more_lines() {
    let long = "a headline that goes on and on until it has to go on over the next line and the one after that in every window";
    for size in [WIDE, PHONE] {
        for mark in ["# ", "#! "] {
            let h = chat(size, true, BO, &format!("{mark}{long}\nAll day."), false);
            let (title, height) = drawn(&h, long);
            assert!(title.height() > 1.5 * height && title.right() <= size[0], "{size:?} {title:?}");
            assert!(title.bottom() <= drawn(&h, "All day.").0.top());
        }
    }
}

#[test]
fn a_screen_reader_has_headings_in_a_message_that_is_still_one() {
    let h = chat(WIDE, true, BO, "#! Closed\nAll day.\n# Calls", false);
    let message = h.get_by_role_and_label(Role::Label, "Announcement: Closed\nAll day.\nCalls");
    assert_eq!(message.accesskit_node().role(), Role::Label);
    h.get_by_role_and_label(Role::Heading, "Announcement: Closed");
    h.get_by_role_and_label(Role::Heading, "Calls");
}

#[test]
fn an_announcement_is_written_by_keyboard() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, true, BO, "hello", false);
        h.get_by_label("Format").click();
        settle(&mut h);
        h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
        settle(&mut h);
        h.event(Event::Text("Closed".into()));
        settle(&mut h);
        for _ in 0..60 {
            if h.get_by_label("Announcement").is_focused() {
                break;
            }
            h.key_press(Key::Tab);
            settle(&mut h);
        }
        h.key_press(Key::Enter);
        settle(&mut h);
        let composer = h.get_by_role_and_label(Role::MultilineTextInput, "Message");
        assert!(composer.is_focused());
        assert_eq!(composer.value().as_deref(), Some("#! Closed"));
        h.key_press_modifiers(Modifiers::NONE, Key::Enter);
        settle(&mut h);
        let asked = h.state_mut().take_actions();
        assert!(asked.contains(&Action::Room(Command::Post { room: GENERAL.into(), text: "#! Closed".into() })), "{asked:?}");
    }
}
