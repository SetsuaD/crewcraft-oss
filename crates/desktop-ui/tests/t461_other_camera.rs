//! T461: the camera on the other side of a phone, in the bar of a call. The button is there while there is something to
//! change to, and says to what; the person sees themselves as in a mirror, and what is in front of them as it is.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, Command, PictureImage, SoundLink};
use egui::{Key, Shape, TextureId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// Whether the only picture is shown the other way round.
fn mirrored(h: &Harness<'static, Window>) -> bool {
    let pictures: Vec<_> = h
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Mesh(mesh) if mesh.texture_id != TextureId::default() => Some(mesh.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(pictures.len(), 1);
    let corners = &pictures[0].vertices;
    let left = corners.iter().min_by(|one, other| one.pos.x.total_cmp(&other.pos.x)).unwrap();
    left.uv.x > 0.5
}

#[test]
fn the_other_side_is_a_button_away() {
    let mut h = Harness::builder()
        .with_size([360.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let stage = CallStage::default();
    h.state_mut().set_call_stage(stage.clone(), true);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
    let call = stage.begin();
    call.put((None, CallPicture::Camera), PictureImage { width: 48, height: 64, rgba: [200, 90, 40, 255].repeat(48 * 64) });
    let told = |h: &mut Harness<'static, Window>, state: CallPicturesState| {
        h.state_mut().apply(Update::CallPictures(state));
        h.run_steps(4);
    };
    let on = CallPicturesState { camera_on: true, ..CallPicturesState::default() };
    told(&mut h, on.clone());
    assert!(h.query_by_label_contains("back camera").is_none(), "there is no other");
    assert!(mirrored(&h));

    told(&mut h, CallPicturesState { other_camera: true, ..on.clone() });
    let button = h.get_by_label("Use back camera");
    let place = button.rect();
    assert!(place.height() >= 44.0 && place.right() <= 360.0, "{place}");
    button.focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    let actions = h.state_mut().take_actions();
    assert!(actions.contains(&Action::Room(Command::CallOtherCamera)), "{actions:?}");

    told(&mut h, CallPicturesState { other_camera: true, camera_away: true, ..on });
    assert!(h.query_by_label("Use front camera").is_some() && !mirrored(&h));
    told(&mut h, CallPicturesState::default());
    assert!(h.query_by_label("Use front camera").is_none(), "the camera is off");
}
