//! T474: lists, quotes, blocks of code and struck words. The window reads them from what was typed, so a message from
//! before shows them too. Each looks like what it is; to the keyboard and a screen reader the message stays one; and
//! what is not a mark, or is never closed, stays as it was typed.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::text::{Format, Formatted, Kind, formatted, html_to_text, source};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_server_core::render::render;
use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const BO: &str = "bo@example.org";
const ROOM: &str = "general";

fn read(typed: &str) -> Formatted {
    formatted(&render(typed))
}

/// Each block: what it is, what stands before its words, and the words.
fn blocks(typed: &str) -> Vec<(Kind, String, String)> {
    let read = read(typed);
    read.blocks.iter().map(|block| (block.kind, read.text[block.mark.clone()].to_owned(), read.text[block.range.clone()].to_owned())).collect()
}

fn block(kind: Kind, mark: &str, words: &str) -> (Kind, String, String) {
    (kind, mark.to_owned(), words.to_owned())
}

/// The formatted words of `typed`.
fn formats(typed: &str) -> Vec<(String, Format)> {
    let read = read(typed);
    read.formats.iter().map(|(range, format)| (read.text[range.clone()].to_owned(), *format)).collect()
}

#[test]
fn a_message_is_read_in_blocks() {
    let typed = "To do:\n\n- buy *milk*\n  - and bread\n1. first\n12) twelfth\n> she said\n> go\nthen\n```rust\nlet a = **b**;\n- no item\n```\nend";
    assert_eq!(
        blocks(typed),
        [
            block(Kind::Lines, "", "To do:"),
            block(Kind::Item(0), "\u{2022} ", "buy milk"),
            block(Kind::Item(1), "\u{2022} ", "and bread"),
            block(Kind::Item(0), "1. ", "first"),
            block(Kind::Item(0), "12) ", "twelfth"),
            block(Kind::Quote, "> ", "she said\ngo"),
            block(Kind::Lines, "", "then"),
            block(Kind::Code, "", "let a = **b**;\n- no item"),
            block(Kind::Lines, "", "end"),
        ]
    );
    assert!(read("```\nhttps://example.org\n```").links.is_empty());
    // What a preview says of it, in the same words.
    assert_eq!(html_to_text(&render("so:\n- one\n> two")), "so:\n\u{2022} one\n> two");
}

#[test]
fn what_only_looks_like_a_mark_stays_as_typed() {
    for typed in [
        "-5 degrees",
        "+ 1 for that",
        "a\n- \nb",
        "a_b_ c",
        "_a_b c",
        "~~no ~~",
        "~~ no~~",
        "2026. was long",
        "1.5 litres",
        ">:( no",
        "- ",
        "```\nnever closed",
        "``` two words\na\n```",
        "a_file_name and _x",
        "2 ~ 3 ~~ 4",
        "~~ no ~~",
        "_ no _",
        "**",
        "a\n\nb",
        "* * *x",
    ] {
        let read = read(typed);
        if typed != "* * *x" {
            assert_eq!(read.text, typed.trim(), "{typed}");
            let kinds: Vec<Kind> = read.blocks.iter().map(|block| block.kind).collect();
            assert_eq!(kinds, [Kind::Lines], "{typed}");
        }
        assert_eq!(read.formats, [], "{typed}");
    }
}

#[test]
fn struck_and_underscored_words_and_marks_within_marks() {
    let none = Format::default();
    let (bold, struck, italic) = (Format { bold: true, ..none }, Format { struck: true, ..none }, Format { italic: true, ..none });
    assert_eq!(formats("~~gone~~ and _so_."), [("gone".into(), struck), ("so".into(), italic)]);
    assert_eq!(formats("**all ~~of it~~**"), [("all ".into(), bold), ("of it".into(), Format { struck: true, ..bold })]);
    assert_eq!(formats("**bold *and more***"), [("bold ".into(), bold), ("and more".into(), Format { italic: true, ..bold })]);
    assert_eq!(source("<s>a</s> <del>b</del>"), "~~a~~ ~~b~~");
    // An address is not cut up by the marks in it.
    let address = "https://example.org/_a_/~~b~~/*c*/d";
    assert_eq!(read(address).links[0].address, address);
}

