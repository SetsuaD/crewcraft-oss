//! T473: a message shows its formatting, and its links open. What the server made of the text is read back into words,
//! formats and links; an address written as it is becomes a link too; a link that names one site and leads to another
//! says so. In the window a link is a control of its own beside the message, for the pointer and the keyboard, and
//! editing a message gives back what was typed.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::appearance::BubbleColors;
use crewcraft_desktop_ui::text::{Format, formatted, html_to_text, source};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_server_core::render::render;
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::text::TextFormat;
use egui::{Color32, Key, Modifiers, PointerButton, Pos2, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";

/// The links in `html`: their words and where they go.
fn links(html: &str) -> Vec<(String, String)> {
    let read = formatted(html);
    read.links.iter().map(|link| (read.text[link.range.clone()].to_owned(), link.address.clone())).collect()
}

fn link(words: &str, address: &str) -> (String, String) {
    (words.to_owned(), address.to_owned())
}

#[test]
fn a_message_is_read_with_its_formats() {
    let read = formatted(&render("  plain **bold** *slanted* `a * b`\nnext"));
    assert_eq!(read.text, "plain bold slanted a * b\nnext");
    let formats: Vec<_> = read.formats.iter().map(|(range, format)| (&read.text[range.clone()], *format)).collect();
    let none = Format::default();
    assert_eq!(
        formats,
        [("bold", Format { bold: true, ..none }), ("slanted", Format { italic: true, ..none }), ("a * b", Format { code: true, ..none })]
    );
    // Formats inside one another, and a tag nobody closed.
    let read = formatted("<b>a<i>b</i></b><s>c");
    let formats: Vec<_> = read.formats.iter().map(|(range, format)| (&read.text[range.clone()], *format)).collect();
    let bold = Format { bold: true, ..none };
    assert_eq!(formats, [("a", bold), ("b", Format { italic: true, ..bold }), ("c", Format { struck: true, ..none })]);
}

#[test]
fn an_address_in_the_words_is_a_link() {
    let one = "https://example.org/a_b?c=1&d=(2)";
    for text in [format!("see {one}"), format!("({one})."), format!("\"{one}\", he said"), format!("{one}!\nmore"), format!("**{one}**: yes")] {
        assert_eq!(links(&render(&text)), [link(one, one)], "{text}");
    }
    assert_eq!(
        links("HTTP://Example.org and https://example.com"),
        [link("HTTP://Example.org", "http://Example.org"), link("https://example.com", "https://example.com")]
    );
    // Nothing else is: code, other schemes, and what only looks like the start of an address.
    for text in [
        "`https://example.org`",
        "file://example.org/a",
        "javascript://example.org/%0aalert(1)",
        "https://",
        "https:// example.org",
        "https:///a",
        "example.org",
    ] {
        assert_eq!(links(&render(text)), [], "{text}");
    }
}

#[test]
fn an_address_given_to_a_browser_has_only_safe_characters() {
    let (words, address) = links("https://example.org/caf\u{e9}\\a&#39;b|c").remove(0);
    assert_eq!(words, "https://example.org/caf\u{e9}\\a'b|c");
    assert_eq!(address, "https://example.org/caf%C3%A9%5Ca%27b%7Cc");
}

#[test]
fn a_link_that_names_another_site_shows_where_it_goes() {
    let evil = "https://example.com/login";
    for words in ["https://example.org", "example.org", "www.example.org/login", "Example.org:443"] {
        let read = formatted(&render(&format!("[{words}]({evil}) now")));
        assert_eq!(read.text, format!("{words} ({evil}) now"));
        // Both the words and the address lead there.
        assert_eq!(links(&render(&format!("[{words}]({evil}) now"))), [link(words, evil), link(evil, evil)]);
    }
    for words in ["the login page", "https://www.example.com", "example.com/login"] {
        assert_eq!(html_to_text(&render(&format!("[{words}]({evil})"))), words);
        assert_eq!(links(&render(&format!("[{words}]({evil})"))), [link(words, evil)]);
    }
    // One without words is its address.
    assert_eq!(links(&render(&format!("[]({evil})"))), [link(evil, evil)]);
}

#[test]
fn what_was_typed_comes_back_for_editing() {
    let typed =
        ["**bold** and *slanted*, `a <b> & c`", "[the page](https://example.org/a?b=1&c='2')", "2 * 3 ** 4 `", "[no](mailto:x) [half](", "a\n\nb"];
    for text in typed {
        assert_eq!(source(&render(text)), text);
    }
    // And for any mix of the characters that mean something.
    let parts = ["*", "**", "`", "[", "]", "(", ")", "a", " ", "\n", "https://b.c", "<", "&", "'"];
    let mut state = 7u64;
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..9 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            text.push_str(parts[(state >> 33) as usize % parts.len()]);
        }
        assert_eq!(source(&render(text.trim())), text.trim());
    }
}

