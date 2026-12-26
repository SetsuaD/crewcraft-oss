//! Leave out what a camera wrote about a photo or a video (task T432): the place, the time, the phone.
//!
//! Owns: finding those notes in a file and reading the file without them. The picture itself is never touched, so
//! nothing is encoded again; how a photo is turned is kept, or it would be shown on its side. Called by: the app, when it
//! uploads a file. Calls: nothing.
//!
//! What goes:
//! - JPEG: Exif, XMP and Photoshop (IPTC) segments, and everything after the picture (a second picture with notes of its
//!   own, or the video of a motion photo).
//! - PNG and WebP: Exif and XMP.
//! - HEIC, HEIF and AVIF: the Exif and XMP items, and a motion photo's video.
//! - MP4 and MOV: the notes (`udta`, `meta`, `uuid`) of the film and of its tracks.
//!
//! In the last two the bytes are blanked in place, because other parts of the file point at positions in it. Any other
//! file, and the part of a damaged file from where it stops making sense, is read as it is. So are raw photos, TIFF, and
//! the position a sports camera records along with a film as a track.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

/// The most blocks of one file that are looked at, so an odd file cannot keep the app busy. The rest is read as it is.
const MAX_BLOCKS: usize = 100_000;
/// The most of one block that is read into memory to look at.
const MAX_BLOCK: u64 = 16 << 20;
const JPEG_XMP: [&[u8]; 2] = [b"http://ns.adobe.com/xap/", b"http://ns.adobe.com/xmp/"];

/// `len` bytes at `from` are read as `new` and then `zeros` zero bytes.
struct Edit {
    from: u64,
    len: u64,
    new: Vec<u8>,
    zeros: u64,
}

enum Piece {
    Kept { from: u64, len: u64 },
    New(Vec<u8>),
    Zeros(u64),
}

impl Piece {
    fn len(&self) -> u64 {
        match self {
            Self::Kept { len, .. } | Self::Zeros(len) => *len,
            Self::New(bytes) => bytes.len() as u64,
        }
    }
}

/// A file without the camera's notes. Reading it gives [`WithoutNotes::size`] bytes.
pub struct WithoutNotes<F> {
    file: F,
    pieces: Vec<Piece>,
    /// Where reading is: in this piece, this far.
    piece: usize,
    offset: u64,
}

impl<F: Read + Seek> WithoutNotes<F> {
    /// Look through `file` for notes. Only the parts that say where they are get read, except that a JPEG is read whole.
    pub fn new(mut file: F) -> io::Result<Self> {
        let size = file.seek(SeekFrom::End(0))?;
        let start = read_at(&mut file, 0, 12.min(size))?;
        let mut edits = Vec::new();
        if start.starts_with(&[0xff, 0xd8, 0xff]) {
            jpeg(&mut file, size, &mut edits)?;
        } else if start.starts_with(b"\x89PNG\r\n\x1a\n") {
            png(&mut file, size, &mut edits)?;
        } else if start.starts_with(b"RIFF") && start.ends_with(b"WEBP") {
            webp(&mut file, size, &mut edits)?;
        } else if start.get(4..8).is_some_and(|kind| [*b"ftyp", *b"moov", *b"mdat", *b"wide", *b"free", *b"skip"].iter().any(|k| k == kind)) {
            boxes(&mut file, 0, size, Inside::File, &mut edits)?;
        }
        Ok(Self { file, pieces: pieces(edits, size), piece: 0, offset: 0 })
    }

    /// How many bytes reading gives.
    pub fn size(&self) -> u64 {
        self.pieces.iter().map(Piece::len).sum()
    }

    /// Read from the start again.
    pub fn rewind(&mut self) {
        (self.piece, self.offset) = (0, 0);
    }
}

impl<F: Read + Seek> Read for WithoutNotes<F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while let Some(piece) = self.pieces.get(self.piece) {
            let left = piece.len().saturating_sub(self.offset);
            if left == 0 {
                (self.piece, self.offset) = (self.piece + 1, 0);
                continue;
            }
            let want = out.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let Some(out) = out.get_mut(..want).filter(|out| !out.is_empty()) else {
                return Ok(0);
            };
            let read = match piece {
                Piece::Kept { from, .. } => {
                    self.file.seek(SeekFrom::Start(from + self.offset))?;
                    self.file.read(out)?
                }
                Piece::New(bytes) => {
                    bytes.iter().skip(usize::try_from(self.offset).unwrap_or(usize::MAX)).zip(out).map(|(from, to)| *to = *from).count()
                }
                Piece::Zeros(_) => {
                    out.fill(0);
                    want
                }
            };
            if read == 0 {
                // The file became shorter since it was looked at.
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.offset += read as u64;
            return Ok(read);
        }
        Ok(0)
    }
}

