//! Reads what someone typed into words and how they are drawn: bold, italic, struck and code words, links, lists, quotes
//! and blocks of code (tasks T473, T474), and titles (T537). `text::formatted` gives it what a message's HTML was made
//! from; `rich_text` draws the result. Whatever is not one of these marks, or is never closed, stays as it was typed.
//! Calls nothing.
//!
//! - `**bold**`, `*italic*`, `_italic_`, `~~struck~~`: the marks stand next to the words, on one line; `_` only around
//!   whole words, so that `a_file_name` stays one.
//! - A backtick to the next one on the same line is code: nothing in it means anything else.
//! - `[words](https://example.org)`, and an `http` or `https` address by itself, is a link; so is a link to a room or a
//!   message of CrewCraft (T498).
//! - A line that starts with `- `, `* `, `1. ` or `1) ` is an item of a list, further in with two spaces for each
//!   step; lines that start with `> ` are a quote; lines between two lines of three backticks are a block of code.
//! - A line that starts with `# ` is a title, and one that starts with `#! ` the headline of an announcement.

use std::ops::Range;

use crewcraft_enroll::place_link::PlaceLink;
use crewcraft_enroll::share_link::ShareLink;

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
    /// An `http` or `https` address, in printable ASCII without spaces or quotes, a `crewcraft_enroll::place_link` or a
    /// `share_link`.
    pub address: String,
}

/// What some lines of a message are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Lines,
    Quote,
    Code,
    /// An item of a list, this many steps in.
    Item(usize),
    Title,
    /// The headline of an announcement.
    Announcement,
}

/// Lines of a message that are drawn as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    /// What stands before the words: a bullet, a number, the `>` of a quote, that it is an announcement.
    pub mark: Range<usize>,
    pub range: Range<usize>,
}

/// A message's words. The ranges are bytes of `text`, in order; those of one list never overlap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Formatted {
    pub text: String,
    pub formats: Vec<(Range<usize>, Format)>,
    pub links: Vec<Link>,
    pub blocks: Vec<Block>,
}

impl Formatted {
    /// `text` as it is.
    pub fn plain(text: String) -> Self {
        let whole = Block { kind: Kind::Lines, mark: 0..0, range: 0..text.len() };
        Self { text, blocks: vec![whole], ..Self::default() }
    }

    /// Add a remark of the app's own at the end.
    pub(crate) fn remark(&mut self, remark: &str) {
        match self.blocks.last_mut() {
            Some(last) if !matches!(last.kind, Kind::Code | Kind::Quote | Kind::Title | Kind::Announcement) => {
                self.text.push_str("  ");
                self.text.push_str(remark);
                last.range.end = self.text.len();
            }
            _ => self.block(Kind::Lines, "", |out| out.text.push_str(remark)),
        }
    }

    /// Whether the byte `at` is in code.
    pub(crate) fn is_code(&self, at: usize) -> bool {
        self.formats.iter().any(|(range, format)| format.code && range.contains(&at))
            || self.blocks.iter().any(|block| block.kind == Kind::Code && block.range.contains(&at))
    }

    fn block(&mut self, kind: Kind, mark: &str, fill: impl FnOnce(&mut Self)) {
        if !self.blocks.is_empty() {
            self.text.push('\n');
        }
        let start = self.text.len();
        self.text.push_str(mark);
        let words = self.text.len();
        fill(self);
        self.blocks.push(Block { kind, mark: start..words, range: words..self.text.len() });
    }

    fn push(&mut self, words: &str, format: Format) {
        let start = self.text.len();
        self.text.push_str(words);
        if format == Format::default() || words.is_empty() {
            return;
        }
        match self.formats.last_mut() {
            Some((range, before)) if range.end == start && *before == format => range.end = self.text.len(),
            _ => self.formats.push((start..self.text.len(), format)),
        }
    }
}

/// Read what someone typed.
pub fn read(typed: &str) -> Formatted {
    let lines: Vec<&str> = typed.trim().split('\n').collect();
    let mut out = Formatted::default();
    let mut at = 0;
    // The first of the lines that are nothing special and not in `out` yet.
    let mut plain = 0;
    while at < lines.len() {
        let from = at;
        let line = lines[at];
        let block = if is_fence(line)
            && let Some(code) = lines[at + 1..].iter().position(|line| line.trim() == FENCE)
        {
            at += code + 2;
            Some((Kind::Code, String::new(), lines[from + 1..at - 1].join("\n")))
        } else if quoted(line).is_some() {
            let quote: Vec<&str> = lines[at..].iter().map_while(|line| quoted(line)).collect();
            at += quote.len();
            Some((Kind::Quote, "> ".to_owned(), quote.join("\n")))
        } else {
            at += 1;
            title(line).or_else(|| item(line).map(|(steps, mark, words)| (Kind::Item(steps), mark, words.to_owned())))
        };
        if let Some((kind, mark, words)) = block {
            lines_as_typed(&mut out, &lines[plain..from]);
            plain = at;
            out.block(kind, &mark, |out| if kind == Kind::Code { out.text.push_str(&words) } else { inline(out, &words, Format::default()) });
        }
    }
    lines_as_typed(&mut out, &lines[plain..]);
    if out.blocks.is_empty() { Formatted::plain(String::new()) } else { out }
}

