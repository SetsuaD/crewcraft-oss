//! While the window is minimized or behind another one eframe draws nothing and calls only `App::logic`: the app goes on
//! with what does not need the window. What the window does then is `crates/desktop-ui/tests/undrawn_window.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::time::{Duration, Instant};

use crewcraft::app::{DesktopApp, JOIN_TIMEOUT, join_from_link};
use crewcraft::second_start::{PATIENCE, Start, start};
use eframe::App;
use eframe::egui::{Context, RawInput, ViewportCommand, ViewportId};

const LINK: &str = "crewcraft://open?server=chat.example.org:7443&room=general&message=71";

fn frame_at(time: f64) -> RawInput {
    RawInput { time: Some(time), ..RawInput::default() }
}

#[test]
fn a_later_start_brings_back_a_window_that_is_not_drawn() {
    let dir = std::env::temp_dir().join(format!("crewcraft-undrawn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let Start::First(running) = start(&dir, None, Duration::from_millis(300)) else { panic!("the first start") };
    let context = Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::with_data_dir(&context, join_from_link(JOIN_TIMEOUT), Some(dir.clone()));
    app.listen(&context, &running);
    // Out of sight before the first frame, and after one.
    for drawn in [None, Some(1.0)] {
        if let Some(time) = drawn {
            let shown = context.run_ui(frame_at(time), |ui| {
                app.logic(ui.ctx(), &mut frame);
                app.ui(ui, &mut frame);
            });
            shown.drop_without_applying_deltas();
        }
        assert!(matches!(start(&dir, Some(LINK), PATIENCE), Start::HandedOver));
        // The app is woken when the link has reached it, a moment after the other start ends.
        let waits = Instant::now();
        let mut asked = Vec::new();
        while asked.is_empty() && waits.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
            let mut logic = context.run_logic(&frame_at(2.0), |context| app.logic(context, &mut frame));
            asked = logic.viewport_commands.remove(&ViewportId::ROOT).unwrap_or_default();
        }
        assert!(asked.contains(&ViewportCommand::Minimized(false)) && asked.contains(&ViewportCommand::Focus), "{drawn:?}: {asked:?}");
    }
    drop(app);
    let _ = fs::remove_dir_all(dir);
}
