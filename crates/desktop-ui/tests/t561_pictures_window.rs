//! T561 in the window: a picture is asked for once, when the person it is of is on the screen, and again when they gave another;
//! the person gives their own on their card, by its path on a computer and with the phone's picker on a phone.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::directory::{Card, DirectoryAnswer, DirectoryAsk, Entry};
use crewcraft_client_core::pictures::MAX_PICTURE;
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 800.0];

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::DirectoryOffered(true));
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".to_owned()] });
    directs(&mut h, &[]);
    h.state_mut().apply(Update::MembersOffered(true));
    h.state_mut().apply(Update::PicturesOffered(true));
    h.run();
    h.state_mut().take_actions();
    h
}

fn directs(h: &mut Harnessed, rooms: &[(&str, &str)]) {
    let labels: BTreeMap<String, String> = rooms.iter().map(|(room, person)| ((*room).to_owned(), (*person).to_owned())).collect();
    h.state_mut().apply(Update::Directs { offered: true, labels });
}

fn apply(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

/// What the window asks of the app about pictures.
fn asked(h: &mut Harnessed) -> Vec<Action> {
    let actions = h.state_mut().take_actions().into_iter();
    let of_pictures =
        |action: &Action| matches!(action, Action::PickPicture | Action::Room(Command::ShowPicture { .. } | Command::SetPicture { .. }));
    actions.filter(of_pictures).collect()
}

fn show(person: &str) -> Action {
    Action::Room(Command::ShowPicture { person: person.to_owned() })
}

fn list(people: &[(&str, u64)]) -> Update {
    Update::Pictures(people.iter().map(|(person, mark)| ((*person).to_owned(), *mark)).collect())
}

fn line(cursor: u64, author: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.into(), html: format!("<p>message {cursor}</p>"), edited: false })
}

/// A picture as another app gives it.
fn picture() -> Vec<u8> {
    let image = image::DynamicImage::new_rgb8(300, 200);
    let mut file = std::io::Cursor::new(Vec::new());
    image.write_to(&mut file, image::ImageFormat::Png).unwrap();
    let picture = crewcraft_desktop_ui::picture_file(&file.into_inner()).unwrap();
    assert!(picture.len() <= MAX_PICTURE);
    picture
}

/// How many pictures there are to draw, with the letters as one.
fn drawn(h: &Harnessed) -> usize {
    h.ctx.tex_manager().read().num_allocated()
}

fn read_own_card(h: &mut Harnessed) {
    press(h, "People");
    press(h, "Your card");
    let person = Entry { address: ME.to_owned(), details: Default::default() };
    let card = DirectoryAnswer::Card(Box::new(Card { person, ..Card::default() }));
    apply(h, Update::Directory { ask: DirectoryAsk::Card { address: ME.to_owned() }, answer: Ok(Some(card)) });
    asked(h);
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

fn has_focus(h: &Harnessed, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).accesskit_node().is_focused()
}

#[test]
fn a_picture_on_the_screen_is_asked_for_once_and_again_when_it_is_another_one() {
    let mut h = window(WIDE);
    apply(&mut h, list(&[(BO, 1), (ME, 1), ("dee@example.org", 1)]));
    assert_eq!(asked(&mut h), [], "nobody is on the screen");
    let before = drawn(&h);
    apply(&mut h, Update::Snapshot { room: "general".into(), shown: vec![line(1, BO), line(2, CY), line(3, BO), line(4, ME)] });
    assert_eq!(asked(&mut h), [show(BO)], "Cy has none, and nobody's own messages say who wrote them");
    apply(&mut h, Update::Picture { person: BO.to_owned(), bytes: picture() });
    assert_eq!(drawn(&h), before + 1);
    // The same again, as after a lost connection.
    apply(&mut h, Update::PicturesOffered(true));
    apply(&mut h, list(&[(BO, 1), (ME, 1)]));
    assert_eq!((asked(&mut h), drawn(&h)), (vec![], before + 1));

    apply(&mut h, list(&[(BO, 2), (ME, 1)]));
    assert_eq!(asked(&mut h), [show(BO)]);
    apply(&mut h, Update::Picture { person: BO.to_owned(), bytes: b"no image".to_vec() });
    h.run();
    assert_eq!((asked(&mut h), drawn(&h)), (vec![], before), "their letters stand there");
    // It could not be read: once the app is connected again it is worth another try.
    apply(&mut h, Update::PicturesOffered(true));
    assert_eq!(asked(&mut h), [show(BO)]);
    apply(&mut h, Update::PicturesOffered(false));
    h.run();
    assert_eq!(asked(&mut h), []);
}