/// The file as pieces: what is kept, and what `edits` put in place of the rest.
fn pieces(mut edits: Vec<Edit>, size: u64) -> Vec<Piece> {
    edits.sort_by_key(|edit| edit.from);
    let mut pieces = Vec::with_capacity(2 * edits.len() + 1);
    let mut at = 0;
    for edit in edits {
        // Two notes that share bytes (only a damaged file has them): the first one stands.
        if edit.from < at || edit.from > size {
            continue;
        }
        pieces.push(Piece::Kept { from: at, len: edit.from - at });
        at = edit.from.saturating_add(edit.len).min(size);
        pieces.push(Piece::New(edit.new));
        // A damaged file can claim notes far longer than itself.
        pieces.push(Piece::Zeros(edit.zeros.min(at - edit.from)));
    }
    pieces.push(Piece::Kept { from: at, len: size - at });
    pieces
}

/// The `len` bytes at `at`, or as many as there are.
fn read_at<F: Read + Seek>(file: &mut F, at: u64, len: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.by_ref().take(len.min(MAX_BLOCK)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The number in the `len` bytes at `at`, highest byte first.
fn number(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(len)?)?;
    (len <= 8).then(|| bytes.iter().fold(0, |number, byte| number << 8 | u64::from(*byte)))
}

/// How the photo is turned, from its Exif notes, when it is turned at all.
fn turn(exif: &[u8]) -> Option<u8> {
    let tiff = if exif.starts_with(b"Exif\0") { exif.get(6..)? } else { exif };
    let little = tiff.starts_with(b"II");
    let number = |at: usize, len: usize| {
        let mut bytes = tiff.get(at..at.checked_add(len)?)?.to_vec();
        if little {
            bytes.reverse();
        }
        number(&bytes, 0, len)
    };
    let directory = usize::try_from(number(4, 4)?).ok()?;
    let entries = usize::try_from(number(directory, 2)?).ok()?;
    let entry = (0..entries).map(|entry| directory.saturating_add(2 + 12 * entry)).find(|at| number(*at, 2) == Some(0x0112))?;
    u8::try_from(number(entry.checked_add(8)?, 2)?).ok().filter(|turn| (2..=8).contains(turn))
}

/// Exif notes that say how the photo is turned and nothing else.
fn only_turn(turn: u8) -> Vec<u8> {
    // Big-endian, one directory right after the header, one entry: the turn, one 16-bit number.
    let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    exif.extend_from_slice(&[turn, 0, 0, 0, 0, 0, 0]);
    exif
}

fn jpeg<F: Read + Seek>(file: &mut F, size: u64, edits: &mut Vec<Edit>) -> io::Result<()> {
    let mut at = 2;
    for _ in 0..MAX_BLOCKS {
        let head = read_at(file, at, 4)?;
        let (Some(0xff), Some(marker)) = (head.first(), head.get(1)) else { return Ok(()) };
        match marker {
            0xff => at += 1,
            0x01 | 0xd0..=0xd7 => at += 2,
            // The end of the picture.
            0xd9 => {
                edits.push(Edit { from: at + 2, len: size.saturating_sub(at + 2), new: Vec::new(), zeros: 0 });
                return Ok(());
            }
            _ => {
                let Some(len) = number(&head, 2, 2).filter(|len| *len >= 2 && at + 2 + len <= size) else { return Ok(()) };
                let end = at + 2 + len;
                if matches!(marker, 0xe1 | 0xe2 | 0xed) {
                    let block = read_at(file, at + 4, len - 2)?;
                    let exif = block.starts_with(b"Exif\0");
                    // The list of the pictures after this one goes with them.
                    let pictures = *marker == 0xe2 && block.starts_with(b"MPF\0");
                    if *marker == 0xed || pictures || *marker == 0xe1 && (exif || JPEG_XMP.iter().any(|name| block.starts_with(name))) {
                        let mut new = Vec::new();
                        if let Some(turn) = exif.then(|| turn(&block)).flatten() {
                            new.extend_from_slice(b"\xff\xe1\0\x22Exif\0\0");
                            new.extend(only_turn(turn));
                        }
                        edits.push(Edit { from: at, len: end - at, new, zeros: 0 });
                    }
                }
                at = end;
                if *marker == 0xda {
                    let Some(next) = after_scan(file, end)? else { return Ok(()) };
                    at = next;
                }
            }
        }
    }
    Ok(())
}

/// Where the picture data that starts at `at` ends: the next marker that is not part of it.
fn after_scan<F: Read + Seek>(file: &mut F, mut at: u64) -> io::Result<Option<u64>> {
    file.seek(SeekFrom::Start(at))?;
    let mut data = BufReader::new(file);
    let mut marker = false;
    loop {
        let bytes = data.fill_buf()?;
        if bytes.is_empty() {
            return Ok(None);
        }
        for byte in bytes {
            if marker && !matches!(byte, 0 | 0xff | 0xd0..=0xd7) {
                return Ok(Some(at - 1));
            }
            marker = *byte == 0xff;
            at += 1;
        }
        let read = bytes.len();
        data.consume(read);
    }
}

fn png<F: Read + Seek>(file: &mut F, size: u64, edits: &mut Vec<Edit>) -> io::Result<()> {
    let mut at = 8;
    for _ in 0..MAX_BLOCKS {
        let head = read_at(file, at, 8)?;
        let (Some(len), Some(kind)) = (number(&head, 0, 4), head.get(4..8)) else { return Ok(()) };
        let end = at + 12 + len;
        if end > size {
            return Ok(());
        }
        let block = if matches!(kind, b"eXIf" | b"iTXt" | b"tEXt" | b"zTXt") { read_at(file, at + 8, len)? } else { Vec::new() };
        // Other texts stay: drawing programs keep the drawing itself in them.
        if kind == b"eXIf" || block.starts_with(b"XML:com.adobe.xmp\0") || block.starts_with(b"Raw profile type ") {
            let new = turn(&block).filter(|_| kind == b"eXIf").map(only_turn).map(|exif| {
                let mut chunk = b"eXIf".to_vec();
                chunk.extend(exif);
                let check = crc(&chunk);
                [&[0, 0, 0, 26], chunk.as_slice(), &check.to_be_bytes()].concat()
            });
            edits.push(Edit { from: at, len: end - at, new: new.unwrap_or_default(), zeros: 0 });
        }
        at = end;
    }
    Ok(())
}

/// PNG's check number of a chunk.
fn crc(bytes: &[u8]) -> u32 {
    !bytes
        .iter()
        .fold(u32::MAX, |crc, byte| (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 }))
}