#[test]
fn any_text_is_read_whole() {
    let parts = ["*", "**", "_", "~~", "`", "```", "[", "](https://b.c)", "a", "\u{e9}", " ", "\n", "- ", "> ", "1. ", "https://b.c/", "\\", "<"];
    let mut state = 11u64;
    for _ in 0..20_000 {
        let mut typed = String::new();
        for _ in 0..12 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            typed.push_str(parts[(state >> 33) as usize % parts.len()]);
        }
        let read = read(&typed);
        // Every range is a piece of the text, after the one before it.
        for ranges in [
            read.formats.iter().map(|(range, _)| range.clone()).collect::<Vec<_>>(),
            read.links.iter().map(|link| link.range.clone()).collect(),
            read.blocks.iter().map(|block| block.mark.start..block.range.end).collect(),
        ] {
            assert!(ranges.iter().all(|range| read.text.get(range.clone()).is_some()), "{typed:?}");
            assert!(ranges.windows(2).all(|two| two[0].end <= two[1].start), "{typed:?}");
        }
        // Nobody's words are lost.
        let words = |text: &str| text.matches(['a', '\u{e9}', '\\', '<']).count();
        assert!(words(&read.text) >= words(&typed) - typed.matches("```a").count(), "{typed:?} {:?}", read.text);
    }
}

fn chat(typed: &str) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([700.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec![ROOM.to_owned()] });
    let line = Line { cursor: 5, author: BO.to_owned(), html: render(typed), edited: true };
    h.state_mut().apply(Update::Snapshot { room: ROOM.to_owned(), shown: vec![Shown::Line(line)] });
    h.run();
    h.state_mut().take_actions();
    h
}

/// Where each piece of text is drawn.
fn drawn(h: &Harness<'static, Window>, text: &str) -> Rect {
    fn find(shape: &Shape, text: &str) -> Option<Rect> {
        match shape {
            Shape::Text(shape) if shape.galley.text() == text => Some(shape.visual_bounding_rect()),
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
            _ => None,
        }
    }
    h.output().shapes.iter().find_map(|shape| find(&shape.shape, text)).unwrap_or_else(|| panic!("{text}"))
}

fn click(h: &mut Harness<'static, Window>, at: Pos2) {
    h.event(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
}

#[test]
fn a_list_stands_in_from_the_words_before_it() {
    let long = "a long item that goes on over the end of the line and on the next one starts under its own words, not its mark";
    let h = chat(&format!("To do\n- {long}\n  - bread\n> said\n```\nlet a;\n```"));
    let (before, item, deeper) = (drawn(&h, "To do"), drawn(&h, long), drawn(&h, "bread"));
    assert!(before.left() < item.left() && item.left() < deeper.left());
    let mark = drawn(&h, "\u{2022}");
    assert!(mark.right() < item.left() && before.left() <= mark.left());
    assert!(item.height() > 1.5 * before.height());
    // In order, none over another.
    let all = [before, item, deeper, drawn(&h, "said"), drawn(&h, "let a;"), drawn(&h, "(edited)")];
    assert!(all.windows(2).all(|two| two[0].bottom() <= two[1].top() + 1.0), "{all:?}");
}

/// The filled shapes behind or beside the words, without the bubble.
fn filled(h: &Harness<'static, Window>) -> Vec<Rect> {
    let bubble = drawn(h, "(edited)").height() * 4.0;
    let shapes = h.output().shapes.iter();
    shapes
        .filter_map(|shape| if let Shape::Rect(rect) = &shape.shape { Some(rect.rect) } else { None })
        .filter(|rect| rect.height() < bubble)
        .collect()
}

#[test]
fn a_quote_has_a_bar_and_code_a_background_and_calls_nobody() {
    let h = chat("@ana see\n> said\n> more\n```\n@ana let a;\n```");
    let (quote, code) = (drawn(&h, "said\nmore"), drawn(&h, "@ana let a;"));
    let rects = filled(&h);
    assert!(rects.iter().any(|bar| bar.right() < quote.left() && bar.width() < 5.0 && bar.y_range().contains(quote.center().y)));
    assert!(rects.iter().any(|behind| behind.contains_rect(code)));
    let underlined = |text: &str| {
        let galley = h.output().shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(shape) if shape.galley.text() == text => Some(shape.galley.clone()),
            _ => None,
        });
        galley.unwrap().job.sections.iter().any(|section| !section.format.underline.is_empty())
    };
    assert!(underlined("@ana see") && !underlined("@ana let a;"));
}

#[test]
fn a_message_of_many_blocks_is_one_to_the_keyboard_and_its_links_open() {
    let mut h = chat("see\n- [this](https://example.org/a)\n- that thing");
    let words = "see\n\u{2022} this\n\u{2022} that thing  (edited)";
    let message = h.get_by_label(words);
    assert_eq!(message.accesskit_node().role(), Role::Label);
    message.focus();
    h.run();
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(h.get_by_role_and_label(Role::Link, "this").is_focused());
    let link = h.get_by_role_and_label(Role::Link, "this").rect().center();
    click(&mut h, link);
    assert_eq!(h.state_mut().take_actions(), [Action::OpenLink { address: "https://example.org/a".into() }]);
    assert!(h.query_by_label("Reply").is_none());
    // A click on any of its words selects the message.
    let item = drawn(&h, "that thing  (edited)").center();
    click(&mut h, item);
    h.get_by_label("Reply");
}
