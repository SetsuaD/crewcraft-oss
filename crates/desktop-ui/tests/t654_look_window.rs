//! T654: an administrator sets the look of the app for everybody in the window: what the server is asked, the theme that only
//! this window shows until it is given to the server, and where the focus is.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::server_look::{Colors, ListedTheme, LookAct, LookNow, LookSettings};
use crewcraft_desktop_ui::appearance::{Appearance, Choice};
use crewcraft_desktop_ui::{Action, FilesFor, Update, Window, fonts};
use crewcraft_theme::BUILTIN;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Color32, Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type H = Harness<'static, Window>;

const TITLE: &str = "Look of the app for everybody";

fn window(size: [f32; 2], chooser: bool) -> H {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let window = h.state_mut();
    window.offer_colors(Appearance::default(), Choice::default());
    window.apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    window.apply(Update::AdministrationOffered(true));
    window.apply(Update::LookOffered(true));
    if chooser {
        window.apply(Update::ChoosesFiles);
    }
    h.run();
    h.state_mut().take_actions();
    h
}

fn key(h: &mut H, key: Key) {
    h.key_press(key);
    h.run();
    h.run();
}

fn press(h: &mut H, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    key(h, Key::Enter);
}

fn choose(h: &mut H, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run();
    key(h, Key::Space);
}

fn asked(h: &mut H) -> Vec<LookAct> {
    let commands = h.state_mut().take_actions().into_iter();
    commands.filter_map(|action| if let Action::Room(Command::Administer(AdminAct::Look(act))) = action { Some(act) } else { None }).collect()
}

fn told(h: &mut H, act: LookAct, answer: Result<LookNow, &str>) {
    let answer = answer.map(Administered::Look).map_err(str::to_owned);
    h.state_mut().apply(Update::Administered { act: AdminAct::Look(act), answer });
    h.run();
    h.run();
}

fn focused(h: &H, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

fn open(h: &mut H) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.event(egui::Event::Text("Set the look".to_owned()));
    h.run();
    key(h, Key::Enter);
}

fn night(groups: &[&str]) -> ListedTheme {
    let groups = groups.iter().map(|group| (*group).to_owned()).collect();
    ListedTheme { id: "example-night".into(), name: "Night".into(), version: "1.0.0".into(), groups }
}

fn now(settings: LookSettings, themes: Vec<ListedTheme>) -> LookNow {
    LookNow { settings, themes, groups: vec!["kitchen".into(), "night-shift".into()], logo: None }
}

/// A theme with a ground of its own, so that one sees whether the window has it.
const GROUND: Color32 = Color32::from_rgb(0xfe, 0xfe, 0xf0);

fn file() -> Vec<u8> {
    let text = BUILTIN[0].1.replacen("id = \"crewcraft\"", "id = \"example-night\"", 1);
    let name = text.lines().find(|line| line.starts_with("name")).unwrap().to_owned();
    let ground = text.lines().find(|line| line.starts_with("bg-pane")).unwrap().to_owned();
    text.replacen(&name, "name = \"Night\"", 1).replacen(&ground, "bg-pane = \"#fefef0\"", 1).into_bytes()
}

fn has_ground(h: &H) -> bool {
    [egui::Theme::Light, egui::Theme::Dark].iter().any(|theme| h.ctx.style_of(*theme).visuals.panel_fill == GROUND)
}

#[test]
fn what_is_chosen_goes_to_the_server_and_what_it_says_is_shown() {
    let mut h = window([1100.0, 900.0], true);
    open(&mut h);
    assert_eq!(asked(&mut h), [LookAct::Read]);
    let before = LookSettings { colors: Colors::Dark, organization: Some("Example Org".into()), theme: None };
    told(&mut h, LookAct::Read, Ok(now(before, vec![night(&["night-shift"])])));
    let name = "Name of the organization, in the title bar (optional)";
    assert!(focused(&h, name));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, name).accesskit_node().value().as_deref(), Some("Example Org"));
    h.get_by_label("Night 1.0.0, for night-shift");

    choose(&mut h, Role::RadioButton, "Night");
    h.get_by_label_contains("Only some groups may use this theme.");
    choose(&mut h, Role::RadioButton, "Light");
    press(&mut h, "Save");
    let set = LookSettings { colors: Colors::Light, organization: Some("Example Org".into()), theme: Some("example-night".into()) };
    assert_eq!(asked(&mut h), [LookAct::Set(set.clone())]);
    told(&mut h, LookAct::Set(set.clone()), Ok(now(set.clone(), vec![night(&["night-shift"])])));
    h.get_by_label_contains("Saved.");
    assert!(focused(&h, "Save"));

    press(&mut h, "Who may use it: Night");
    choose(&mut h, Role::CheckBox, "night-shift");
    press(&mut h, "Save");
    h.get_by_label_contains("Choose at least one group");
    assert_eq!(asked(&mut h), []);
    choose(&mut h, Role::CheckBox, "kitchen");
    press(&mut h, "Save");
    let whom = LookAct::For { theme: "example-night".into(), groups: vec!["kitchen".into()] };
    assert_eq!(asked(&mut h), std::slice::from_ref(&whom));
    told(&mut h, whom, Ok(now(set.clone(), vec![night(&["kitchen"])])));
    assert!(focused(&h, "Who may use it: Night"));

    press(&mut h, "Remove: Night");
    assert_eq!(asked(&mut h), [], "it is asked first");
    assert!(focused(&h, "Keep it"));
    press(&mut h, "Remove: Night");
    let remove = LookAct::Remove { theme: "example-night".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&remove));
    told(&mut h, remove, Ok(now(LookSettings { theme: None, ..set }, Vec::new())));
    assert!(h.query_by_label_contains("Night 1.0.0").is_none());
    press(&mut h, "Save");
    assert!(matches!(&asked(&mut h)[..], [LookAct::Set(settings)] if settings.theme.is_none()), "the theme that is gone is not chosen any more");
    key(&mut h, Key::Escape);
    assert!(h.query_by_label(TITLE).is_none());
}

