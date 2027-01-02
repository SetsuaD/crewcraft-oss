//! What a person reacts to a message with: one of the six with a name (task T341a), or any other emoji (task T643).
//!
//! Owns: the six with their emoji, what counts as one emoji, and how a reaction is written, the same way in requests,
//! pushes, pages and the server's journal: `u8 code` (1 to 6), or `0 | str emoji` for any other. A client or a server that
//! did not agree to `more::ANY_REACTION` is never sent the second form, and reads it as an error.

use crate::message::CodecError;
use crate::push::{REACTIONS, reaction_name};

/// The emoji of the six, by code: code `n` is `REACTION_EMOJI[n - 1]`.
pub const REACTION_EMOJI: [&str; 6] = ["\u{1F44D}", "\u{2764}\u{FE0F}", "\u{1F606}", "\u{1F62E}", "\u{1F622}", "\u{1F621}"];
/// The most bytes of an emoji: families, flags of regions and people of two skin tones stay below it.
pub const MAX_EMOJI: usize = 48;
/// The most different reactions one message has.
pub const MAX_KINDS: usize = 20;

/// One reaction. Made from a code without a look at it: `is_valid` says whether it is one of the six.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reaction {
    /// By its code, 1 to 6 (`push::REACTIONS`).
    Named(u8),
    /// Any other emoji.
    Emoji(Emoji),
}

/// One emoji that is none of the six: only `Reaction::of_emoji` makes it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Emoji {
    /// Filled up with zeros.
    text: [u8; MAX_EMOJI],
}

impl Emoji {
    pub fn as_str(&self) -> &str {
        let end = self.text.iter().position(|byte| *byte == 0).unwrap_or(MAX_EMOJI);
        std::str::from_utf8(&self.text[..end]).unwrap_or_default()
    }
}

impl std::fmt::Debug for Emoji {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl From<u8> for Reaction {
    fn from(code: u8) -> Self {
        Self::Named(code)
    }
}

impl Reaction {
    /// The reaction with this emoji: one of the six if it is theirs. `None` if `text` is not exactly one emoji.
    pub fn of_emoji(text: &str) -> Option<Self> {
        let plain = |text: &str| text.replace('\u{FE0F}', "");
        if let Some((code, _)) = (1..).zip(REACTION_EMOJI).find(|(_, emoji)| plain(emoji) == plain(text)) {
            return Some(Self::Named(code));
        }
        if text.len() > MAX_EMOJI || !is_emoji(text) {
            return None;
        }
        let mut emoji = [0; MAX_EMOJI];
        emoji[..text.len()].copy_from_slice(text.as_bytes());
        Some(Self::Emoji(Emoji { text: emoji }))
    }

    /// As a person writes it: the name of one of the six, in any case, or an emoji.
    pub fn of_words(text: &str) -> Option<Self> {
        let text = text.trim();
        let named = (1..).zip(REACTIONS).find(|(_, name)| name.eq_ignore_ascii_case(text));
        named.map(|(code, _)| Self::Named(code)).or_else(|| Self::of_emoji(text))
    }

    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Emoji(_)) || self.name().is_some()
    }

    /// The name of one of the six.
    pub fn name(&self) -> Option<&'static str> {
        match self {
            Self::Named(code) => reaction_name(*code),
            Self::Emoji(_) => None,
        }
    }

    pub fn emoji(&self) -> &str {
        match self {
            Self::Named(code) => usize::from(*code).checked_sub(1).and_then(|at| REACTION_EMOJI.get(at)).copied().unwrap_or_default(),
            Self::Emoji(emoji) => emoji.as_str(),
        }
    }

    /// The name of one of the six, else the emoji: what a text interface shows.
    pub fn words(&self) -> &str {
        self.name().unwrap_or_else(|| self.emoji())
    }

    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        match self {
            Self::Named(code) if self.is_valid() => out.push(*code),
            Self::Named(code) => return Err(CodecError::BadKind(*code)),
            Self::Emoji(emoji) => {
                let text = emoji.as_str().as_bytes();
                out.extend_from_slice(&[0, 0, text.len() as u8]);
                out.extend_from_slice(text);
            }
        }
        Ok(())
    }

    /// Read one at `pos`, and move it on.
    pub fn read(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        let rest = bytes.get(*pos..).ok_or(CodecError::Truncated)?;
        let (code, rest) = rest.split_first().ok_or(CodecError::Truncated)?;
        if *code != 0 {
            let named = Self::Named(*code);
            *pos += 1;
            return if named.is_valid() { Ok(named) } else { Err(CodecError::BadKind(*code)) };
        }
        let (length, rest) = rest.split_first_chunk::<2>().ok_or(CodecError::Truncated)?;
        let length = usize::from(u16::from_be_bytes(*length));
        if length > MAX_EMOJI {
            return Err(CodecError::FieldLength);
        }
        let text = std::str::from_utf8(rest.get(..length).ok_or(CodecError::Truncated)?).map_err(|_| CodecError::BadUtf8)?;
        // One of the six has one way to be written.
        let Some(emoji @ Self::Emoji(_)) = Self::of_emoji(text) else { return Err(CodecError::BadKind(0)) };
        *pos += 3 + length;
        Ok(emoji)
    }
}