/// Lines that are nothing special. Empty ones next to a list, a quote or code only set it apart, which drawing does too.
fn lines_as_typed(out: &mut Formatted, lines: &[&str]) {
    let words = lines.join("\n");
    let words = words.trim_matches('\n');
    if !words.trim().is_empty() {
        out.block(Kind::Lines, "", |out| inline(out, words, Format::default()));
    }
}

pub(crate) const FENCE: &str = "```";
pub(crate) const TITLE: &str = "# ";
pub(crate) const ANNOUNCEMENT: &str = "#! ";

/// Whether a block of code starts after this line: three backticks, and at most the name of a language.
pub(crate) fn is_fence(line: &str) -> bool {
    line.trim().strip_prefix(FENCE).is_some_and(|language| !language.contains(['`', ' ']))
}

fn quoted(line: &str) -> Option<&str> {
    if line.trim_end() == ">" { Some("") } else { line.strip_prefix("> ") }
}

/// A line that is a title. An announcement says so in words, which previews and a screen reader have too.
fn title(line: &str) -> Option<(Kind, String, String)> {
    let (kind, mark) = title_mark(line)?;
    let words = line[mark..].trim();
    let says = if kind == Kind::Announcement { "Announcement: " } else { "" };
    (!words.is_empty()).then(|| (kind, says.to_owned(), words.to_owned()))
}

/// What kind of title `line` is marked as, and how many bytes the mark takes.
pub(crate) fn title_mark(line: &str) -> Option<(Kind, usize)> {
    [(Kind::Title, TITLE), (Kind::Announcement, ANNOUNCEMENT)]
        .into_iter()
        .find(|(_, mark)| line.starts_with(mark))
        .map(|(kind, mark)| (kind, mark.len()))
}

/// The steps in, the mark and the words of a line that is an item of a list.
fn item(line: &str) -> Option<(usize, String, &str)> {
    let mark = list_mark(line)?;
    let (steps, words) = ((mark.start / 2).min(4), &line[mark.end..]);
    let mark = &line[mark];
    let shown = if mark.starts_with(['-', '*']) { "\u{2022} " } else { mark };
    (!words.trim().is_empty()).then(|| (steps, shown.to_owned(), words))
}

/// Where the mark of an item stands in `line`, with the space after it.
pub(crate) fn list_mark(line: &str) -> Option<Range<usize>> {
    let start = line.len() - line.trim_start_matches(' ').len();
    let (mark, _) = line[start..].split_once(' ')?;
    let number = |mark: &str| (1..=3).contains(&mark.len()) && mark.bytes().all(|digit| digit.is_ascii_digit());
    let is_mark = matches!(mark, "-" | "*") || mark.strip_suffix(['.', ')']).is_some_and(number);
    is_mark.then(|| start..start + mark.len() + 1)
}