#[test]
fn a_theme_is_seen_in_this_window_before_the_server_gets_it() {
    let mut h = window([1100.0, 900.0], true);
    open(&mut h);
    told(&mut h, LookAct::Read, Ok(now(LookSettings::default(), Vec::new())));
    h.state_mut().take_actions();
    press(&mut h, "Add a theme");
    assert!(matches!(&h.state_mut().take_actions()[..], [Action::ChooseFiles(FilesFor::Theme)]));
    let path = std::path::PathBuf::from("night.toml");
    h.state_mut().apply(Update::FilesChosen { wanted: FilesFor::Theme, files: vec![path.clone()] });
    assert!(matches!(&h.state_mut().take_actions()[..], [Action::Room(Command::ReadTheme { path: read })] if *read == path));
    h.state_mut().apply(Update::ThemeRead(Err("The file was not read.".into())));
    h.run();
    h.get_by_label("The file was not read.");

    let read = |h: &mut H| {
        h.state_mut().apply(Update::ThemeRead(Ok(file())));
        h.run();
        h.run();
    };
    read(&mut h);
    assert!(has_ground(&h) && focused(&h, "As this device is set"));
    key(&mut h, Key::Escape);
    assert!(!has_ground(&h) && focused(&h, "Add a theme"), "the window looks as before");
    assert_eq!(asked(&mut h), []);

    read(&mut h);
    choose(&mut h, Role::RadioButton, "Only the people of these groups");
    choose(&mut h, Role::CheckBox, "kitchen");
    press(&mut h, "Add it to the server");
    let add = LookAct::Add { file: file(), groups: vec!["kitchen".into()] };
    assert_eq!(asked(&mut h), std::slice::from_ref(&add));
    told(&mut h, add.clone(), Err("The server has as many themes as it takes."));
    assert!(has_ground(&h), "nothing is lost when it is refused");
    press(&mut h, "Add it to the server");
    assert_eq!(asked(&mut h), std::slice::from_ref(&add));
    told(&mut h, add, Ok(now(LookSettings::default(), vec![night(&["kitchen"])])));
    assert!(!has_ground(&h) && focused(&h, "Who may use it: Night"));
    // It has its groups when another version of it is tried.
    read(&mut h);
    h.get_by_label_contains("It takes the place of version 1.0.0");
    press(&mut h, "Replace it on the server");
    assert!(matches!(&asked(&mut h)[..], [LookAct::Add { groups, .. }] if groups == &["kitchen"]));

    // Whoever is signed out while trying one has the usual look.
    h.state_mut().apply(Update::SignedOut);
    h.run();
    h.run();
    assert!(!has_ground(&h));
}

#[test]
fn a_path_is_typed_without_a_chooser_and_nobody_else_is_offered_the_page() {
    let mut h = window([1100.0, 900.0], false);
    open(&mut h);
    told(&mut h, LookAct::Read, Ok(now(LookSettings::default(), Vec::new())));
    press(&mut h, "Add a theme");
    assert!(focused(&h, "Path of the theme file"));
    h.event(egui::Event::Text("/themes/night.toml".to_owned()));
    h.run();
    h.state_mut().take_actions();
    key(&mut h, Key::Enter);
    let read = h.state_mut().take_actions();
    assert!(matches!(&read[..], [Action::Room(Command::ReadTheme { path })] if path.ends_with("night.toml")));
    key(&mut h, Key::Escape);
    key(&mut h, Key::Escape);

    h.state_mut().apply(Update::AdministrationOffered(false));
    h.state_mut().apply(Update::LookOffered(true));
    h.run();
    h.state_mut().take_actions();
    open(&mut h);
    assert_eq!(asked(&mut h), []);

    let mut h = window([390.0, 800.0], false);
    h.get_by_role_and_label(Role::Button, "Account").click();
    h.run();
    h.get_by_role_and_label(Role::Button, TITLE);
}
