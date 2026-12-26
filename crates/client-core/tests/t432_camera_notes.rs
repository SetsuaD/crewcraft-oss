//! T432: a photo or a video is sent without what the camera wrote about it, and the picture in it is unchanged.
//! Every file here is built by the test from the format's own rules; `PLACE` stands for the camera's notes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{Cursor, Read};

use crewcraft_client_core::camera_notes::WithoutNotes;

const PLACE: &[u8] = b"44.9778N 93.2650W";
const PICTURE: &[u8] = b"the picture itself \xff\x00 with \xff\xd3 marks";

fn sent(file: &[u8]) -> Vec<u8> {
    let mut clean = WithoutNotes::new(Cursor::new(file)).unwrap();
    let mut out = Vec::new();
    clean.read_to_end(&mut out).unwrap();
    assert_eq!(out.len() as u64, clean.size());
    clean.rewind();
    let mut again = Vec::new();
    clean.by_ref().take(7).read_to_end(&mut again).unwrap();
    clean.read_to_end(&mut again).unwrap();
    assert!(again == out, "the file reads the same the second time");
    out
}

fn has(file: &[u8], what: &[u8]) -> bool {
    file.windows(what.len()).any(|part| part == what)
}

/// Exif notes with the photo's turn and a place, in either byte order.
fn exif(turn: u8, little: bool) -> Vec<u8> {
    let n = |value: u32, len: usize| {
        let mut bytes = value.to_be_bytes()[4 - len..].to_vec();
        if little {
            bytes.reverse();
        }
        bytes
    };
    let mut out = if little { b"II".to_vec() } else { b"MM".to_vec() };
    for (value, len) in [(42, 2), (8, 4), (2, 2), (0x010f, 2), (2, 2), (17, 4), (38, 4), (0x0112, 2), (3, 2), (1, 4)] {
        out.extend(n(value, len));
    }
    out.extend(n(u32::from(turn), 2));
    out.extend([0; 6]);
    out.extend(PLACE);
    out
}

fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    [&[0xff, marker], (data.len() as u16 + 2).to_be_bytes().as_slice(), data].concat()
}

fn jpeg(notes: &[Vec<u8>], after: &[u8]) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    out.extend(segment(0xe0, b"JFIF\0"));
    out.extend(notes.concat());
    out.extend(segment(0xe2, b"ICC_PROFILE\0colours"));
    out.extend(segment(0xda, b"scan"));
    out.extend(PICTURE);
    out.extend(segment(0xc4, b"tables between scans"));
    out.extend(segment(0xda, b"scan"));
    out.extend(PICTURE);
    out.extend([0xff, 0xd9]);
    out.extend(after);
    out
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [(data.len() as u32).to_be_bytes().as_slice(), kind, data, b"crc."].concat()
}

fn riff(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [kind, (data.len() as u32).to_le_bytes().as_slice(), data, &[0][..data.len() % 2]].concat()
}

fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
    riff(b"RIFF", &[b"WEBP".to_vec(), chunks.concat()].concat())
}

fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [(data.len() as u32 + 8).to_be_bytes().as_slice(), kind, data].concat()
}

fn film() -> Vec<u8> {
    let track = atom(b"trak", &[atom(b"tkhd", b"track"), atom(b"meta", PLACE), atom(b"mdia", b"where the frames are")].concat());
    let notes = [atom(b"udta", &atom(b"\xa9xyz", PLACE)), atom(b"meta", PLACE), atom(b"uuid", PLACE)].concat();
    let big = [&[0, 0, 0, 1], b"uuid".as_slice(), &(16 + PLACE.len() as u64).to_be_bytes(), PLACE].concat();
    [atom(b"ftyp", b"mp42"), atom(b"moov", &[atom(b"mvhd", b"film"), notes, track].concat()), big, atom(b"mdat", PICTURE)].concat()
}

/// A HEIC photo: item 1 is the picture, item 2 its Exif notes and item 3 its XMP, which version 1 can keep next to the
/// list.
fn heic(version: u8) -> Vec<u8> {
    let name = |id: u8, kind: &[u8; 4]| atom(b"infe", &[&[2, 0, 0, 0, 0, id, 0, 0], kind.as_slice(), b"\0"].concat());
    let names = atom(b"iinf", &[vec![0, 0, 0, 0, 0, 3], name(1, b"hvc1"), name(2, b"Exif"), name(3, b"mime")].concat());
    let notes = [b"\0\0\0\0".to_vec(), exif(6, false)].concat();
    let (way, near, far) = if version == 0 { (0, b"".as_slice(), PLACE) } else { (1, PLACE, b"".as_slice()) };
    let build = |data: usize| {
        let xmp = if version == 0 { data + PICTURE.len() + notes.len() } else { 0 };
        let mut places = vec![version, 0, 0, 0, 0x44, 0x40, 0, 3];
        for (id, way, base, len) in [(1, 0, data, PICTURE.len()), (2, 0, data + PICTURE.len(), notes.len()), (3, way, xmp, PLACE.len())] {
            places.extend([0, id]);
            if version > 0 {
                places.extend([0, way]);
            }
            places.extend([0, 0]);
            places.extend((base as u32).to_be_bytes());
            places.extend([0, 1, 0, 0, 0, 0]);
            places.extend((len as u32).to_be_bytes());
        }
        let meta = atom(b"meta", &[vec![0; 4], atom(b"hdlr", b"pict"), names.clone(), atom(b"iloc", &places), atom(b"idat", near)].concat());
        [atom(b"ftyp", b"heic"), meta].concat()
    };
    let head = build(0).len();
    [build(head + 8), atom(b"mdat", &[PICTURE, &notes, far].concat()), atom(b"mpvd", PLACE)].concat()
}