/// Whether `text` is one emoji: a flag, a key with its sign, or signs that are joined to one picture. By the blocks Unicode
/// keeps for them rather than by a list, so that a server and an app need not know the newest ones, and never letters,
/// digits or spaces of a text.
fn is_emoji(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let flag = |c: &char| matches!(c, '\u{1F1E6}'..='\u{1F1FF}');
    match &chars[..] {
        [] => false,
        [first, second] if flag(first) && flag(second) => true,
        ['0'..='9' | '#' | '*', '\u{FE0F}', '\u{20E3}'] => true,
        chars => chars.split(|c| *c == '\u{200D}').all(is_sign),
    }
}

/// One sign, with what changes its look: a mark for a picture, a skin tone, the letters of a region's flag.
fn is_sign(chars: &[char]) -> bool {
    let Some((first, mut rest)) = chars.split_first() else { return false };
    let base = matches!(
        first,
        '\u{A9}' | '\u{AE}' | '\u{203C}' | '\u{2049}' | '\u{2122}' | '\u{2139}' | '\u{2190}'..='\u{21FF}' | '\u{2300}'..='\u{23FF}' | '\u{24C2}'
            | '\u{25A0}'..='\u{27BF}' | '\u{2900}'..='\u{297F}' | '\u{2B00}'..='\u{2BFF}' | '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}'
            | '\u{1F000}'..='\u{1F1E5}' | '\u{1F200}'..='\u{1FAFF}'
    );
    if let ['\u{1F3FB}'..='\u{1F3FF}', after @ ..] = rest {
        rest = after;
    }
    if let ['\u{FE0F}', after @ ..] = rest {
        rest = after;
    }
    let region = match rest {
        [] => true,
        [letters @ .., '\u{E007F}'] => !letters.is_empty() && letters.iter().all(|c| matches!(c, '\u{E0030}'..='\u{E007A}')),
        _ => false,
    };
    base && region
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_emoji_is_taken_and_nothing_else() {
        let flag_of_wales = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0077}\u{E006C}\u{E0073}\u{E007F}";
        let kiss = "\u{1F469}\u{1F3FD}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F48B}\u{200D}\u{1F468}\u{1F3FF}";
        for emoji in ["\u{1F389}", "\u{1F1E9}\u{1F1EA}", "1\u{FE0F}\u{20E3}", "\u{1F44B}\u{1F3FD}", flag_of_wales, kiss] {
            let reaction = Reaction::of_emoji(emoji).unwrap();
            let (mut bytes, mut pos) = (Vec::new(), 1);
            bytes.push(9);
            reaction.write(&mut bytes).unwrap();
            assert_eq!((reaction.emoji(), Reaction::read(&bytes, &mut pos), pos), (emoji, Ok(reaction), bytes.len()));
            for cut in 1..bytes.len() {
                assert!(Reaction::read(&bytes[..cut], &mut 1).is_err(), "{emoji} cut at {cut}");
            }
        }
        let two = "\u{1F389}\u{1F389}";
        let long = ["\u{1F468}"; 8].join("\u{200D}");
        let hidden = "\u{1F389}\u{202E}";
        for other in ["", " ", "a", "7", "ok", "\u{200D}", "\u{1F389}\u{200D}", "\u{1F1E9}", "\u{1F389} ", "\u{1F389}a", two, &long, hidden, "é"] {
            assert_eq!(Reaction::of_emoji(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_six_are_themselves_however_they_are_written() {
        assert_eq!(Reaction::of_emoji("\u{2764}"), Some(Reaction::Named(2)));
        assert_eq!((Reaction::of_words(" laugh "), Reaction::of_words("\u{1F606}")), (Some(Reaction::Named(3)), Some(Reaction::Named(3))));
        assert!((1..=6).all(|code| Reaction::of_emoji(Reaction::Named(code).emoji()) == Some(Reaction::Named(code))));
        // Only by their codes on the wire.
        let thumb = [&[0, 0, 4][..], "\u{1F44D}".as_bytes()].concat();
        assert_eq!(Reaction::read(&thumb, &mut 0), Err(CodecError::BadKind(0)));
    }
}