fn webp<F: Read + Seek>(file: &mut F, size: u64, edits: &mut Vec<Edit>) -> io::Result<()> {
    let (mut at, mut removed, mut turned) = (12, 0, false);
    let mut flags = None;
    for _ in 0..MAX_BLOCKS {
        let head = read_at(file, at, 9)?;
        let (Some(kind), Some(len)) = (head.get(..4), head.get(4..8).and_then(|len| <[u8; 4]>::try_from(len).ok())) else { break };
        let len = u64::from(u32::from_le_bytes(len));
        let end = at + 8 + len + len % 2;
        if end > size {
            break;
        }
        if kind == b"VP8X" {
            flags = head.get(8).map(|flags| (at + 8, *flags));
        } else if kind == b"EXIF" || kind == b"XMP " {
            let mut new = Vec::new();
            if let Some(turn) = (kind == b"EXIF").then(|| read_at(file, at + 8, len)).transpose()?.as_deref().and_then(turn) {
                new.extend_from_slice(b"EXIF\x1a\0\0\0");
                new.extend(only_turn(turn));
                turned = true;
            }
            removed += (end - at).saturating_sub(new.len() as u64);
            edits.push(Edit { from: at, len: end - at, new, zeros: 0 });
        }
        at = end;
    }
    if removed == 0 {
        return Ok(());
    }
    // The file's own size, and which notes it says it has.
    if let Some(total) = read_at(file, 4, 4)?.try_into().ok().map(u32::from_le_bytes) {
        let total = total.saturating_sub(u32::try_from(removed).unwrap_or(u32::MAX));
        edits.push(Edit { from: 4, len: 4, new: total.to_le_bytes().to_vec(), zeros: 0 });
    }
    if let Some((at, flags)) = flags {
        edits.push(Edit { from: at, len: 1, new: vec![flags & !0x0c | if turned { 0x08 } else { 0 }], zeros: 0 });
    }
    Ok(())
}

/// Where a box of an MP4, MOV or HEIC file is.
#[derive(Clone, Copy, PartialEq)]
enum Inside {
    File,
    Film,
    Track,
}

