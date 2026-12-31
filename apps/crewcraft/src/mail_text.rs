//! What an email says, as a message of a room (task T636).
//!
//! Owns: taking a mail apart into its text and its files, and putting the message together. Called by `service_mail`. Calls
//! the `mail-parser` crate for one header block or one encoded part at a time: how parts lie in each other is read here, so
//! that a mail made to be deep, or of very many parts, ends at a limit.

use mail_parser::decoders::base64::base64_decode;
use mail_parser::decoders::charsets::map::charset_decoder;
use mail_parser::decoders::html::html_to_text;
use mail_parser::decoders::quoted_printable::quoted_printable_decode;
use mail_parser::{HeaderName, Message, MessageParser, MimeHeaders};

use crewcraft_proto::request::MAX_POST_FILES;

/// The most characters of a message (the chat server's own limit), and how many of them are kept for the notes under it.
const MAX_CHARS: usize = 4000;
const NOTES: usize = 200;
/// The most of a header block that is read.
const MAX_HEAD: usize = 256 * 1024;
/// How many parts there may be, and so also how deep they may lie in each other.
const MAX_PARTS: usize = 200;
/// The most characters shown of a subject and of a sender's name.
const MAX_SUBJECT: usize = 200;
const MAX_SENDER: usize = 80;
/// The most bytes kept of a file's name: its end, so that it stays the kind of file it is.
const MAX_FILE_NAME: usize = 200;
/// The file with all of a mail that is too long for one message.
const WHOLE: &str = "mail.txt";

/// Who a mail says it is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sender {
    pub(crate) name: String,
    /// In lower case, with exactly one `@`.
    pub(crate) address: String,
}

/// A file that comes with a mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attached {
    pub(crate) name: String,
    pub(crate) bytes: Vec<u8>,
}

/// What is in a mail.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    text: String,
    files: Vec<Attached>,
    /// Files that are empty, or in parts past a limit.
    left: usize,
}

/// The one person `mail` says it is from. None when it names nobody, or several: a reader could be shown another one than
/// was looked at here.
pub(crate) fn sender(mail: &[u8]) -> Option<Sender> {
    let head = head_of(split(mail).0)?;
    let part = head.root_part();
    let mut from = part.headers.iter().filter(|header| header.name == HeaderName::From);
    let (Some(only), None) = (from.next(), from.next()) else { return None };
    let mut people = only.value.as_address()?.iter();
    let (Some(person), None) = (people.next(), people.next()) else { return None };
    let address = person.address()?.to_ascii_lowercase();
    let (local, host) = address.split_once('@')?;
    let is_part = |part: &str| !part.is_empty() && !part.contains(|c: char| c == '@' || c.is_whitespace() || c.is_control());
    if !is_part(local) || !is_part(host) {
        return None;
    }
    // Without its `@`: a name is no mention.
    let name = cut(&plain(person.name().unwrap_or_default()).replace('@', ""), MAX_SENDER).to_owned();
    Some(Sender { name, address })
}

/// What `mail` calls itself, the same when it is sent again.
pub(crate) fn id(mail: &[u8]) -> Option<String> {
    head_of(split(mail).0)?.message_id().map(str::to_owned)
}

/// The message for `mail` from `sender`, and its files. `with_files`: without them, it says that there is no room for them.
pub(crate) fn message(mail: &[u8], sender: &Sender, with_files: bool) -> (String, Vec<Attached>) {
    let mut found = Found::default();
    let mut parts = MAX_PARTS;
    walk(mail, &mut parts, &mut found);
    let subject = head_of(split(mail).0).and_then(|head| head.subject().map(plain)).unwrap_or_default();
    let subject = cut(&subject, MAX_SUBJECT).trim();
    let subject = match subject {
        "" => "(no subject)".to_owned(),
        // It would end the bold words early.
        starred if starred.contains('*') => starred.to_owned(),
        subject => format!("**{subject}**"),
    };
    let from = if sender.name.is_empty() { sender.address.clone() } else { format!("{} <{}>", sender.name, sender.address) };
    let head = cut(&format!("{subject}\nFrom {from}"), MAX_CHARS / 2).to_owned();

    let mut files: Vec<Attached> = Vec::new();
    let room = MAX_CHARS - NOTES - head.chars().count();
    let text = cut(&found.text, room).trim_end();
    let mut notes = Vec::new();
    if text.len() < found.text.len() {
        if with_files {
            files.push(Attached { name: WHOLE.to_owned(), bytes: found.text.clone().into_bytes() });
            notes.push(format!("This is the beginning. All of the text is in {WHOLE}."));
        } else {
            notes.push("This is the beginning. The rest was too long for a message.".to_owned());
        }
    }
    for file in found.files {
        if files.contains(&file) {
            continue;
        }
        if with_files && files.len() < MAX_POST_FILES { files.push(file) } else { found.left += 1 }
    }
    match found.left {
        0 => {}
        left => notes.push(format!("{left} attached {} not added.", if left == 1 { "file was" } else { "files were" })),
    }
    let mut message = head;
    for part in [text, &notes.join("\n")] {
        if !part.is_empty() {
            message.push_str("\n\n");
            message.push_str(part);
        }
    }
    (message, files)
}

