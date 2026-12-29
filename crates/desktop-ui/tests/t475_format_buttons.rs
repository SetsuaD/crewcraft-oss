//! T475: formatting the message being written, with buttons and keys. They write the same marks a person can type, around
//! what is selected or on its lines, and take them off again; what the reader then sees is asked of the same parser that
//! draws a message.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::ops::Range;

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::format_bar::{How, change};
use crewcraft_desktop_ui::text::{Format, formatted};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_server_core::render::render;
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];

/// `before` with `how` done to it; what is selected stands between `<` and `>`, a cursor is `|`.
#[track_caller]
fn check(how: How, before: &str, after: &str) {
    let (mut text, selected) = match before.find('|') {
        Some(at) => (before.replace('|', ""), at..at),
        None => (before.replace(['<', '>'], ""), before.find('<').unwrap()..before.find('>').unwrap() - 1),
    };
    let now = change(&mut text, selected, how);
    if now.is_empty() {
        text.insert(now.start, '|');
    } else {
        text.insert(now.end, '>');
        text.insert(now.start, '<');
    }
    assert_eq!(text, after, "{how:?} of {before:?}");
}

#[test]
fn words_get_their_marks_and_lose_them_again() {
    for (how, plain, marked) in [
        (How::Bold, "it is <done> now", "it is **<done>** now"),
        (How::Italic, "it is <done> now", "it is _<done>_ now"),
        (How::Struck, "<a b>", "~~<a b>~~"),
        (How::Code, "run <cargo test>", "run `<cargo test>`"),
        // A mark counts only next to words, and `_` only around whole ones.
        (How::Bold, "it<s>!", "it**<s>**!"),
        (How::Italic, "un<believ>able", "un*<believ>*able"),
        // Each line for itself, after what makes it an item.
        (How::Bold, "<- milk\n\n2. bread>", "- **<milk**\n\n2. **bread>**"),
        (How::Bold, "é <ü ß> €", "é **<ü ß>** €"),
        (How::Italic, "**<a>**", "**_<a>_**"),
        (How::Bold, "*<a>*", "***<a>***"),
    ] {
        check(how, plain, marked);
        check(how, marked, plain.replace("<- milk", "- <milk").as_str());
    }
    check(How::Bold, "it is< done >now", "it is **<done>** now");
    // Marks that were selected too, and the ones around more than what is selected.
    check(How::Bold, "a <**b**>", "a <b>");
    check(How::Bold, "a <_**b**_>", "a _<b>_");
    check(How::Bold, "a **b <c> d**", "a b <c> d");
    check(How::Italic, "*<a>* b", "<a> b");
    check(How::Italic, "**a *<b>***", "**a <b>**");
    // Some of it was bold: then all of it is.
    check(How::Bold, "<**a** b>", "**<a b>**");
    check(How::Bold, "**a <b** c> d", "**a <b c>** d");
    check(How::Bold, "a <b **c> d**", "a **<b c> d**");
    check(How::Bold, "<**a** and **b**>", "**<a and b>**");
    check(How::Bold, "**<a**\nb>", "**<a**\n**b>**");
    // Marks do not cross: what ends within other formatting gets its own there.
    check(How::Italic, "<a **b> c**", "_<a_ **_b>_ c**");
    check(How::Italic, "_<a_ **_b>_ c**", "<a **b> c**");
    check(How::Bold, "~~a <b~~ c>", "~~a **<b**~~ **c>**");
    check(How::Bold, "run <`it> now`", "run **<`it now`>**");
    check(How::Italic, "<a_file_name>", "_<a_file_name>_");
    check(How::Italic, "2 * 3 and <4> * 5", "2 * 3 and _<4>_ * 5");
}

#[test]
fn with_nothing_selected_the_marks_are_for_what_comes_next() {
    for (how, open, typed, past) in [
        (How::Bold, "a **|**", "a **b|**", "a **b**|"),
        (How::Italic, "a _|_", "a _b|_", "a _b_|"),
        (How::Struck, "a ~~|~~", "a ~~b|~~", "a ~~b~~|"),
        (How::Code, "a `|`", "a `b|`", "a `b`|"),
    ] {
        check(how, "a |", open);
        check(how, open, "a |");
        check(how, typed, past);
    }
    check(How::Italic, "un|", "un*|*");
    check(How::Italic, "un*|*", "un|");
    check(How::Italic, "un*b|*", "un*b*|");
    check(How::Italic, "**a |**", "**a _|_**");
    check(How::Bold, "|", "**|**");
}

