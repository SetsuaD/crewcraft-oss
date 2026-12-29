//! T460: the pace of pictures. Packets leave in order at the rate, no more at once than a few milliseconds of it, and
//! what waits is bounded; only pictures wait.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crewcraft_media_pace::{Pace, is_picture};

#[test]
fn packets_leave_in_order_at_the_rate() {
    let mut pace = Pace::new(1_000_000);
    let start = Instant::now();
    (0..300).for_each(|n| pace.push(1_000, n));
    let (mut left, mut now) = (Vec::new(), start);
    loop {
        let before = left.len();
        let next = pace.take(now, &mut left);
        assert!(left.len() - before <= 12, "{} at once", left.len() - before);
        // 300 kB at 1 MB each second.
        assert!(left.len() as u32 <= 12 + (now - start).as_millis() as u32, "too fast");
        let Some(next) = next else { break };
        assert!(next > now, "it does not go on");
        now = next;
    }
    assert_eq!(left, (0..300).collect::<Vec<_>>());
    let took = now - start;
    assert!(took > Duration::from_millis(270) && took < Duration::from_millis(310), "{took:?}");

    // Time in which nothing was sent is not made up for.
    now += Duration::from_secs(60);
    (0..100).for_each(|n| pace.push(1_000, n));
    left.clear();
    assert!(pace.take(now, &mut left).is_some() && left.len() <= 12);
}

#[test]
fn what_waits_is_bounded() {
    let mut pace = Pace::new(1);
    (0..100_000).for_each(|n| pace.push(1_000, n));
    let (mut left, mut now) = (Vec::new(), Instant::now());
    while let Some(next) = pace.take(now, &mut left) {
        now = next;
    }
    assert!(left.len() < 5_000 && left.len() > 1_000, "{}", left.len());
}

#[test]
fn only_pictures_wait() {
    let voice = Some(111);
    // RTP of a picture, with the marker and without, and its retransmission.
    assert!(is_picture(&[0x90, 96, 0], voice) && is_picture(&[0x80, 96 | 0x80, 0], voice) && is_picture(&[0x80, 97], voice));
    // The voice, RTCP (sender report, receiver report, feedback), STUN, DTLS, and nothing at all.
    for other in [&[0x80, 111, 0][..], &[0x80, 111 | 0x80], &[0x80, 200], &[0x81, 201], &[0x8f, 205], &[0, 1], &[22, 254], &[23, 97], &[0x80], &[]] {
        assert!(!is_picture(other, voice), "{other:?}");
    }
}