/// The header block of `entity` and what comes after its empty line.
fn split(entity: &[u8]) -> (&[u8], &[u8]) {
    let mut at = 0;
    for line in entity.split_inclusive(|byte| *byte == b'\n') {
        at += line.len();
        if line.trim_ascii().is_empty() {
            return entity.split_at(at);
        }
    }
    (entity, &[])
}

/// The headers in `head`: the block alone, so nothing but headers is read of it.
fn head_of(head: &[u8]) -> Option<Message<'_>> {
    let parser = MessageParser::new().with_mime_headers().with_message_ids().header_text(HeaderName::Subject).header_address(HeaderName::From);
    parser.parse_headers(head.get(..MAX_HEAD).unwrap_or(head))
}

/// Add what is in `entity`, a mail or a part of one, to `found`.
fn walk(entity: &[u8], parts: &mut usize, found: &mut Found) {
    let Some(left) = parts.checked_sub(1) else {
        found.left += 1;
        return;
    };
    *parts = left;
    let (head, body) = split(entity);
    let head = head_of(head);
    let part = head.as_ref().map(Message::root_part);
    let kind = part.and_then(|part| part.content_type());
    let (class, sub) = kind.map_or(("text".to_owned(), "plain".to_owned()), |kind| {
        (kind.ctype().to_ascii_lowercase(), kind.subtype().unwrap_or_default().to_ascii_lowercase())
    });
    if class == "multipart"
        && let Some(boundary) = kind.and_then(|kind| kind.attribute("boundary")).filter(|boundary| !boundary.is_empty())
    {
        if sub != "alternative" {
            pieces(body, boundary, *parts).into_iter().for_each(|piece| walk(piece, parts, found));
            return;
        }
        // The same words in several forms, the plainest first: one of them, and what is attached to any.
        let mut said = false;
        for piece in pieces(body, boundary, *parts) {
            let mut one = Found::default();
            walk(piece, parts, &mut one);
            if !said && !one.text.is_empty() {
                say(&one.text, found);
                said = true;
            }
            found.files.append(&mut one.files);
            found.left += one.left;
        }
        return;
    }
    // Proof of who signed the mail, for a program that can check it.
    if sub.ends_with("pkcs7-signature") || sub == "pgp-signature" {
        return;
    }
    let bytes = decoded(body, part.and_then(|part| part.content_transfer_encoding()).unwrap_or_default());
    let name = part.and_then(|part| part.attachment_name());
    let apart = name.is_some() || part.and_then(|part| part.content_disposition()).is_some_and(|kind| kind.is_attachment());
    if class == "text" && (sub == "plain" || sub == "html") && !apart {
        let charset = kind.and_then(|kind| kind.attribute("charset")).and_then(|charset| charset_decoder(charset.as_bytes()));
        let text = charset.map_or_else(|| String::from_utf8_lossy(&bytes).into_owned(), |decode| decode(&bytes));
        say(&if sub == "html" { html_to_text(&with_lines(&text)) } else { text }, found);
    } else if bytes.is_empty() {
        found.left += 1;
    } else {
        found.files.push(Attached { name: file_name(name.unwrap_or_default(), &class, &sub), bytes });
    }
}

/// The parts between the lines of `boundary` in `body`, at most `most`. The last one may have no end.
fn pieces<'a>(body: &'a [u8], boundary: &str, most: usize) -> Vec<&'a [u8]> {
    let (mut pieces, mut start, mut at) = (Vec::new(), None, 0);
    for line in body.split_inclusive(|byte| *byte == b'\n') {
        let before = at;
        at += line.len();
        let Some(rest) = line.strip_prefix(b"--").and_then(|line| line.strip_prefix(boundary.as_bytes())) else { continue };
        let rest = rest.trim_ascii_end();
        if !rest.is_empty() && rest != b"--" {
            continue;
        }
        if let Some(start) = start.replace(at) {
            let piece = &body[start..before];
            // The line break in front of a boundary is the boundary's.
            let piece = piece.strip_suffix(b"\n").unwrap_or(piece);
            pieces.push(piece.strip_suffix(b"\r").unwrap_or(piece));
        }
        // One more than there may be, so that it is known that there are more.
        if rest == b"--" || pieces.len() > most {
            return pieces;
        }
    }
    pieces.extend(start.map(|start| &body[start..]));
    pieces
}

