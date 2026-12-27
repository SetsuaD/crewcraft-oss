//! What a person reads in a message's safe HTML: its words, how they are formatted and where its links go (task T473).
//! `rich_text` draws it; previews, notifications and quotes take only the words, from the same parser, so they always
//! agree with the message. Also the way back: what a person typed, for editing it. Calls nothing.

use std::ops::Range;

/// How some words of a message are formatted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Format {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub struck: bool,
}

/// Some words that lead to a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub range: Range<usize>,
    /// An `http` or `https` address, in printable ASCII without spaces or quotes.
    pub address: String,
}

/// A message's words. The ranges are bytes of `text`, in order and never overlapping among themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Formatted {
    pub text: String,
    pub formats: Vec<(Range<usize>, Format)>,
    pub links: Vec<Link>,
}

/// The text a person reads in `html`: tags removed, `<br>` and the end of a paragraph or list item turned into a new
/// line, and the five XML entities plus numeric character references decoded. Anything malformed is shown as written,
/// so nothing a sender typed is silently dropped. Leading and trailing whitespace is trimmed.
pub fn html_to_text(html: &str) -> String {
    formatted(html).text
}

/// One piece of a message's HTML.
enum Piece<'a> {
    Text(char),
    /// `<name ...>` or `</name>`; all that is between the brackets.
    Tag {
        name: String,
        closing: bool,
        inside: &'a str,
    },
    /// A `<` that no `>` follows, and all after it.
    Rest(&'a str),
}

struct Pieces<'a>(&'a str);

impl<'a> Iterator for Pieces<'a> {
    type Item = Piece<'a>;

    fn next(&mut self) -> Option<Piece<'a>> {
        let rest = self.0;
        let first = rest.chars().next()?;
        let (piece, used) = match first {
            '<' => match rest.find('>') {
                Some(end) => {
                    let inside = rest[1..end].trim();
                    let name = inside.trim_start_matches('/').split([' ', '/']).next().unwrap_or("").to_ascii_lowercase();
                    (Piece::Tag { name, closing: inside.starts_with('/'), inside }, end + 1)
                }
                None => (Piece::Rest(rest), rest.len()),
            },
            '&' => decode_entity(rest).map_or((Piece::Text('&'), 1), |(decoded, used)| (Piece::Text(decoded), used)),
            _ => (Piece::Text(first), first.len_utf8()),
        };
        self.0 = &rest[used..];
        Some(piece)
    }
}

/// Whether the tag ends a line.
fn ends_line(name: &str, closing: bool) -> bool {
    name == "br" || (closing && matches!(name, "p" | "li" | "div" | "blockquote" | "pre"))
}

/// The address in an `<a ...>` tag, decoded.
fn href(inside: &str) -> Option<String> {
    let value = inside.split_once("href=\"")?.1.split('"').next()?;
    Some(Pieces(value).filter_map(|piece| if let Piece::Text(c) = piece { Some(c) } else { None }).collect())
}

/// Read a message's HTML. An address written in its words is a link too, except in code.
pub fn formatted(html: &str) -> Formatted {
    let mut out = Formatted { text: String::with_capacity(html.len()), ..Formatted::default() };
    // How many of each are open: bold, italic, code, struck.
    let mut open = [0usize; 4];
    let mut run = (0, Format::default());
    let mut link: Option<(usize, String)> = None;
    for piece in Pieces(html) {
        match piece {
            Piece::Text(c) => out.text.push(c),
            Piece::Rest(rest) => out.text.push_str(rest),
            Piece::Tag { name, closing, .. } if ends_line(&name, closing) => out.text.push('\n'),
            Piece::Tag { name, closing, inside } => {
                let kind = match name.as_str() {
                    "strong" | "b" => 0,
                    "em" | "i" => 1,
                    "code" | "pre" => 2,
                    "s" | "del" | "strike" => 3,
                    "a" => {
                        close_link(&mut out, link.take());
                        link = (!closing).then(|| href(inside).and_then(|href| web_address(&href))).flatten().map(|to| (out.text.len(), to));
                        continue;
                    }
                    _ => continue,
                };
                open[kind] = if closing { open[kind].saturating_sub(1) } else { open[kind] + 1 };
                let now = Format { bold: open[0] > 0, italic: open[1] > 0, code: open[2] > 0, struck: open[3] > 0 };
                close_run(&mut out, run);
                run = (out.text.len(), now);
            }
        }
    }
    close_link(&mut out, link);
    close_run(&mut out, run);
    trim(&mut out);
    find_addresses(&mut out);
    out
}

fn close_run(out: &mut Formatted, (start, format): (usize, Format)) {
    if format != Format::default() && start < out.text.len() {
        out.formats.push((start..out.text.len(), format));
    }
}

/// End the link that began at a place in the text. Words that name one site and lead to another are followed by the
/// address, so that nobody is sent somewhere they did not read.
fn close_link(out: &mut Formatted, link: Option<(usize, String)>) {
    let Some((start, address)) = link else { return };
    let words = out.text[start..].trim();
    if words.is_empty() {
        // Nothing to click: the address itself stands there.
        out.text.push_str(&address);
        out.links.push(Link { range: start..out.text.len(), address });
        return;
    }
    let named = site_named(words);
    let range = start..out.text.len();
    if named.is_some_and(|named| named != site(&address)) {
        out.text.push_str(&format!(" ({address})"));
    }
    out.links.push(Link { range, address });
}

/// The site of an address: its host in small letters, without `www.`, a user name or a port.
fn site(address: &str) -> String {
    let after = address.split_once("://").map_or(address, |(_, after)| after);
    let authority = after.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    host.strip_prefix("www.").map_or(host.clone(), str::to_owned)
}

