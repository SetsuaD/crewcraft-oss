//! T438: which picked pictures are made JPEGs is told by their first bytes, not by their name. That Android makes the JPEG was
//! proven on an emulator.

use crewcraft_android::is_heic;

#[test]
fn only_a_heic_still_picture_is_one() {
    for (start, heic) in [
        (&b"\0\0\0\x24ftypheic"[..], true),
        (b"\0\0\0\x24ftypmif1", true),
        (b"\0\0\0\x24ftyphevc", false),
        (b"\0\0\0\x20ftypisom", false),
        (b"\0\0\0\x20ftypqt  ", false),
        (b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01", false),
        (b"\0\0\0\x24ftyphe", false),
        (b"", false),
    ] {
        assert_eq!(is_heic(start), heic, "{start:?}");
    }
}