/// `body` as it was before `encoding`, or as it is when it is not in that encoding.
fn decoded(body: &[u8], encoding: &str) -> Vec<u8> {
    let decoded = match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => base64_decode(body),
        "quoted-printable" => quoted_printable_decode(body),
        _ => None,
    };
    decoded.unwrap_or_else(|| body.to_vec())
}

/// Add `text` to what the mail says, below what it says so far, with no more than one empty line in a row.
fn say(text: &str, found: &mut Found) {
    let mut empty = 0;
    for line in text.trim().lines() {
        let line: String = line.chars().map(|c| if c == '\u{a0}' || c == '\t' { ' ' } else { c }).filter(|c| !is_hidden(*c)).collect();
        let line = line.trim_end();
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty > 1 {
            continue;
        }
        if !found.text.is_empty() {
            found.text.push('\n');
        }
        found.text.push_str(line);
    }
}

/// `html` with a new line where a browser starts one, for what takes only `br` and `p` for that.
fn with_lines(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("</") {
        let (before, tag) = rest.split_at(at);
        out.push_str(before);
        let name: String = tag[2..].chars().take_while(char::is_ascii_alphanumeric).take(4).collect::<String>().to_ascii_lowercase();
        match name.as_str() {
            "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.push_str("<br>"),
            "td" | "th" => out.push(' '),
            _ => {}
        }
        out.push_str("</");
        rest = &tag[2..];
    }
    out + rest
}

/// A name a file can have, made of the one it was given, or one for its kind.
fn file_name(given: &str, class: &str, sub: &str) -> String {
    let name = plain(given).replace(['/', '\\'], "_");
    let mut start = name.len().saturating_sub(MAX_FILE_NAME);
    while !name.is_char_boundary(start) {
        start += 1;
    }
    let name = name[start..].trim();
    if !name.trim_matches('.').is_empty() {
        return name.to_owned();
    }
    let is_word = |word: &str| (1..=20).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_alphanumeric());
    match (class, sub) {
        ("message", _) => "mail.eml".to_owned(),
        ("text", "calendar") => "invitation.ics".to_owned(),
        _ if is_word(class) && is_word(sub) => format!("{class}.{sub}"),
        _ => "file".to_owned(),
    }
}

/// `text` on one line, without what cannot be seen.
fn plain(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !is_hidden(*c)).collect();
    text.trim().to_owned()
}