#[test]
fn a_link_waits_for_its_address_or_its_words() {
    check(How::Link, "see <the plan>.", "see [the plan](<https://>).");
    check(How::Link, "see <https://example.org/a> ", "see [|](https://example.org/a) ");
    check(How::Link, "see |", "see [|](https://)");
}

#[test]
fn lines_become_a_list_or_a_quote_and_lines_again() {
    check(How::Bullets, "so\n<milk\n\n  bread>\nend", "so\n<- milk\n\n  - bread>\nend");
    check(How::Bullets, "<- milk\n\n  - bread>", "<milk\n\n  bread>");
    check(How::Numbers, "a<a\nb>b", "<1. aa\n2. bb>");
    check(How::Numbers, "<1. a\n2) b>", "<a\nb>");
    // One kind becomes the other, and lines that were none join in.
    check(How::Numbers, "<- a\nb\n* c>", "<1. a\n2. b\n3. c>");
    check(How::Bullets, "<1. a\n- b>", "<- a\n- b>");
    check(How::Quote, "<a\n\nb>", "<> a\n> \n> b>");
    for how in [How::Bullets, How::Numbers, How::Quote] {
        let mark = match how {
            How::Bullets => "- ",
            How::Numbers => "1. ",
            _ => "> ",
        };
        // The cursor stays at its words, also on a line that has none yet.
        for line in ["a\nmi|lk\nb", "|", "a\n|"] {
            let at = line.find('|').unwrap();
            let start = line[..at].rfind('\n').map_or(0, |end| end + 1);
            let mut text = line.replace('|', "");
            let plain = text.clone();
            assert_eq!(change(&mut text, at..at, how), at + mark.len()..at + mark.len(), "{how:?} {line:?}");
            assert_eq!(text, format!("{}{mark}{}", &plain[..start], &plain[start..]));
            assert_eq!(change(&mut text, at + mark.len()..at + mark.len(), how), at..at, "{how:?} {line:?}");
            assert_eq!(text, plain);
        }
    }
}

#[test]
fn whole_lines_become_a_block_of_code() {
    check(How::CodeBlock, "so\nlet <a\nb> c\nend", "so\n```\nlet <a\nb> c\n```\nend");
    check(How::CodeBlock, "so\n```\nlet <a\nb> c\n```\nend", "so\nlet <a\nb> c\nend");
    check(How::CodeBlock, "|", "```\n|\n```");
    check(How::CodeBlock, "```\n|\n```", "|");
    // From within one of its lines, and with the marks selected.
    check(How::CodeBlock, "```rust\na\nb|\nc\n```\nend", "a\nb|\nc\nend");
    check(How::CodeBlock, "<```\na\nb\n```>", "<a\nb>");
    check(How::CodeBlock, "```\na\n```\nb|", "```\na\n```\n```\nb|\n```");
}

/// The letters of `typed` a reader sees, each with its format.
fn letters(typed: &str) -> Vec<(char, Format)> {
    let read = formatted(&render(typed));
    let format = |at: usize| read.formats.iter().find(|(range, _)| range.contains(&at)).map(|(_, format)| *format).unwrap_or_default();
    read.text.char_indices().filter(|(_, c)| c.is_alphabetic()).map(|(at, c)| (c, format(at))).collect()
}

#[test]
fn italic_words_can_begin_or_end_with_bold_ones() {
    let bold = Format { bold: true, ..Format::default() };
    let italic = Format { italic: true, ..Format::default() };
    let both = Format { italic: true, ..bold };
    assert_eq!(letters("***a** b* c"), [('a', both), ('b', italic), ('c', Format::default())]);
    assert_eq!(letters("***a* b** c"), [('a', both), ('b', bold), ('c', Format::default())]);
    assert_eq!(letters("*a **b*** c"), [('a', italic), ('b', both), ('c', Format::default())]);
    assert_eq!(letters("***a*** b"), [('a', both), ('b', Format::default())]);
}

