//! T430: a phone stores a photo as its sensor saw it and notes in the file which way is up. The preview is turned that
//! way, and is as wide as any other preview afterwards.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::decode_preview;
use egui::Color32;

/// A photo, red on its stored left half and blue on its right, with the camera's note `turn` (1 to 8).
fn photo(width: u32, height: u32, turn: u8) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(width, height, |x, _| image::Rgb(if x < width / 2 { [220, 0, 0] } else { [0, 0, 220] }));
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    let mut file = out.into_inner();
    // The note is an Exif block behind the two bytes every JPEG starts with: one entry, tag 0x0112, one 16-bit number.
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    exif.extend([turn, 0, 0, 0, 0, 0, 0]);
    let length = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
    file.splice(2..2, [&[0xff, 0xe1][..], &length, &exif].concat());
    file
}

fn is_red(color: Color32) -> bool {
    color.r() > 150 && color.b() < 80
}

#[test]
fn a_photo_is_shown_the_way_it_was_taken() {
    // (the camera's note, whether the picture stands on its side, where the stored left half belongs)
    for (turn, on_its_side, red_at) in [
        (1, false, "left"),
        (2, false, "right"),
        (3, false, "right"),
        (4, false, "left"),
        (5, true, "top"),
        (6, true, "top"),
        (7, true, "bottom"),
        (8, true, "bottom"),
    ] {
        let shown = decode_preview(&photo(80, 48, turn)).unwrap();
        let (width, height) = (shown.width(), shown.height());
        assert_eq!(height > width, on_its_side, "note {turn}");
        let red = |x: usize, y: usize| is_red(shown[(x, y)]);
        let (left, right) = (red(4, height / 2), red(width - 5, height / 2));
        let (top, bottom) = (red(width / 2, 4), red(width / 2, height - 5));
        let expected = match red_at {
            "left" => left && !right,
            "right" => right && !left,
            "top" => top && !bottom,
            _ => bottom && !top,
        };
        assert!(expected, "note {turn}: left {left}, right {right}, top {top}, bottom {bottom}");
    }
}

#[test]
fn a_large_turned_photo_is_as_wide_as_any_other_preview() {
    let (flat, turned) = (decode_preview(&photo(1200, 900, 1)).unwrap(), decode_preview(&photo(1200, 900, 6)).unwrap());
    assert_eq!(flat.width(), turned.width());
    assert!(turned.height() > turned.width());
}

#[test]
fn a_note_that_makes_no_sense_leaves_the_photo_as_stored() {
    let shown = decode_preview(&photo(80, 48, 9)).unwrap();
    assert!(shown.width() > shown.height() && is_red(shown[(4, 24)]));
}