/// Whether `c` cannot be seen, or changes the order in which others are: a name could be read as another one.
fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The first `most` characters of `text`.
fn cut(text: &str, most: usize) -> &str {
    text.char_indices().nth(most).map_or(text, |(end, _)| &text[..end])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(mail: &str) -> (String, Vec<Attached>) {
        let mail = mail.replace('\n', "\r\n");
        message(mail.as_bytes(), &sender(mail.as_bytes()).unwrap(), true)
    }

    const FROM: &str = "From: Jo Fields <Jo@example.org>\n";

    #[test]
    fn a_plain_mail_is_its_subject_its_sender_and_its_words() {
        let (text, files) = read(&format!("{FROM}Subject: =?utf-8?q?Caf=C3=A9?=\n  opens\n\nHello\n\n\n\nthere\u{a0}!\n"));
        assert_eq!(text, "**Café opens**\nFrom Jo Fields <jo@example.org>\n\nHello\n\nthere !");
        assert!(files.is_empty());
        assert!(read(&format!("{FROM}\n")).0.starts_with("(no subject)\nFrom Jo"));
        assert!(read(&format!("{FROM}Subject: 2 ** 3\n\nx")).0.starts_with("2 ** 3\n"));
    }

    #[test]
    fn one_form_of_the_words_is_read_and_what_is_attached_is_a_file() {
        let mail = format!(
            "{FROM}Subject: Menu\nContent-Type: multipart/mixed; boundary=\"a b\"\n\nnot shown\n--a b\nContent-Type: multipart/alternative; \
             boundary=in\n\n--in\nContent-Type: text/plain; charset=iso-8859-1\nContent-Transfer-Encoding: quoted-printable\n\nSoup =\n\
             \u{e0} 4=80\n--in\nContent-Type: text/html\n\n<p>not this one</p>\n--in--\n--a b\nContent-Type: text/csv; name=\"../m\u{202e}enu.csv\"\n\
             Content-Transfer-Encoding: base64\n\nYSxi\nCg==\n--a b\nContent-Type: image/png\n\nPNG\n--a b\nContent-Type: message/rfc822\n\n{FROM}\n\
             forwarded\n--a b\nContent-Disposition: attachment; filename=empty\n\n\n--a b--\nnor this\n"
        );
        let (text, files) = read(&mail);
        assert!(text.contains("\n\nSoup ") && text.contains("4€"), "{text}");
        assert!(!text.contains("not") || text.ends_with("1 attached file was not added."), "{text}");
        assert!(!text.contains("this"), "{text}");
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, [".._menu.csv", "image.png", "mail.eml"]);
        assert_eq!((files[0].bytes.as_slice(), files[1].bytes.as_slice()), (b"a,b\n".as_slice(), b"PNG".as_slice()));
        assert!(files[2].bytes.ends_with(b"\r\nforwarded"));
    }

    #[test]
    fn a_mail_in_html_alone_keeps_its_lines() {
        let html = "<html><head><title>x</title></head><body><div>Disk &amp; tape</div><table><tr><td>A</td><td>1</td></tr><tr><td>B</td></tr></table></body>";
        let (text, _) = read(&format!("{FROM}Subject: s\nContent-Type: text/html; charset=utf-8\n\n{html}\n"));
        let lines: Vec<_> = text.lines().skip(3).map(str::trim).collect();
        assert_eq!(lines, ["Disk & tape", "A 1", "B"]);
    }

    #[test]
    fn a_long_mail_is_cut_and_goes_along_whole() {
        let long = "é".repeat(MAX_CHARS * 2);
        let mail = format!("{FROM}Subject: {}\n\n{long}\n", "s".repeat(MAX_CHARS));
        let (text, files) = read(&mail);
        assert!(text.chars().count() <= MAX_CHARS && text.contains(WHOLE));
        assert_eq!((files.len(), files[0].bytes.as_slice()), (1, long.as_bytes()));
        let (text, files) = message(mail.as_bytes(), &sender(mail.as_bytes()).unwrap(), false);
        assert!(!text.contains(WHOLE) && files.is_empty());
    }

    #[test]
    fn a_mail_from_nobody_or_from_two_is_from_nobody() {
        for from in [
            "",
            "From: \n",
            "From: Jo\n",
            "From: jo@example.org, bo@example.org\n",
            "From: jo@example.org\nFrom: bo@example.org\n",
            "From: <jo@@example.org>\n",
        ] {
            assert_eq!(sender(format!("{from}Subject: x\n\nFrom: bo@example.org\n").as_bytes()), None, "{from}");
        }
        let hidden = sender("From: \"@everyone\u{202e}\" <jo@example.org>\n\n".as_bytes()).unwrap();
        assert_eq!((hidden.name.as_str(), hidden.address.as_str()), ("everyone", "jo@example.org"));
    }

    /// Whatever is sent ends, within the message's length and the number of files.
    #[test]
    fn mails_that_are_made_to_do_harm_end_at_the_limits() {
        let part = "--b\nContent-Disposition: attachment; filename=f\n\nx";
        let many: String = (0..MAX_PARTS * 3).map(|n| format!("{part}{n}\n")).collect();
        let nested: String = (0..5000).map(|n| format!("Content-Type: multipart/mixed; boundary=b{n}\n\n--b{n}\n")).collect();
        let forwarded = "Content-Type: message/rfc822\n\n".repeat(50_000);
        for body in [
            format!("Content-Type: multipart/mixed; boundary=b\n\n{many}"),
            nested,
            forwarded,
            "Content-Type: multipart/mixed; boundary=\n\n--\n--\n".to_owned(),
            format!("Content-Type: text/html\n\n{}", "<div><!--</".repeat(50_000)),
            format!("Subject: {}\n\nx", "=?utf-8?b?".repeat(20_000)),
        ] {
            let (text, files) = read(&format!("{FROM}{body}"));
            assert!(text.chars().count() <= MAX_CHARS && files.len() <= MAX_POST_FILES);
        }
        let (text, files) = read(&format!("{FROM}Content-Type: multipart/mixed; boundary=b\n\n{many}"));
        assert_eq!(files.len(), MAX_POST_FILES);
        assert!(text.contains("attached files were not added"), "{text}");
    }

    /// Cut anywhere, or with any byte changed, a mail is still read.
    #[test]
    fn a_damaged_mail_is_read() {
        let mail = format!(
            "{FROM}Subject: =?utf-8?b?w6k=?=\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/html; charset=big5\n\n<p>a&amp;b</p>\n\
             --b\nContent-Type: a/b; name*=utf-8''%C3%A9\nContent-Transfer-Encoding: base64\n\nYSxi\n--b--\n"
        );
        let who = Sender { name: String::new(), address: "jo@example.org".to_owned() };
        for at in 0..mail.len() {
            message(&mail.as_bytes()[..at], &who, true);
            for byte in [0, b'\n', b'<', b'=', b'"', 0xff] {
                let mut bytes = mail.clone().into_bytes();
                bytes[at] = byte;
                let _ = (sender(&bytes), id(&bytes), message(&bytes, &who, true));
            }
        }
    }
}
