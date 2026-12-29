//! T508: a journal that is damaged before its last record is refused and left as it is; what a crash leaves at the end is
//! cut off, as before. For the rooms' journal and the accounts'.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_server_core::account_journal::{AccountJournal, OpenError};
use crewcraft_server_core::journal::{Journal, JournalError, MAX_RECORD, whole_records};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        Self(std::env::temp_dir().join(format!("crewcraft-t508-{label}-{}-{nonce}", std::process::id())))
    }

    fn holding(&self, bytes: &[u8]) -> &PathBuf {
        fs::write(&self.0, bytes).unwrap();
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A journal's bytes, and where each record starts.
fn journal(records: &[&[u8]]) -> (Vec<u8>, Vec<usize>) {
    let scratch = Scratch::new("made");
    let (mut journal, _) = Journal::open(&scratch.0).unwrap();
    let mut starts = Vec::new();
    for record in records {
        starts.push(journal.size() as usize);
        journal.append(record).unwrap();
    }
    drop(journal);
    (fs::read(&scratch.0).unwrap(), starts)
}

const RECORDS: [&[u8]; 4] = [b"the first", b"", b"somebody was removed", b"the last one"];

#[test]
fn damage_before_the_last_record_is_refused_wherever_it_is() {
    let (good, starts) = journal(&RECORDS);
    let scratch = Scratch::new("bytes");
    for at in 0..good.len() {
        for flip in [1, 0x80, 0xff] {
            let mut bad = good.clone();
            bad[at] ^= flip;
            let record = starts.iter().rposition(|start| *start <= at).unwrap();
            let opened = Journal::open(scratch.holding(&bad));
            if record < 3 {
                let place = JournalError::Damaged { at: starts[record] as u64, size: bad.len() as u64 };
                assert_eq!(opened.err(), Some(place), "byte {at} ^ {flip}");
                assert_eq!(fs::read(&scratch.0).unwrap(), bad, "byte {at} ^ {flip}: the file was changed");
                // Also where a damaged length says that the record goes on past the end.
                assert_eq!(whole_records(&bad), Err(starts[record]), "byte {at} ^ {flip}");
                let accounts = AccountJournal::open(&scratch.0);
                assert_eq!(accounts.err(), Some(OpenError::Corrupt { frame: record }), "byte {at} ^ {flip}");
            } else {
                // Nobody can tell this from a write that a crash cut short.
                let (journal, records) = opened.unwrap();
                assert_eq!((records.len(), journal.cut_at_open()), (3, (good.len() - starts[3]) as u64), "byte {at} ^ {flip}");
            }
        }
    }
}

#[test]
fn the_shortest_record_after_the_damage_counts() {
    let (mut bad, _) = journal(&[b"damaged", b""]);
    bad[4] ^= 1;
    let scratch = Scratch::new("short");
    assert!(matches!(Journal::open(scratch.holding(&bad)), Err(JournalError::Damaged { at: 0, .. })));
}

#[test]
fn a_crash_at_any_byte_of_the_last_write_costs_only_that_record() {
    let (good, starts) = journal(&RECORDS);
    let scratch = Scratch::new("crash");
    for end in starts[3]..good.len() {
        // The rest of the record never arrived, or the disk had made room for it and holds nothing there.
        for filled in [end, good.len()] {
            let mut torn = good[..end].to_vec();
            torn.resize(filled, 0);
            let (mut journal, records) = Journal::open(scratch.holding(&torn)).unwrap();
            assert_eq!(records, &RECORDS[..3], "{end} of {filled}");
            assert_eq!(journal.cut_at_open(), (filled - starts[3]) as u64);
            journal.append(b"later").unwrap();
            drop(journal);
            let (journal, records) = Journal::open(&scratch.0).unwrap();
            assert_eq!((records.len(), records[3].as_slice(), journal.cut_at_open()), (4, b"later".as_slice(), 0));
        }
        let accounts = AccountJournal::open(scratch.holding(&good[..end])).unwrap();
        assert_eq!((accounts.1.len(), accounts.0.torn_bytes()), (3, (end - starts[3]) as u64));
    }
}

#[test]
fn the_longest_record_can_be_cut_short_too() {
    let longest = vec![0; MAX_RECORD];
    let (good, starts) = journal(&[b"kept", &longest]);
    let scratch = Scratch::new("long");
    let mut torn = good.clone();
    let end = torn.len() - 1;
    torn[end] ^= 1;
    let (journal, records) = Journal::open(scratch.holding(&torn)).unwrap();
    assert_eq!((records.len(), journal.cut_at_open()), (1, (good.len() - starts[1]) as u64));
    // One byte more than one write can leave.
    torn.push(0);
    assert!(matches!(Journal::open(scratch.holding(&torn)), Err(JournalError::Damaged { at: 40, .. })));
}
