//! Putting together two changes of the same notes (task T558): what the person wrote and what somebody else saved while
//! they did.
//!
//! Owns: `merge`. Called by: the notes page of the desktop client and the command-line chat. Works on whole lines.

use std::ops::Range;

/// What one side did: the lines `was` of the old text became `lines`.
struct Change<'a> {
    was: Range<usize>,
    lines: Vec<&'a str>,
}

/// The lines of `text`; none for an empty one.
fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

fn change<'a>(base: &[&str], now: &[&'a str]) -> Change<'a> {
    let same = |a: &mut dyn Iterator<Item = (&&str, &&str)>| a.take_while(|(a, b)| a == b).count();
    let front = same(&mut base.iter().zip(now));
    let rest = base.len().min(now.len()) - front;
    let back = same(&mut base.iter().rev().zip(now.iter().rev())).min(rest);
    Change { was: front..base.len() - back, lines: now[front..now.len() - back].to_vec() }
}

/// `mine` and `theirs`, both made from `base`, in one text, and whether they changed the same lines. Then both versions of
/// those lines are in it, theirs first: nobody's words are dropped without anybody seeing it.
pub fn merge(base: &str, mine: &str, theirs: &str) -> (String, bool) {
    if mine == theirs || theirs == base {
        return (mine.to_owned(), false);
    }
    if mine == base {
        return (theirs.to_owned(), false);
    }
    let base = lines(base);
    let (mine, theirs) = (change(&base, &lines(mine)), change(&base, &lines(theirs)));
    // Each put the new lines in the place of the old ones, with what is between them from the old text.
    let (first, second, both) = if theirs.was.end <= mine.was.start {
        (theirs, mine, false)
    } else if mine.was.end <= theirs.was.start {
        (mine, theirs, false)
    } else {
        (theirs, mine, true)
    };
    let mut out: Vec<&str> = Vec::new();
    if both {
        let all = first.was.start.min(second.was.start)..first.was.end.max(second.was.end);
        out.extend(&base[..all.start]);
        for side in [&first, &second] {
            out.extend(&base[all.start..side.was.start]);
            out.extend(&side.lines);
            out.extend(&base[side.was.end..all.end]);
        }
        out.extend(&base[all.end..]);
    } else {
        out.extend(&base[..first.was.start]);
        out.extend(&first.lines);
        out.extend(&base[first.was.end..second.was.start]);
        out.extend(&second.lines);
        out.extend(&base[second.was.end..]);
    }
    (out.join("\n"), both)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_changes_of_the_same_notes_become_one() {
        let base = "Paint\nDoors\nRoof";
        for (mine, theirs, merged, both) in [
            ("Paint: blue\nDoors\nRoof", "Paint\nDoors\nRoof: Bo", "Paint: blue\nDoors\nRoof: Bo", false),
            ("Paint\nDoors\nRoof: Bo", "Paint: blue\nDoors\nRoof", "Paint: blue\nDoors\nRoof: Bo", false),
            // Both added to the end: neither is lost, and nobody changed what the other did.
            ("Paint\nDoors\nRoof\nmine", "Paint\nDoors\nRoof\ntheirs", "Paint\nDoors\nRoof\ntheirs\nmine", false),
            ("Paint\nRoof", "Paint\nDoors\nRoof\ntheirs", "Paint\nRoof\ntheirs", false),
            ("Paint\nmine\nRoof", "Paint\ntheirs\nRoof", "Paint\ntheirs\nmine\nRoof", true),
            // They took a line away that this side wrote in: it stays.
            ("Paint\nDoors: two\nRoof", "Paint\nRoof", "Paint\nDoors: two\nRoof", true),
            (base, "Paint", "Paint", false),
            ("mine", base, "mine", false),
            ("same", "same", "same", false),
        ] {
            assert_eq!(merge(base, mine, theirs), (merged.to_owned(), both), "{mine:?} and {theirs:?}");
        }
        assert_eq!(merge("", "mine", "theirs"), ("theirs\nmine".to_owned(), false), "both wrote the first notes");
        assert!(!merge("a\na\na", "a\na", "a\na\na\na").1);
    }
}