/// `format` apart from what `how` changes of it.
fn without(how: How, format: Format) -> Format {
    match how {
        How::Bold => Format { bold: false, ..format },
        How::Italic => Format { italic: false, ..format },
        _ => Format { struck: false, ..format },
    }
}

#[test]
fn a_reader_sees_what_was_chosen_wherever_it_was_chosen() {
    let mut tried = 0;
    for typed in [
        "ab cd",
        "a **b c** d",
        "- é f\n- _g_ h",
        "**a** b **c**",
        "~~a b~~ c",
        "a **b *c* d** e",
        "> a\n> b\n\nc",
        "a * b * c",
        "**a",
        "a_bc d",
        "a `b c` d",
        "a _b_ c *d e*",
    ] {
        let ends: Vec<usize> = typed.char_indices().map(|(at, _)| at).chain([typed.len()]).collect();
        for (from, start) in ends.iter().enumerate() {
            for end in &ends[from..] {
                for how in How::ALL {
                    let selected: Range<usize> = *start..*end;
                    let mut text = typed.to_owned();
                    let now = change(&mut text, selected.clone(), how);
                    // What is selected can be formatted again, and no word is lost.
                    assert!(text.get(now.clone()).is_some(), "{how:?} {typed:?} {selected:?}: {text:?} {now:?}");
                    let words = |text: &str| text.replace("https", "").chars().filter(|c| c.is_alphabetic()).collect::<String>();
                    assert_eq!(words(&text), words(typed), "{how:?} {typed:?} {selected:?}");
                    let has = |format: Format| match how {
                        How::Bold => format.bold,
                        How::Italic => format.italic,
                        How::Struck => format.struck,
                        How::Code => format.code,
                        _ => true,
                    };
                    if !matches!(how, How::Bold | How::Italic | How::Struck) || typed == "**a" || words(&typed[selected.clone()]).is_empty() {
                        continue;
                    }
                    let first = words(&typed[..selected.start]).chars().count();
                    let chosen = first..first + words(&typed[selected.clone()]).chars().count();
                    let all = letters(typed)[chosen.clone()].iter().all(|(_, format)| has(*format));
                    for (c, format) in &letters(&text)[chosen] {
                        assert_eq!(has(*format), !all, "{how:?} {typed:?} {selected:?}: {c} in {text:?}");
                    }
                    // Nothing else changes for anyone.
                    let rest = |typed: &str| letters(typed).into_iter().map(|(c, format)| (c, without(how, format))).collect::<Vec<_>>();
                    assert_eq!(rest(&text), rest(typed), "{how:?} {typed:?} {selected:?}: {text:?}");
                    tried += 1;
                }
            }
        }
    }
    assert!(tried > 500, "{tried}");
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

fn command(h: &mut Harness<'_, Window>, key: Key) {
    press(h, Modifiers::CTRL | Modifiers::COMMAND, key);
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

fn typed(h: &mut Harness<'_, Window>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

/// Tab to the control named `label` and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        press(h, Modifiers::NONE, Key::Tab);
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return press(h, Modifiers::NONE, Key::Enter);
        }
    }
    panic!("Tab did not reach {label:?}");
}

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    if size == PHONE {
        apply(&mut h, Update::PicksFiles);
    }
    apply(&mut h, Update::MarksOffered(true));
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into()] });
    let line = Line { cursor: 5, author: ME.into(), html: "<p>the plan</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    h.state_mut().open_notified(ROOM);
    settle(&mut h);
    h.state_mut().take_actions();
    h
}

fn composer<'h>(h: &'h Harness<'_, Window>) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(Role::MultilineTextInput, "Message")
}

fn post(text: &str) -> Command {
    Command::Post { room: ROOM.into(), text: text.into() }
}