fn chat(messages: &[(u64, &str)]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([700.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    let shown = messages.iter().map(|(cursor, text)| Shown::Line(Line { cursor: *cursor, author: ME.to_owned(), html: render(text), edited: false }));
    h.state_mut().apply(Update::Snapshot { room: ROOM.to_owned(), shown: shown.collect() });
    h.run();
    h.state_mut().take_actions();
    h
}

fn opened(h: &mut Harness<'static, Window>) -> Vec<String> {
    h.run();
    h.state_mut()
        .take_actions()
        .into_iter()
        .filter_map(|action| if let Action::OpenLink { address } = action { Some(address) } else { None })
        .collect()
}

fn press(h: &mut Harness<'static, Window>, at: Pos2, button: PointerButton) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
}

fn selected(h: &Harness<'static, Window>) -> bool {
    h.query_by_label("Edit").is_some()
}

const PAGE: &str = "https://example.org/page";

#[test]
fn a_click_on_a_link_opens_it_and_one_beside_it_selects_the_message() {
    let mut h = chat(&[(5, "[the page](https://example.org/page) has all that anybody needs to know about it")]);
    let place = h.get_by_role_and_label(Role::Link, "the page").rect();
    press(&mut h, place.center(), PointerButton::Primary);
    assert_eq!(opened(&mut h), [PAGE]);
    assert!(!selected(&h));
    press(&mut h, place.right_center() + egui::vec2(60.0, 0.0), PointerButton::Primary);
    assert_eq!(opened(&mut h), [""; 0]);
    assert!(selected(&h));
}

#[test]
fn a_message_that_is_only_a_link_can_be_selected() {
    for (button, beside) in [(PointerButton::Secondary, 0.0), (PointerButton::Primary, 6.0)] {
        let mut h = chat(&[(5, PAGE)]);
        let place = h.get_by_role_and_label(Role::Link, PAGE).rect();
        press(&mut h, place.left_center() - egui::vec2(beside, 0.0) + egui::vec2(if beside > 0.0 { 0.0 } else { 9.0 }, 0.0), button);
        assert_eq!(opened(&mut h), [""; 0]);
        assert!(selected(&h), "{button:?}");
    }
}

#[test]
fn a_link_over_two_lines_opens_from_both() {
    let long = format!("https://example.org/{}", "long/".repeat(20));
    let mut h = chat(&[(5, &format!("see {long} there"))]);
    let first = h.get_by_role_and_label(Role::Link, &long).rect();
    for below in [0.0, first.height()] {
        press(&mut h, first.center() + egui::vec2(0.0, below), PointerButton::Primary);
        assert_eq!(opened(&mut h), [long.as_str()], "{below}");
    }
}

#[test]
fn the_keyboard_reaches_a_link_and_opens_it() {
    let mut h = chat(&[(5, "read [the page](https://example.org/page) today"), (6, "and another message under it")]);
    h.get_by_label("read the page today").focus();
    h.run();
    h.key_press(Key::Tab);
    h.run();
    let node = h.get_by_role_and_label(Role::Link, "the page");
    assert!(node.is_focused());
    assert_eq!(node.accesskit_node().data().description(), Some(PAGE));
    // Where it goes shows without a pointer.
    assert!(h.query_by_label(PAGE).is_some());
    // That does not take the click on the message below it.
    let shown = h.get_by_label(PAGE).rect();
    let below = h.get_by_label("and another message under it").rect();
    assert!(shown.intersects(below));
    press(&mut h, shown.intersect(below).center(), PointerButton::Primary);
    assert!(selected(&h));
    h.get_by_role_and_label(Role::Link, "the page").focus();
    h.run();
    h.key_press(Key::Enter);
    assert_eq!(opened(&mut h), [PAGE]);
}

#[test]
fn an_edited_message_keeps_its_formatting_and_links() {
    let mut h = chat(&[(5, "**bold** and [the page](https://example.org/page) in it")]);
    h.get_by_label("bold and the page in it").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Edit").click();
    h.run();
    h.get_by_label("Message").focus();
    h.run();
    h.get_by_label("Message").type_text("!");
    h.run();
    h.get_by_label("Save").click();
    h.run();
    let text = "**bold** and [the page](https://example.org/page) in it!".to_owned();
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::Edit { room: ROOM.into(), target: 5, text })]);
}

/// How each part of the message that reads `text` is drawn.
fn drawn(h: &Harness<'static, Window>, text: &str) -> Vec<(String, TextFormat)> {
    fn find(shape: &Shape, text: &str) -> Option<Vec<(String, TextFormat)>> {
        match shape {
            Shape::Text(shape) if shape.galley.text() == text => {
                let job = &shape.galley.job;
                Some(
                    job.sections
                        .iter()
                        .map(|part| (job.text[part.byte_range.start.0..part.byte_range.end.0].to_owned(), part.format.clone()))
                        .collect(),
                )
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
            _ => None,
        }
    }
    h.output().shapes.iter().find_map(|shape| find(&shape.shape, text)).unwrap()
}

#[test]
fn each_format_looks_different_and_a_name_in_code_calls_nobody() {
    let h = chat(&[(5, "plain **bold** *slanted* `@ana` @ana")]);
    let parts = drawn(&h, "plain bold slanted @ana @ana");
    let part = |text: &str| parts.iter().filter(|(words, _)| words == text).map(|(_, format)| format).collect::<Vec<_>>();
    let plain = part("plain ")[0];
    assert!(part("slanted")[0].italics && !plain.italics);
    let [code, called] = part("@ana")[..] else { panic!("{parts:?}") };
    assert!(code.background != plain.background && code.underline.is_empty());
    assert!(!called.underline.is_empty());
    let width = |text: &str| chat(&[(5, text)]).get_by_label("all of it").rect().width();
    assert!(width("**all of it**") > width("all of it"));
}

#[test]
fn a_link_can_be_read_on_any_bubble() {
    let mut h = chat(&[(5, "see [the page](https://example.org/page)")]);
    let color = |h: &Harness<'static, Window>| drawn(h, "see the page").into_iter().map(|(_, format)| format.color).collect::<Vec<Color32>>();
    let bubbles = |h: &mut Harness<'static, Window>, fill| {
        h.state_mut().set_bubble_colors(BubbleColors { light_mine: fill, light_other: fill, dark_mine: fill, dark_other: fill });
        h.run();
    };
    bubbles(&mut h, Color32::BLACK);
    let [words, link] = color(&h)[..] else { panic!("two parts") };
    assert_ne!(words, link);
    // On a bubble of the link's own color it is written as the text is.
    bubbles(&mut h, link);
    assert_eq!(color(&h), [words, words]);
}