/// Add `typed`, whose marks are read, in `format`.
fn inline(out: &mut Formatted, typed: &str, format: Format) {
    let mut at = 0;
    // The first byte that is not in `out` yet.
    let mut plain = 0;
    while let Some(c) = typed[at..].chars().next() {
        let rest = &typed[at..];
        let before = typed[..at].chars().next_back();
        let used = match c {
            '`' => rest[1..].find(['`', '\n']).filter(|end| *end > 0 && rest[1 + end..].starts_with('`')).map(|end| {
                out.push(&typed[plain..at], format);
                out.push(&rest[1..=end], Format { code: true, ..format });
                end + 2
            }),
            '*' if rest.starts_with("**") && !italic_around_bold(rest) => {
                let bold = Format { bold: true, ..format };
                (bold != format).then(|| marked(rest, "**")).flatten().map(|end| {
                    out.push(&typed[plain..at], format);
                    inline(out, &rest[2..end], bold);
                    end + 2
                })
            }
            '~' if rest.starts_with("~~") => {
                let struck = Format { struck: true, ..format };
                (struck != format).then(|| marked(rest, "~~")).flatten().map(|end| {
                    out.push(&typed[plain..at], format);
                    inline(out, &rest[2..end], struck);
                    end + 2
                })
            }
            '*' | '_' => {
                let italic = Format { italic: true, ..format };
                let may = italic != format && (c == '*' || !before.is_some_and(char::is_alphanumeric));
                may.then(|| marked(rest, if c == '*' { "*" } else { "_" })).flatten().map(|end| {
                    out.push(&typed[plain..at], format);
                    inline(out, &rest[1..end], italic);
                    end + 1
                })
            }
            '[' => link(rest).map(|(words, address, end)| {
                out.push(&typed[plain..at], format);
                named_link(out, words, address, format);
                end
            }),
            'h' | 'H' | 'c' if !before.is_some_and(char::is_alphanumeric) => address_at(rest).map(|(written, address)| {
                out.push(&typed[plain..at], format);
                let start = out.text.len();
                out.push(written, format);
                out.links.push(Link { range: start..out.text.len(), address });
                written.len()
            }),
            _ => None,
        };
        match used {
            Some(used) => {
                at += used;
                plain = at;
            }
            // Two marks that open nothing are not two that might.
            None if rest.starts_with("**") || rest.starts_with("~~") => at += 2,
            None => at += c.len_utf8(),
        }
    }
    out.push(&typed[plain..], format);
}

/// Whether the first of three stars is for italic words that begin with bold ones, as in `***a** b*`.
fn italic_around_bold(rest: &str) -> bool {
    let bold = rest.starts_with("***").then(|| marked(rest, "**")).flatten();
    bold.is_some_and(|end| marked(&rest[2..end], "*").is_none()) && marked(rest, "*").is_some()
}

/// Where the words that `rest` marks with `mark` end: the mark, words that neither start nor end with a space, and the
/// mark again, on one line.
fn marked(rest: &str, mark: &str) -> Option<usize> {
    let words = &rest[mark.len()..];
    if words.starts_with(char::is_whitespace) {
        return None;
    }
    let line = words.split('\n').next().unwrap_or("");
    let mut from = 0;
    while let Some(end) = line[from..].find(mark).map(|end| from + end) {
        let (inside, after) = (&line[..end], &line[end + mark.len()..]);
        let ends = !inside.is_empty() && !inside.ends_with(char::is_whitespace);
        let alone = match mark {
            // One star is not half of two, but it can be the last of three: `*italic **and bold***` closes both.
            "*" => {
                let bold_ends = inside.ends_with("**") && !inside.ends_with("***") && inside.matches("**").count() % 2 == 0;
                !after.starts_with('*') && (!inside.ends_with('*') || bold_ends)
            }
            "_" => !after.starts_with(char::is_alphanumeric),
            // The last two of three, so that `**bold *and italic***` closes both.
            _ => !after.starts_with(mark.chars().next().unwrap_or('*')),
        };
        if ends && alone {
            return Some(mark.len() + end);
        }
        from = end + 1;
    }
    None
}

/// `[words](address)` at the start of `rest`: the words, the address, and where it ends.
fn link(rest: &str) -> Option<(&str, String, usize)> {
    let bracket = rest.find(']')?;
    let to = rest[bracket + 1..].strip_prefix('(')?;
    let end = to.find(')')?;
    Some((&rest[1..bracket], address_of(&to[..end])?, bracket + 2 + end + 1))
}

/// Add a link. Words that name one site and lead to another are followed by the address, so that nobody is sent
/// somewhere they did not read.
fn named_link(out: &mut Formatted, words: &str, address: String, format: Format) {
    let start = out.text.len();
    out.push(if words.trim().is_empty() { &address } else { words }, format);
    let range = start..out.text.len();
    out.links.push(Link { range, address: address.clone() });
    if site_named(words.trim()).is_some_and(|named| named != site(&address)) {
        out.push(" (", format);
        let start = out.text.len();
        out.push(&address, format);
        out.links.push(Link { range: start..out.text.len(), address });
        out.push(")", format);
    }
}

/// The address `rest` starts with, as it is written and as it is opened.
fn address_at(rest: &str) -> Option<(&str, String)> {
    let end = rest.find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(rest.len());
    let written = without_punctuation(&rest[..end]);
    address_of(written).map(|address| (written, address))
}

/// `written` as an address a link may lead to: a place in CrewCraft (T498), a document (T547), or a page.
fn address_of(written: &str) -> Option<String> {
    let place = PlaceLink::parse(written.trim()).ok().map(|place| place.to_string());
    place.or_else(|| ShareLink::parse(written.trim()).ok().map(|link| link.to_string())).or_else(|| web_address(written))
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