#[test]
fn a_jpeg_keeps_its_picture_and_its_turn_only() {
    for little in [false, true] {
        let camera = segment(0xe1, &[b"Exif\0\0".to_vec(), exif(6, little)].concat());
        let others = [
            segment(0xe1, &[b"http://ns.adobe.com/xap/1.0/\0", PLACE].concat()),
            segment(0xed, &[b"Photoshop 3.0\0", PLACE].concat()),
            segment(0xe2, &[b"MPF\0", PLACE].concat()),
        ];
        let kept = segment(0xe1, b"FLIR\0what a heat camera measured");
        let photo = jpeg(&[vec![camera], others.to_vec(), vec![kept.clone()]].concat(), &jpeg(&[], PLACE));
        let out = sent(&photo);
        assert!(has(&photo, PLACE) && !has(&out, PLACE));
        let turned = &[b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06".as_slice(), &[0; 6]].concat();
        assert!(out == jpeg(&[segment(0xe1, turned), kept], b""), "{out:?}");
    }
    let upright = segment(0xe1, &[b"Exif\0\0".to_vec(), exif(1, true)].concat());
    assert!(sent(&jpeg(&[upright], b"")) == jpeg(&[], b""));
}

#[test]
fn a_png_keeps_its_picture_and_the_drawing_in_it() {
    let start = b"\x89PNG\r\n\x1a\n".to_vec();
    let drawing = chunk(b"tEXt", b"mxfile\0the drawing");
    let notes =
        [chunk(b"iTXt", &[b"XML:com.adobe.xmp\0", PLACE].concat()), chunk(b"zTXt", &[b"Raw profile type exif\0", PLACE].concat()), drawing.clone()];
    let end = [chunk(b"IDAT", PICTURE), chunk(b"IEND", b"")].concat();
    let out = sent(&[start.clone(), notes.concat(), chunk(b"eXIf", &exif(1, false)), end.clone()].concat());
    assert!(out == [start.clone(), drawing, end.clone()].concat(), "{out:?}");

    let turned = sent(&[start.clone(), chunk(b"eXIf", &exif(8, true)), end.clone()].concat());
    let notes = &turned[start.len()..turned.len() - end.len()];
    assert!(turned.starts_with(&start) && turned.ends_with(&end) && has(notes, b"eXIf") && !has(notes, PLACE));
    // The check number comes from another program (zlib's crc32); a wrong one makes readers refuse the photo.
    assert!(notes.len() == 12 + 26 && notes.ends_with(&0x8658_3034_u32.to_be_bytes()));
}

#[test]
fn a_webp_keeps_its_picture_and_says_what_it_still_has() {
    let flags = |flags: u8| riff(b"VP8X", &[flags, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
    let (picture, xmp) = (riff(b"VP8 ", PICTURE), riff(b"XMP ", PLACE));
    let photo = |turn| webp(&[flags(0x1c), picture.clone(), riff(b"EXIF", &exif(turn, true)), xmp.clone()]);
    assert!(sent(&photo(1)) == webp(&[flags(0x10), picture.clone()]));
    let turned = sent(&photo(3));
    assert!(turned.starts_with(&webp(&[flags(0x18), picture.clone(), riff(b"EXIF", &[0; 26])])[..12 + 18 + picture.len() + 8]));
    assert!(!has(&turned, PLACE));
    assert_eq!(u32::from_le_bytes(turned[4..8].try_into().unwrap()) as usize, turned.len() - 8);
}

#[test]
fn a_film_and_a_heic_photo_keep_everything_where_it_was() {
    for file in [film(), heic(0), heic(1)] {
        let out = sent(&file);
        assert!(has(&file, PLACE) && !has(&out, PLACE), "{}", String::from_utf8_lossy(&out));
        assert_eq!(out.len(), file.len(), "other parts of the file point at positions in it");
        let picture = file.windows(PICTURE.len()).position(|part| part == PICTURE).unwrap();
        assert_eq!(&out[picture..picture + PICTURE.len()], PICTURE);
        for kept in [b"where the frames are".as_slice(), b"track", b"infe", b"iloc", b"hvc1"] {
            assert_eq!(has(&out, kept), has(&file, kept));
        }
    }
}

#[test]
fn any_other_file_is_sent_as_it_is() {
    for file in [b"".as_slice(), b"a", b"%PDF-1.7 Exif\0\0", &[0xff, 0xd8], b"RIFF\0\0\0\0WAVEEXIF\x02\0\0\0ab", &[PLACE; 9000].concat()] {
        assert!(sent(file) == file);
    }
}

/// The hostile-input sweep: cut short anywhere, or with any byte changed, a file is still read to its end.
#[test]
fn a_damaged_file_is_still_sent() {
    let camera = segment(0xe1, &[b"Exif\0\0".to_vec(), exif(6, true)].concat());
    let png = [b"\x89PNG\r\n\x1a\n".to_vec(), chunk(b"eXIf", &exif(6, false)), chunk(b"IDAT", PICTURE)].concat();
    let webp = webp(&[riff(b"VP8X", &[0x0c; 10]), riff(b"EXIF", &exif(6, true)), riff(b"XMP ", PLACE)]);
    for file in [jpeg(&[camera], b"after"), png, webp, film(), heic(0), heic(1)] {
        for at in 0..file.len() {
            sent(&file[..at]);
            for byte in [0, 1, 0x7f, 0xff] {
                let mut damaged = file.clone();
                damaged[at] = byte;
                let len = sent(&damaged).len();
                assert!(len <= file.len() + 18, "byte {at} as {byte} makes {len} bytes of {}", file.len());
            }
        }
    }
}