#[test]
fn the_buttons_format_what_is_selected_and_give_the_box_back() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        assert!(h.query_by_label("Bold").is_none(), "{size:?}");
        activate(&mut h, "Format");
        for how in How::ALL {
            assert!(h.query_by_label(how.label()).is_some(), "{size:?} {how:?}");
        }
        composer(&h).focus();
        settle(&mut h);
        typed(&mut h, "it is done");
        press(&mut h, Modifiers::ALT | Modifiers::SHIFT | Modifiers::CTRL, Key::ArrowLeft);
        activate(&mut h, "Bold");
        assert!(composer(&h).is_focused(), "{size:?}");
        assert_eq!(composer(&h).value().as_deref(), Some("it is **done**"), "{size:?}");
        // The words are still selected, for the next thing to do with them.
        click(&mut h, "Strikethrough");
        assert_eq!(composer(&h).value().as_deref(), Some("it is **~~done~~**"), "{size:?}");
        typed(&mut h, "late");
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(asked(&mut h), [post("it is **~~late~~**")], "{size:?}");
        click(&mut h, "Format");
        assert!(h.query_by_label("Bold").is_none(), "{size:?}");
    }
}

#[test]
fn a_narrow_phone_keeps_one_row_and_brings_a_button_to_the_focus() {
    let mut h = chat([320.0, 640.0]);
    apply(&mut h, Update::PicksFiles);
    let row = h.get_by_label("Attach photo").rect().center().y;
    assert_eq!(h.get_by_label("Importance").rect().center().y, row);
    activate(&mut h, "Format");
    h.run();
    let shown = h.get_by_label("Format").rect();
    assert_eq!(shown.center().y, h.get_by_label("Attach photo").rect().center().y);
    assert!(shown.left() >= 0.0 && shown.right() <= 320.0, "{shown:?}");
    composer(&h).focus();
    settle(&mut h);
    assert!(h.get_by_label("Code block").rect().left() > 320.0);
    activate(&mut h, "Code block");
    assert_eq!(composer(&h).value().as_deref(), Some("```\n\n```"));
    assert!(h.get_by_label("Code block").rect().right() <= 320.0);
}

#[test]
fn the_keys_work_in_the_box_only_and_are_in_the_list() {
    let mut h = chat(DESKTOP);
    composer(&h).focus();
    settle(&mut h);
    typed(&mut h, "so ");
    command(&mut h, Key::B);
    typed(&mut h, "now");
    command(&mut h, Key::B);
    typed(&mut h, " or ");
    command(&mut h, Key::I);
    typed(&mut h, "never");
    command(&mut h, Key::I);
    typed(&mut h, " ");
    command(&mut h, Key::E);
    typed(&mut h, "x");
    let written = "so **now** or _never_ `x`";
    assert_eq!(composer(&h).value().as_deref(), Some(written));
    h.get_by_label("Format").focus();
    settle(&mut h);
    command(&mut h, Key::B);
    assert_eq!(composer(&h).value().as_deref(), Some(written));
    press(&mut h, Modifiers::NONE, Key::F1);
    for what in ["Bold in the message", "Italic in the message", "Code in the message"] {
        assert!(h.query_by_label(what).is_some(), "{what}");
    }
}

#[test]
fn an_edited_message_and_a_reply_can_be_formatted_too() {
    let mut h = chat(DESKTOP);
    click(&mut h, "Go to");
    h.get_by_label("Room, person or command").focus();
    settle(&mut h);
    typed(&mut h, "format a message");
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.query_by_label("Bold").is_some());
    click(&mut h, "the plan");
    click(&mut h, "Edit");
    composer(&h).focus();
    settle(&mut h);
    command(&mut h, Key::A);
    click(&mut h, "Quote");
    assert_eq!(composer(&h).value().as_deref(), Some("> the plan"));
    click(&mut h, "Format");
    assert!(h.query_by_label("Bold").is_none());
    click(&mut h, "Cancel editing");
    click(&mut h, "the plan");
    click(&mut h, "Reply");
    let reply = |h: &Harness<'_, Window>| h.get_by_role_and_label(Role::MultilineTextInput, "Reply in thread").value();
    h.get_by_role_and_label(Role::MultilineTextInput, "Reply in thread").focus();
    settle(&mut h);
    command(&mut h, Key::B);
    typed(&mut h, "yes");
    assert_eq!(reply(&h).as_deref(), Some("**yes**"));
}