#[test]
fn members_and_the_directory_show_pictures_too() {
    let mut h = window(WIDE);
    apply(&mut h, list(&[(BO, 1), (CY, 1)]));
    h.get_by_role_and_label(Role::Button, "general").click();
    h.run();
    press(&mut h, "Members");
    let people = vec![(ME.to_owned(), MemberRole::Member), (BO.to_owned(), MemberRole::Member)];
    let members = Members { people, more: false, mine: MemberRole::Member, changes: Changes::Any };
    apply(&mut h, Update::Members { room: "general".into(), members });
    assert_eq!(asked(&mut h), [show(BO)]);
    press(&mut h, "People");
    let people = vec![Entry { address: CY.to_owned(), details: Default::default() }];
    let found = DirectoryAnswer::Found { people, more: false };
    apply(&mut h, Update::Directory { ask: DirectoryAsk::Find { query: String::new() }, answer: Ok(Some(found)) });
    assert_eq!(asked(&mut h), [show(CY)]);
}

#[test]
fn the_person_gives_a_picture_by_its_path_and_takes_it_away_by_keyboard() {
    let mut h = window(WIDE);
    read_own_card(&mut h);
    assert!(h.query_by_label("Remove your picture").is_none());
    press(&mut h, "Add a picture");
    let path = "Path of the picture";
    assert!(h.get_by_label(path).accesskit_node().is_focused());
    h.get_by_label(path).type_text("ana.png");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.run();
    h.get_by_label_contains("full path");
    assert!(h.get_by_label(path).accesskit_node().is_focused() && asked(&mut h).is_empty());
    // Esc puts only the field away.
    h.key_press(Key::Escape);
    h.run();
    h.run();
    assert!(h.query_by_label(path).is_none() && has_focus(&h, "Add a picture"));

    press(&mut h, "Add a picture");
    let file = std::env::temp_dir().join("ana.png");
    h.get_by_label(path).type_text(file.to_str().unwrap());
    h.run();
    press(&mut h, "Use this picture");
    assert_eq!(asked(&mut h), [Action::Room(Command::SetPicture { path: Some(file) })]);
    h.run();
    assert!(has_focus(&h, "Add a picture"));
    press(&mut h, "Add a picture");
    assert!(h.query_by_label(path).is_none(), "one at a time");
    apply(&mut h, Update::PictureSet(Err("This is not a picture.".to_owned())));
    h.get_by_label("This is not a picture.");

    apply(&mut h, list(&[(ME, 1)]));
    assert_eq!(asked(&mut h), [show(ME)]);
    press(&mut h, "Remove your picture");
    assert_eq!(asked(&mut h), [Action::Room(Command::SetPicture { path: None })]);
    apply(&mut h, list(&[]));
    apply(&mut h, Update::PictureSet(Ok(())));
    h.get_by_label("Your picture is gone.");
    h.run();
    assert!(has_focus(&h, "Add a picture"));
}

#[test]
fn a_phone_shows_its_own_picker() {
    let mut h = window(PHONE);
    apply(&mut h, Update::PicksFiles);
    apply(&mut h, list(&[(ME, 1)]));
    read_own_card(&mut h);
    for button in ["Change your picture", "Remove your picture"] {
        assert!(h.get_by_role_and_label(Role::Button, button).rect().height() >= 44.0);
    }
    press(&mut h, "Change your picture");
    assert_eq!(asked(&mut h), [Action::PickPicture]);
    // The answer comes after the card was closed: it is said in the window.
    press(&mut h, "Done");
    apply(&mut h, Update::PictureSet(Ok(())));
    h.get_by_label("Your picture is saved.");
}