fn boxes<F: Read + Seek>(file: &mut F, mut at: u64, end: u64, inside: Inside, edits: &mut Vec<Edit>) -> io::Result<()> {
    for _ in 0..MAX_BLOCKS {
        if at >= end {
            break;
        }
        let head = read_at(file, at, 16)?;
        let (Some(short), Some(kind)) = (number(&head, 0, 4), head.get(4..8)) else { return Ok(()) };
        let (header, len) = match short {
            0 => (8, end - at),
            1 => (16, number(&head, 8, 8).unwrap_or(0)),
            len => (8, len),
        };
        let Some(next) = at.checked_add(len).filter(|next| *next <= end && len >= header) else { return Ok(()) };
        let (content, len) = (at + header, len - header);
        let blank = match (inside, kind) {
            (Inside::File, b"moov") => {
                boxes(file, content, next, Inside::Film, edits)?;
                false
            }
            (Inside::Film, b"trak") => {
                boxes(file, content, next, Inside::Track, edits)?;
                false
            }
            (Inside::File, b"meta") => !items(file, content, len, edits)?,
            (_, b"udta" | b"meta" | b"uuid" | b"mpvd") => true,
            _ => false,
        };
        if blank {
            edits.push(Edit { from: at + 4, len: 4, new: b"free".to_vec(), zeros: 0 });
            edits.push(Edit { from: content, len, new: Vec::new(), zeros: len });
        }
        at = next;
    }
    Ok(())
}

/// Blank the notes among a HEIC photo's items. False if this is not a list of items.
fn items<F: Read + Seek>(file: &mut F, content: u64, len: u64, edits: &mut Vec<Edit>) -> io::Result<bool> {
    let meta = read_at(file, content, len)?;
    let list = |bytes: &[u8], mut at: usize| {
        let mut found = Vec::new();
        while let Some(len) = number(bytes, at, 4).and_then(|len| usize::try_from(len).ok()).filter(|len| *len >= 8) {
            let Some(end) = at.checked_add(len).filter(|end| *end <= bytes.len()) else { break };
            found.push((at + 8, end));
            at = end;
        }
        found
    };
    let children = list(&meta, 4);
    let child = |kind: &[u8]| children.iter().find(|(from, _)| meta.get(from - 4..*from) == Some(kind)).copied();
    let Some((names, names_end)) = child(b"iinf") else { return Ok(false) };
    let wide = usize::from(meta.get(names) != Some(&0)) * 2;
    let mut notes = Vec::new();
    for (at, _) in list(meta.get(..names_end).unwrap_or_default(), names + 6 + wide) {
        let id = if meta.get(at) == Some(&3) { 4 } else { 2 };
        let kind = meta.get(at + 6 + id..at + 10 + id);
        if matches!(kind, Some(b"Exif" | b"mime")) {
            notes.push((number(&meta, at + 4, id), kind == Some(b"Exif")));
        }
    }
    let Some((places, _)) = child(b"iloc") else { return Ok(true) };
    let inner = child(b"idat").map(|(at, _)| content + at as u64);
    // Reading stops where the list does.
    let _ = place_items(&meta, places, &notes, inner, edits);
    Ok(true)
}

/// Blank the parts of the file that `iloc`, the list of where items are, gives for `notes`.
fn place_items(meta: &[u8], places: usize, notes: &[(Option<u64>, bool)], inner: Option<u64>, edits: &mut Vec<Edit>) -> Option<()> {
    let mut at = places + 4;
    let mut next = |len: usize| {
        let value = number(meta, at, len);
        at += len;
        value
    };
    let version = *meta.get(places)?;
    let sizes = next(2)?;
    let size = |shift: u32| usize::try_from(sizes >> shift & 0xf).unwrap_or(0);
    let id_len = if version < 2 { 2 } else { 4 };
    if size(8) == 0 {
        return None;
    }
    for _ in 0..next(id_len)? {
        let id = next(id_len)?;
        let way = if version == 0 { 0 } else { next(2)? & 0xf };
        next(2)?;
        let base = next(size(4))?;
        let note = notes.iter().find(|(note, _)| *note == Some(id));
        for part in 0..next(2)? {
            if version > 0 {
                next(size(0))?;
            }
            let (from, len) = (next(size(12))?, next(size(8))?);
            let start = match way {
                0 => Some(0),
                1 => inner,
                _ => None,
            };
            let (Some((_, exif)), Some(start)) = (note, start) else { continue };
            // An empty list of notes, so that a reader finds nothing instead of damage.
            let new = if *exif && part == 0 && len >= 18 { b"\0\0\0\0MM\0\x2a\0\0\0\x08\0\0\0\0\0\0".to_vec() } else { Vec::new() };
            edits.push(Edit { from: start.checked_add(base)?.checked_add(from)?, len, zeros: len - new.len() as u64, new });
        }
    }
    Some(())
}
