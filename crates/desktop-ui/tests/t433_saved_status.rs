//! T433: "Saved to ..." is news, not a problem: it shows as ordinary text, is spoken without moving focus, and is not
//! taken for a file that failed.
#![allow(clippy::unwrap_used)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

/// The colour of the drawn text `text`.
fn color(h: &Harness<'_, Window>, text: &str) -> egui::Color32 {
    fn find(shape: &egui::Shape, text: &str) -> Option<egui::Color32> {
        match shape {
            egui::Shape::Text(drawn) if drawn.galley.text() == text => Some(drawn.galley.job.sections[0].format.color),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
            _ => None,
        }
    }
    h.output().shapes.iter().find_map(|shape| find(&shape.shape, text)).unwrap()
}

#[test]
fn a_saved_file_is_news_and_a_failed_one_a_problem() {
    let mut h = Harness::builder()
        .with_size([390.0, 844.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let say = |h: &mut Harness<'static, Window>, update| {
        h.state_mut().apply(update);
        h.run();
    };
    say(&mut h, Update::PicksFiles);
    say(&mut h, Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.get_by_label("general").click();
    h.run();
    h.get_by_label("Message").focus();
    h.run();
    say(&mut h, Update::Adding { room: "general".to_owned(), files: 1 });
    let adding = h.get_by_label("Send").accesskit_node().is_disabled();
    assert!(adding, "Send waits for the picked file");

    say(&mut h, Update::Failed("The file could not be saved.".to_owned()));
    let problem = color(&h, "The file could not be saved.");
    say(&mut h, Update::Adding { room: "general".to_owned(), files: 1 });
    say(&mut h, Update::Done("Saved to Downloads.".to_owned()));
    assert_ne!(color(&h, "Saved to Downloads."), problem);
    assert_eq!(h.get_by_label("Saved to Downloads.").accesskit_node().live(), Live::Polite);
    assert!(h.query_by_label("The file could not be saved.").is_none(), "the problem is over");
    assert!(h.get_by_label("Message").is_focused());
    assert!(h.get_by_label("Send").accesskit_node().is_disabled(), "the picked file is still on its way");
}