/// The site that `words` name, when they read like an address: `https://example.org/a`, `www.example.org`,
/// `example.org`.
fn site_named(words: &str) -> Option<String> {
    if words.contains(char::is_whitespace) {
        return None;
    }
    let site = site(words);
    let ending = site.rsplit_once('.').map_or("", |(_, ending)| ending);
    (words.contains("://") || (ending.chars().count() > 1 && ending.chars().all(char::is_alphabetic))).then_some(site)
}

/// `written` as an address that may be handed to a browser: `http` or `https`, with a site, everything but printable
/// ASCII and the characters programs treat specially percent-encoded.
fn web_address(written: &str) -> Option<String> {
    let written = written.trim();
    let (scheme, after) = written.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || after.is_empty() || after.starts_with(['/', '?', '#', '\\', ':', '@']) {
        return None;
    }
    let mut address = format!("{scheme}://");
    for byte in after.bytes() {
        if byte.is_ascii_graphic() && !b"\"'<>\\^`{|}".contains(&byte) {
            address.push(char::from(byte));
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(address)
}

fn trim(out: &mut Formatted) {
    let cut = out.text.len() - out.text.trim_start().len();
    let text = out.text.trim().to_owned();
    let moved = |range: &Range<usize>| range.start.saturating_sub(cut).min(text.len())..range.end.saturating_sub(cut).min(text.len());
    out.formats = out.formats.iter().map(|(range, format)| (moved(range), *format)).filter(|(range, _)| !range.is_empty()).collect();
    out.links = out.links.iter().map(|link| Link { range: moved(&link.range), ..link.clone() }).filter(|link| !link.range.is_empty()).collect();
    out.text = text;
}

/// Make links of the addresses written in the text, except in code and inside another link.
fn find_addresses(out: &mut Formatted) {
    let mut taken: Vec<Range<usize>> = out.links.iter().map(|link| link.range.clone()).collect();
    taken.extend(out.formats.iter().filter(|(_, format)| format.code).map(|(range, _)| range.clone()));
    let mut from = 0;
    while let Some(at) = out.text[from..].find("://").map(|at| from + at) {
        from = at + 3;
        let before = &out.text[..at];
        let letters = before.len() - before.trim_end_matches(|c: char| c.is_ascii_alphanumeric()).len();
        let start = at - letters;
        let next = taken.iter().map(|range| range.start).filter(|&start| start >= from).min().unwrap_or(out.text.len());
        let end =
            out.text[from..next].find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"')).map_or(next, |end| from + end);
        let end = start + without_punctuation(&out.text[start..end]).len();
        if taken.iter().any(|range| range.contains(&start)) || end <= from {
            continue;
        }
        if let Some(address) = web_address(&out.text[start..end]) {
            out.links.push(Link { range: start..end, address });
            from = end;
        }
    }
    out.links.sort_by_key(|link| link.range.start);
}

/// An address without the marks that belong to the sentence it stands in: `(see https://example.org/a).`
fn without_punctuation(written: &str) -> &str {
    let mut address = written;
    while let Some(last) = address.chars().next_back() {
        let opens = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '\u{2026}' | '\u{201d}' | '\u{2019}' | '\u{bb}' => None,
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => break,
        };
        // A bracket that was opened in the address belongs to it.
        if opens.is_some_and(|open| address.matches(open).count() >= address.matches(last).count()) {
            break;
        }
        address = &address[..address.len() - last.len_utf8()];
    }
    address
}

/// What the author typed to get `html`, so that editing a message keeps its formatting and its links.
pub fn source(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut link = None;
    for piece in Pieces(html) {
        match piece {
            Piece::Text(c) => out.push(c),
            Piece::Rest(rest) => out.push_str(rest),
            Piece::Tag { name, closing, .. } if ends_line(&name, closing) => out.push('\n'),
            Piece::Tag { name, closing, inside } => match name.as_str() {
                "strong" | "b" => out.push_str("**"),
                "em" | "i" => out.push('*'),
                "code" => out.push('`'),
                "a" if closing => {
                    if let Some(to) = link.take() {
                        out.push_str(&format!("]({to})"));
                    }
                }
                "a" => {
                    link = href(inside);
                    if link.is_some() {
                        out.push('[');
                    }
                }
                _ => {}
            },
        }
    }
    out.trim().to_owned()
}

/// The character an entity at the start of `s` stands for, and how many bytes it used.
fn decode_entity(s: &str) -> Option<(char, usize)> {
    let end = s.get(..12).unwrap_or(s).find(';')?;
    let body = &s[1..end];
    let decoded = match body {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" | "#39" => '\'',
        _ => {
            let number = body.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code).filter(|c| !c.is_control() || *c == '\n' || *c == '\t')?
        }
    };
    Some((decoded, end + 1))
}

#[cfg(test)]
mod tests {
    use super::html_to_text;

    #[test]
    fn strips_tags_and_decodes_entities() {
        assert_eq!(html_to_text("<p>Hello <b>crew</b> &amp; friends</p>"), "Hello crew & friends");
        assert_eq!(html_to_text("a<br>b<br/>c"), "a\nb\nc");
        assert_eq!(html_to_text("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(html_to_text("1 &lt; 2 &gt; 0 &quot;q&quot; &#39;s&#39; &#x41;&#66;"), "1 < 2 > 0 \"q\" 's' AB");
    }

    #[test]
    fn keeps_malformed_input_visible() {
        assert_eq!(html_to_text("a < b"), "a < b");
        assert_eq!(html_to_text("fish & chips"), "fish & chips");
        assert_eq!(html_to_text("&bogus;"), "&bogus;");
        assert_eq!(html_to_text("&#0;"), "&#0;");
    }
}
