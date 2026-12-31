//! T640: a GIF, animated WebP or animated PNG under a message plays, with a button that pauses it. It stops by itself after
//! half a minute, stays still where the device asks for less motion, and moves only while it is on the screen.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::appearance::Device;
use crewcraft_desktop_ui::{FileChip, Update, Window, fonts};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, Rgba, RgbaImage};

const ROOM: &str = "general";
const CLIP: [u8; 16] = [1; 16];
/// How long each frame of a test picture stays, and how much time one step of the window takes.
const WAIT_MS: u32 = 200;
const STEP: f32 = 0.05;
const COLORS: [[u8; 3]; 3] = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];

fn gif(width: u32, height: u32, frames: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = GifEncoder::new(&mut out);
    for [red, green, blue] in COLORS.into_iter().take(frames) {
        let picture = RgbaImage::from_pixel(width, height, Rgba([red, green, blue, 255]));
        encoder.encode_frame(Frame::from_parts(picture, 0, 0, Delay::from_numer_denom_ms(WAIT_MS, 1))).unwrap();
    }
    drop(encoder);
    out
}

fn chip(name: &str, bytes: &[u8]) -> FileChip {
    FileChip { file: CLIP, name: name.into(), size: bytes.len() as u64 }
}

fn line(cursor: u64, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: "bo@example.org".into(), html: html.into(), edited: false })
}

fn window(device: Device, name: &str, bytes: Vec<u8>) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_step_dt(STEP)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let ctx = h.ctx.clone();
    h.state_mut().set_device(&ctx, device);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "look")] });
    h.state_mut().apply(Update::Attachments { room: ROOM.into(), files: vec![(5, vec![chip(name, &bytes)])] });
    h.step();
    h.state_mut().apply(Update::Preview { file: CLIP, bytes });
    h.step();
    h.step();
    h
}

/// Let `seconds` pass, and say how many frames were put on the screen meanwhile.
fn watch(h: &mut Harness<'_, Window>, seconds: f32) -> usize {
    let before = h.state().picture_moves(&CLIP).map_or(0, |(frame, _)| frame);
    for _ in 0..(seconds / STEP) as usize {
        h.step();
    }
    h.state().picture_moves(&CLIP).map_or(0, |(frame, _)| frame) - before
}

fn frame(h: &Harness<'_, Window>) -> (usize, bool) {
    h.state().picture_moves(&CLIP).unwrap()
}

#[test]
fn each_frame_stays_as_long_as_the_file_says() {
    let mut h = window(Device::default(), "wave.gif", gif(40, 30, 3));
    let shown = watch(&mut h, 4.0);
    assert!((14..=20).contains(&shown), "{shown} frames of {WAIT_MS} ms in 4 seconds, which is more than one round of 3");
}

#[test]
fn it_is_paused_and_played_by_keyboard() {
    let mut h = window(Device::default(), "wave.gif", gif(40, 30, 3));
    h.get_by_label("Pause wave.gif").focus();
    h.step();
    h.key_press(Key::Enter);
    h.step();
    h.step();
    let (at, plays) = frame(&h);
    assert!(!plays);
    assert_eq!(watch(&mut h, 2.0), 0, "it stays where it was paused");
    assert_eq!(frame(&h), (at, false));
    assert!(h.get_by_label("Play wave.gif").is_focused(), "the button keeps the keyboard");
    h.key_press(Key::Enter);
    h.step();
    assert!(watch(&mut h, 1.0) > 0);
}

#[test]
fn it_stops_by_itself_and_plays_again_when_asked() {
    let mut h = window(Device::default(), "wave.gif", gif(40, 30, 3));
    watch(&mut h, 20.0);
    assert!(frame(&h).1, "still going");
    watch(&mut h, 20.0);
    let (at, plays) = frame(&h);
    assert!(!plays);
    h.get_by_label("Play wave.gif").focus();
    h.step();
    h.key_press(Key::Enter);
    h.step();
    watch(&mut h, 5.0);
    assert!(frame(&h).0 > at && frame(&h).1);
}

#[test]
fn less_motion_waits_for_play() {
    let mut h = window(Device { less_motion: true, ..Device::default() }, "wave.gif", gif(40, 30, 3));
    assert_eq!(watch(&mut h, 2.0), 0);
    h.get_by_label("Play wave.gif").focus();
    h.step();
    h.key_press(Key::Enter);
    h.step();
    assert!(watch(&mut h, 1.0) > 0);
}

#[test]
fn it_moves_only_on_the_screen() {
    let mut h = window(Device::default(), "wave.gif", gif(40, 30, 3));
    let below = (6..90).map(|cursor| line(cursor, "more")).collect::<Vec<_>>();
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: std::iter::once(line(5, "look")).chain(below).collect() });
    watch(&mut h, 1.0);
    assert_eq!(watch(&mut h, 2.0), 0, "it is far above");
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "look")] });
    assert!(watch(&mut h, 2.0) > 0 && frame(&h).1, "it goes on when it is seen again");
}

#[test]
fn what_does_not_move_has_no_button() {
    let mut huge = gif(1200, 900, 2);
    for (name, bytes) in [("one.gif", gif(40, 30, 1)), ("huge.gif", std::mem::take(&mut huge))] {
        let h = window(Device::default(), name, bytes);
        assert!(h.state().previewed(&CLIP), "{name} is shown");
        assert_eq!(h.state().picture_moves(&CLIP), None, "{name}");
        assert!(h.query_by_label(&format!("Pause {name}")).is_none());
    }
}

/// A file cut off in the middle plays what there is of it, and random damage never brings the window down.
#[test]
fn a_damaged_file_does_no_harm() {
    let whole = gif(40, 30, 3);
    for cut in (0..whole.len()).step_by(7) {
        let mut h = window(Device::default(), "cut.gif", whole[..cut].to_vec());
        watch(&mut h, 1.0);
    }
    for at in (0..whole.len()).step_by(11) {
        let mut damaged = whole.clone();
        damaged[at] ^= 0xff;
        let mut h = window(Device::default(), "damaged.gif", damaged);
        watch(&mut h, 1.0);
    }
}
