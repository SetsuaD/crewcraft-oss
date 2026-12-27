//! A message's safe HTML, back to what a person typed for it (`source`) and from there to what others read
//! (`formatted`, task T473). Going through what was typed, the window decides what it draws: it knows more marks than the
//! server's HTML has, and messages from before show them too (T474). Previews, notifications and quotes take only the
//! words, from the same parser, so they always agree with the message. Calls `markup`.

pub use crate::markup::{Block, Format, Formatted, Kind, Link};

/// The text a person reads in `html`: without the marks of its formatting, `<br>` and the end of a paragraph or list item
/// turned into a new line, and the five XML entities plus numeric character references decoded. Anything malformed is
/// shown as written, so nothing a sender typed is silently dropped. Leading and trailing whitespace is trimmed.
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

/// Read a message's HTML.
pub fn formatted(html: &str) -> Formatted {
    crate::markup::read(&source(html))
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
                "s" | "del" | "strike" => out.push_str("~~"),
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
