//! Who a message mentions (T104, T347, T442, T520): what counts as a mention in its text, and whom each one names.
//!
//! Both sides use this one rule: the server to tell people, the app to offer names while someone types and to show a
//! reader which words name them. `request::FEATURE_MENTIONS` says that the server knows `@everyone` and whole addresses.
//!
//! - A mention is `@` and a name, at the start of the text or right after whitespace or `(`. So `ana@example.org` is none.
//! - A name is 1 to 32 ASCII letters, digits, `_`, `.` and `-`; a longer run is no mention at all. Or it is a whole
//!   address, `@ana@example.org`, whose host has a dot in it.
//! - A `.` or `-` at the end is the sentence's, not the name's.
//! - A name can also be that of a group of people (`Groups`, task T520), which names those of them who are in the room.
//! - Nothing between backticks is a mention, nor after a backtick that is never closed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

use crate::request::MAX_AUTHOR;

/// The name that stands for everyone in the room.
pub const EVERYONE: &str = "everyone";
/// The longest name that is not a whole address.
pub const MAX_NAME: usize = 32;

/// The named groups of people of a server: whom each has, by name.
pub type Groups = BTreeMap<String, BTreeSet<String>>;

/// Whether a group can be called `name`: a mention that is written as it is, in lower case, starts with a letter, and does
/// not stand for everyone.
pub fn is_group_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-');
    let ends = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.ends_with(ends)
        && name.chars().all(allowed)
        && name != EVERYONE
}

fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// What may stand before the `@` of an address: RFC 5322's characters, without the backtick.
fn in_local(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_{|}~.".contains(c)
}

/// Whether a mention may start after `before`, the character in front of its `@`.
fn may_start(before: Option<char>) -> bool {
    before.is_none_or(|c| c.is_whitespace() || c == '(')
}

/// The length in bytes of the run of characters at the start of `text` that `takes` allows.
fn run(text: &str, takes: fn(char) -> bool) -> usize {
    text.find(|c| !takes(c)).unwrap_or(text.len())
}

/// The whole address at the start of `text`, without the sentence's punctuation.
fn address(text: &str) -> Option<&str> {
    let local = run(text, in_local);
    let host = text[local..].strip_prefix('@')?;
    let host = host[..run(host, |c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))].trim_end_matches(['.', '-']);
    let length = local + 1 + host.len();
    (local > 0 && length <= MAX_AUTHOR && host.contains('.') && !host.starts_with('.')).then(|| &text[..length])
}

/// The mentions in `text`, in order: where each one stands, with its `@`, and its name in lower case.
pub fn mentions(text: &str) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    let (mut at, mut before, mut in_code) = (0, None, false);
    while let Some(c) = text[at..].chars().next() {
        let start = at;
        at += c.len_utf8();
        if c == '`' {
            in_code = !in_code;
        } else if c == '@' && !in_code && may_start(before) {
            let rest = &text[at..];
            let taken = run(rest, in_name);
            let name = address(rest).or_else(|| (taken <= MAX_NAME).then(|| rest[..taken].trim_end_matches(['.', '-'])));
            // What follows a mention is never "the start of the text": `@ana@bo` mentions only ana.
            at += name.map_or(taken, |name| name.len().max(taken));
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                found.push((start..start + 1 + name.len(), name.to_ascii_lowercase()));
            }
        }
        before = text[..at].chars().next_back();
    }
    found
}

/// The mention being typed at byte `caret` of `text`: the bytes it takes, with its `@`, and the name so far, which may be
/// empty. `None` when the caret is not in a mention.
pub fn typing(text: &str, caret: usize) -> Option<(Range<usize>, &str)> {
    let part = |c: char| in_local(c) || c == '@';
    let written = text.get(..caret)?;
    let start = written.rfind(|c| !part(c)).map_or(0, |last| last + text[last..].chars().next().map_or(0, char::len_utf8));
    let name = written[start..].strip_prefix('@')?;
    let in_code = text[..start].matches('`').count() % 2 == 1;
    (!in_code && may_start(text[..start].chars().next_back())).then(|| (start..caret + run(&text[caret..], part), name))
}

/// Who the `names` of mentions stand for, of the room's `members`, each once: the member of exactly that name or address,
/// else everyone for `EVERYONE`, else the only member whose address starts with the name and an `@`. A name that fits two
/// people names nobody.
pub fn resolve(names: impl IntoIterator<Item = String>, members: &[String]) -> Vec<&str> {
    resolve_in(names, members, &Groups::new())
}

/// `resolve` on a server with `groups`: a group's name stands for those of its people who are among `members`, before it
/// stands for a member whose address starts with it.
pub fn resolve_in<'a>(names: impl IntoIterator<Item = String>, members: &'a [String], groups: &Groups) -> Vec<&'a str> {
    let exact: HashSet<&str> = members.iter().map(String::as_str).collect();
    let mut locals: HashMap<String, Option<&str>> = HashMap::new();
    for member in members {
        if let Some((local, _)) = member.split_once('@') {
            locals.entry(local.to_ascii_lowercase()).and_modify(|only| *only = None).or_insert(Some(member));
        }
    }
    let (mut named, mut seen) = (Vec::new(), HashSet::new());
    for name in names {
        let one = match exact.get(name.as_str()) {
            Some(member) => Some(*member),
            None if name == EVERYONE => {
                named.extend(members.iter().map(String::as_str).filter(|member| seen.insert(*member)));
                continue;
            }
            None if groups.contains_key(&name) => {
                let people = groups.get(&name).into_iter().flatten().filter_map(|person| exact.get(person.as_str()).copied());
                named.extend(people.filter(|member| seen.insert(*member)));
                continue;
            }
            None => locals.get(&name).copied().flatten(),
        };
        named.extend(one.filter(|member| seen.insert(*member)));
    }
    named
}
