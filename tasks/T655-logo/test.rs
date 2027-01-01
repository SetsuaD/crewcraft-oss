//! T655: the organization's logo: made from an image file, beside the name in the title bar and above the sign-in page, and set
//! or removed by an administrator.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::server_look::{LookAct, LookNow, MAX_LOGO, MAX_LOGO_HEIGHT, MAX_LOGO_WIDTH, is_logo, logo_size};
use crewcraft_desktop_ui::logo::logo_file;
use crewcraft_desktop_ui::{Action, FilesFor, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use image::{Rgba, RgbaImage};

type H = Harness<'static, Window>;

fn png(image: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A red disc on see-through green, twice as wide as high.
fn disc() -> Vec<u8> {
    let inside = |x: u32, y: u32| (x as f32 / 2.0 - 400.0).powi(2) + (y as f32 - 400.0).powi(2) < 380.0_f32.powi(2);
    png(&RgbaImage::from_fn(1600, 800, |x, y| if inside(x, y) { Rgba([250, 10, 10, 255]) } else { Rgba([0, 255, 0, 0]) }))
}

#[test]
fn a_logo_is_made_of_a_picture_of_any_size_and_keeps_its_shape_and_what_is_see_through() {
    let logo = logo_file(&disc()).unwrap();
    let (width, height) = logo_size(&logo).unwrap();
    assert!(is_logo(&logo) && width == 2 * height, "{width} by {height}");
    let pixels = image::load_from_memory(&logo).unwrap().into_rgba8();
    assert_eq!((pixels.get_pixel(0, 0)[3], pixels.get_pixel(width / 2, height / 2)[3]), (0, 255));
    let green = pixels.pixels().find(|pixel| pixel[3] > 30 && pixel[1] > pixel[0]);
    assert_eq!(green, None, "what is under the see-through part shows at the edge");

    // A small one is not enlarged, and one that is a large file is made smaller until it fits.
    assert_eq!(logo_size(&logo_file(&png(&RgbaImage::from_pixel(24, 20, Rgba([1, 2, 3, 255])))).unwrap()), Some((24, 20)));
    let mut last = 1_u32;
    let mut noise = || {
        last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (last >> 24) as u8
    };
    let busy = png(&RgbaImage::from_fn(MAX_LOGO_WIDTH, MAX_LOGO_HEIGHT, |_, _| Rgba([noise(), noise(), noise(), 255])));
    assert!(busy.len() > MAX_LOGO);
    assert!(is_logo(&logo_file(&busy).unwrap()));
    assert_eq!(logo_file(b"no picture"), None);
}

fn window(size: [f32; 2]) -> H {
    Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new())
}

fn place(h: &H, label: &str) -> egui::Rect {
    h.query_all_by_label(label).next().unwrap().rect()
}

#[test]
fn the_logo_stands_above_the_sign_in_page_and_before_the_name_in_the_title_bar() {
    let logo = logo_file(&disc()).unwrap();
    let mut h = window([1100.0, 700.0]);
    h.state_mut().set_title("Example Org");
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org:7443".into() });
    h.run();
    let name = "Sign in to Example Org";
    let without = place(&h, name).top();
    h.state_mut().set_logo(Some(&logo));
    h.run();
    assert!(place(&h, name).top() > without);

    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.run();
    let with = place(&h, "Example Org");
    // One that is not whole is not drawn, and the name stays.
    h.state_mut().set_logo(Some(&logo[..60]));
    h.run();
    assert!(!h.state().has_logo());
    let without = place(&h, "Example Org");
    assert!(with.left() > without.left() + 20.0);
    assert!((with.top() - without.top()).abs() < 4.0, "the bar stays as high as it was");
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

fn asked(h: &mut H) -> Vec<LookAct> {
    let commands = h.state_mut().take_actions().into_iter();
    commands.filter_map(|action| if let Action::Room(Command::Administer(AdminAct::Look(act))) = action { Some(act) } else { None }).collect()
}

fn told(h: &mut H, act: LookAct, logo: Option<Vec<u8>>) {
    let answer = Ok(Administered::Look(LookNow { logo, ..LookNow::default() }));
    h.state_mut().apply(Update::Administered { act: AdminAct::Look(act), answer });
    h.run();
    h.run();
}

fn focused(h: &H, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

#[test]
fn an_administrator_sees_the_logo_before_the_server_gets_it_and_can_remove_it() {
    let logo = logo_file(&disc()).unwrap();
    let mut h = window([390.0, 1200.0]);
    for update in [
        Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] },
        Update::AdministrationOffered(true),
        Update::LookOffered(true),
        Update::ChoosesFiles,
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    press(&mut h, "Account");
    press(&mut h, "Look of the app for everybody");
    h.state_mut().take_actions();
    told(&mut h, LookAct::Read, None);
    press(&mut h, "Choose a logo");
    assert!(matches!(&h.state_mut().take_actions()[..], [Action::ChooseFiles(FilesFor::Logo)]));
    h.state_mut().apply(Update::FilesChosen { wanted: FilesFor::Logo, files: vec!["/home/ana/disc.png".into()] });
    let actions = h.state_mut().take_actions();
    assert!(matches!(&actions[..], [Action::Room(Command::ReadLogo { path })] if path.ends_with("disc.png")));
    h.state_mut().apply(Update::LogoRead(Err("This is not a picture.".into())));
    h.run();
    h.run();
    assert!(h.query_by_label("This is not a picture.").is_some() && focused(&h, "Choose a logo"));

    h.state_mut().apply(Update::LogoRead(Ok(logo.clone())));
    h.run();
    h.run();
    assert!(h.query_by_label("Use this logo?").is_some() && focused(&h, "Cancel"));
    assert_eq!(asked(&mut h), [], "nobody has it yet");
    press(&mut h, "Use it");
    let add = LookAct::Logo(Some(logo.clone()));
    assert_eq!(asked(&mut h), std::slice::from_ref(&add));
    told(&mut h, add, Some(logo.clone()));
    assert!(h.query_by_label("Use this logo?").is_none() && focused(&h, "Choose another logo"));
    assert!(h.query_by_label_contains("The server has the logo.").is_some());

    press(&mut h, "Remove the logo");
    assert!(focused(&h, "Keep it"));
    key(&mut h, Key::Escape);
    assert_eq!(asked(&mut h), []);
    press(&mut h, "Remove the logo");
    press(&mut h, "Remove: the logo");
    assert_eq!(asked(&mut h), [LookAct::Logo(None)]);
    told(&mut h, LookAct::Logo(None), None);
    assert!(focused(&h, "Choose a logo") && h.query_by_label("Remove the logo").is_none());

    // Without a file chooser the path is typed.
    press(&mut h, "Choose a logo");
    h.state_mut().take_actions();
    h.state_mut().apply(Update::NoFileChooser(FilesFor::Logo));
    h.run();
    h.run();
    assert!(focused(&h, "Path of the picture"));
    h.event(egui::Event::Text("/home/ana/disc.png".to_owned()));
    h.run();
    press(&mut h, "Try it");
    assert!(matches!(&h.state_mut().take_actions()[..], [Action::Room(Command::ReadLogo { .. })]));
}
