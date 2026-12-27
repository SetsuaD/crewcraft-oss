//! T464: a packet that was lost and is sent again leaves before the ones that were not sent yet, at the same pace.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crewcraft_media_pace::{Pace, is_again};

#[test]
fn what_is_sent_again_goes_first() {
    let (mut pace, now) = (Pace::new(1_000_000), Instant::now());
    let mut left = Vec::new();
    (0..100).for_each(|n| pace.push(1_000, n));
    pace.take(now, &mut left);
    let before = left.len();
    pace.push_again(1_000, 501);
    pace.push_again(1_000, 502);
    // They wait for their turn like the others.
    pace.take(now, &mut left);
    assert_eq!(left.len(), before);
    pace.take(now + Duration::from_millis(100), &mut left);
    assert_eq!(left[before..before + 3], [501, 502, before]);
}

#[test]
fn it_has_a_number_of_its_own() {
    assert!(is_again(&[0x80, 97], Some(97)) && is_again(&[0x90, 97 | 0x80, 0], Some(97)));
    assert!(!is_again(&[0x80, 96], Some(97)) && !is_again(&[0x80, 97], None) && !is_again(&[0x80], Some(97)));
}

/// How long 300 packets take.
fn page(pace: &mut Pace<u32>, start: Instant) -> Duration {
    (0..300).for_each(|n| pace.push(1_000, n));
    let (mut left, mut now) = (Vec::new(), start);
    while let Some(next) = pace.take(now, &mut left) {
        now = next;
    }
    now - start
}

#[test]
fn a_network_that_loses_packets_gets_them_slowly() {
    let (mut pace, start) = (Pace::new(2_000_000), Instant::now());
    let fast = page(&mut pace, start);
    pace.push_again(1_000, 0);
    let careful = page(&mut pace, start + Duration::from_secs(1));
    assert!(careful > fast * 2, "{fast:?} and {careful:?}");
    assert!(page(&mut pace, start + Duration::from_secs(20)) > fast * 2, "one good moment is not a good network");
    assert_eq!(page(&mut pace, start + Duration::from_secs(300)), fast);

    // One that is slow anyway does not get faster.
    let mut slow = Pace::new(100_000);
    let before = page(&mut slow, start);
    slow.push_again(1_000, 0);
    assert!(page(&mut slow, start + Duration::from_secs(100)) >= before);
}
