//! T450: microphones and speakers. Sample rates are checked on tones. On Linux the devices are those of a small sound
//! server in this test, which speaks the real protocol over a real socket: its microphone hears one tone, and it keeps
//! what its speaker is given. The other systems need their own sound devices (docs/CALLS.md).
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_sound::rate::Rate;

/// How much of `sound`, at `rate` samples a second, is the tone `hertz` (its amplitude).
fn tone(sound: &[f32], hertz: f64, rate: u32) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in sound.iter().enumerate() {
        let angle = std::f64::consts::TAU * hertz * n as f64 / f64::from(rate);
        re += f64::from(*sample) * angle.cos();
        im += f64::from(*sample) * angle.sin();
    }
    2.0 * re.hypot(im) / sound.len() as f64
}

fn sine(hertz: f64, rate: u32, samples: usize) -> Vec<f32> {
    (0..samples).map(|n| (0.5 * (std::f64::consts::TAU * hertz * n as f64 / f64::from(rate)).sin()) as f32).collect()
}

/// Without the first and last tenth, where the sound starts and stops.
fn middle(sound: &[f32]) -> &[f32] {
    &sound[sound.len() / 10..sound.len() - sound.len() / 10]
}

#[test]
fn a_tone_keeps_its_pitch_and_level_at_another_rate() {
    for (from, to) in [(44_100, 48_000), (48_000, 44_100), (16_000, 48_000), (96_000, 48_000), (48_000, 48_000), (8_000, 48_000)] {
        for hertz in [200.0, 1_000.0, 3_000.0] {
            let mut out = Vec::new();
            let input = sine(hertz, from, from as usize);
            let mut rate = Rate::new(from, to);
            // In pieces of any length, as devices bring them.
            let mut rest = input.as_slice();
            for length in [1, 7, 480, 441, 3, 1_024].iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (piece, after) = rest.split_at((*length).min(rest.len()));
                rate.convert(piece.iter().copied(), &mut out);
                rest = after;
            }
            assert!(out.len().abs_diff(to as usize) < to as usize / 100, "{from} to {to}: {} samples", out.len());
            let level = tone(middle(&out), hertz, to);
            assert!((0.45..0.55).contains(&level), "{hertz} Hz from {from} to {to}: {level}");
            // Nothing but the tone: what is left without it is small.
            let power = middle(&out).iter().map(|sample| f64::from(sample * sample)).sum::<f64>() / middle(&out).len() as f64;
            assert!((power - level * level / 2.0).abs() < 0.002, "{hertz} Hz from {from} to {to}: noise");
        }
    }
    // What the lower rate cannot carry is gone, not folded back to 7 kHz.
    let mut out = Vec::new();
    Rate::new(48_000, 16_000).convert(sine(9_000.0, 48_000, 48_000), &mut out);
    assert!(middle(&out).iter().all(|sample| sample.abs() < 0.02), "9 kHz came through at 16 kHz");
}

#[cfg(target_os = "linux")]
mod server {
    use std::collections::BTreeMap;
    use std::ffi::CString;
    use std::io::{BufReader, Read};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crewcraft_audio::FRAME_SAMPLES;
    use crewcraft_sound::{Device, Error, Sound};
    use pulseaudio::protocol::{self, Command, PulseError};

    use super::tone;

    const MICROPHONE: &str = "headset.microphone";

    /// What the sound server is like.
    #[derive(Default)]
    struct Rules {
        denies: AtomicBool,
        says_nothing: AtomicBool,
        gone: AtomicBool,
        /// The microphone brings not a tone but a level that rises from 0 to 1 over its first second.
        rises: AtomicBool,
        /// Pieces of 10 ms the microphone brought.
        brought: AtomicUsize,
        /// What was played, by the name of the speaker asked for.
        played: Mutex<BTreeMap<String, Vec<f32>>>,
        /// What streams said they are for.
        roles: Mutex<Vec<String>>,
    }

    struct Server {
        rules: Arc<Rules>,
        socket: PathBuf,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    impl Server {
        fn start(name: &str) -> Server {
            let socket = std::env::temp_dir().join(format!("crewcraft-t450-{}-{name}", std::process::id()));
            let _ = std::fs::remove_file(&socket);
            let listener = UnixListener::bind(&socket).unwrap();
            let rules = Arc::new(Rules::default());
            let shared = rules.clone();
            std::thread::spawn(move || {
                for connection in listener.incoming() {
                    let rules = shared.clone();
                    std::thread::spawn(move || serve(connection.unwrap(), &rules));
                }
            });
            Server { rules, socket }
        }

        fn sound(&self) -> Sound {
            Sound::at("CrewCraft", &self.socket)
        }

        fn played(&self, speaker: &str) -> Vec<f32> {
            self.rules.played.lock().unwrap().get(speaker).cloned().unwrap_or_default()
        }
    }

    fn name(name: Option<CString>) -> String {
        name.unwrap_or_default().into_string().unwrap()
    }

    /// One connection: commands in, answers out. Every open stream moves on as time passes, in pieces that end inside a
    /// sample.
    fn serve(socket: UnixStream, rules: &Arc<Rules>) {
        if rules.says_nothing.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(20));
            return;
        }
        let writer = Arc::new(Mutex::new(socket.try_clone().unwrap()));
        let mut reader = BufReader::new(socket);
        let mut version = protocol::MAX_VERSION;
        let mut speakers: BTreeMap<u32, String> = BTreeMap::new();
        while let Ok(message) = protocol::read_descriptor(&mut reader) {
            let mut payload = vec![0; message.length as usize];
            reader.read_exact(&mut payload).unwrap();
            if message.channel != u32::MAX {
                let samples = payload.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes));
                rules.played.lock().unwrap().entry(speakers[&message.channel].clone()).or_default().extend(samples);
                continue;
            }
            let (seq, command) = Command::read_tag_prefixed(&mut payload.as_slice(), version).unwrap();
            let mut out = writer.lock().unwrap();
            let refuse = |out: &mut UnixStream, error| protocol::write_error(out, seq, &error).unwrap();
            match command {
                Command::Auth(_) if rules.denies.load(Ordering::SeqCst) => refuse(&mut out, PulseError::AccessDenied),
                Command::Auth(asked) => {
                    version = asked.version.min(protocol::MAX_VERSION);
                    let reply = protocol::AuthReply { version, ..Default::default() };
                    protocol::write_reply_message(&mut *out, seq, &reply, version).unwrap();
                }
                Command::SetClientName(_) => {
                    protocol::write_reply_message(&mut *out, seq, &protocol::SetClientNameReply { client_id: 1 }, version).unwrap();
                }
                Command::GetSinkInfoList => {
                    let mut sink = protocol::SinkInfo::new_dummy(1);
                    sink.name = c"speakers".into();
                    sink.description = Some(c"Built-in speakers".into());
                    protocol::write_reply_message(&mut *out, seq, &vec![sink], version).unwrap();
                }
                Command::GetSourceInfoList => {
                    let source = |index, name: &str, description: &str, monitor| protocol::SourceInfo {
                        index,
                        name: CString::new(name).unwrap(),
                        description: Some(CString::new(description).unwrap()),
                        monitor_of_sink_index: monitor,
                        channel_map: protocol::ChannelMap::mono(),
                        cvolume: protocol::ChannelVolume::norm(1),
                        ..Default::default()
                    };
                    let sources =
                        vec![source(1, "speakers.monitor", "Monitor of Built-in speakers", Some(1)), source(2, MICROPHONE, "Headset", None)];
                    protocol::write_reply_message(&mut *out, seq, &sources, version).unwrap();
                }
                Command::CreateRecordStream(asked) => {
                    let source = name(asked.source_name);
                    if ![MICROPHONE, "@DEFAULT_SOURCE@"].contains(&source.as_str()) {
                        refuse(&mut out, PulseError::NoEntity);
                        continue;
                    }
                    rules.roles.lock().unwrap().push(role(&asked.props));
                    let reply = protocol::CreateRecordStreamReply {
                        channel: 5,
                        sample_spec: asked.sample_spec,
                        channel_map: asked.channel_map,
                        buffer_attr: asked.buffer_attr,
                        ..Default::default()
                    };
                    protocol::write_reply_message(&mut *out, seq, &reply, version).unwrap();
                    let (writer, rules) = (writer.clone(), rules.clone());
                    std::thread::spawn(move || {
                        let rises = rules.rises.load(Ordering::SeqCst);
                        let sound =
                            if rises { (0..48_000_u16).map(|n| f32::from(n) / 48_000.0).collect() } else { super::sine(500.0, 48_000, 48_000) };
                        let sound: Vec<u8> = sound.iter().flat_map(|sample| sample.to_le_bytes()).collect();
                        // 1922 bytes are 10 ms and half a sample.
                        for piece in sound.chunks(1_922).cycle() {
                            std::thread::sleep(Duration::from_millis(10));
                            if rules.gone.load(Ordering::SeqCst) {
                                return;
                            }
                            if protocol::write_memblock(&mut *writer.lock().unwrap(), 5, piece, 0).is_err() {
                                return;
                            }
                            rules.brought.fetch_add(1, Ordering::SeqCst);
                        }
                    });
                }
                Command::CreatePlaybackStream(asked) => {
                    rules.roles.lock().unwrap().push(role(&asked.props));
                    speakers.insert(6, name(asked.sink_name));
                    let reply = protocol::CreatePlaybackStreamReply {
                        channel: 6,
                        sample_spec: asked.sample_spec,
                        channel_map: asked.channel_map,
                        buffer_attr: asked.buffer_attr,
                        requested_bytes: asked.buffer_attr.target_length,
                        ..Default::default()
                    };
                    protocol::write_reply_message(&mut *out, seq, &reply, version).unwrap();
                    let (writer, rules) = (writer.clone(), rules.clone());
                    std::thread::spawn(move || {
                        let more = Command::Request(protocol::Request { channel: 6, length: 1_920 });
                        while !rules.gone.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(10));
                            if protocol::write_command_message(&mut *writer.lock().unwrap(), u32::MAX, &more, version).is_err() {
                                return;
                            }
                        }
                    });
                }
                _ => protocol::write_ack_message(&mut *out, seq).unwrap(),
            }
        }
    }

    fn role(props: &protocol::Props) -> String {
        String::from_utf8_lossy(props.get(protocol::Prop::MediaRole).unwrap_or_default()).trim_end_matches('\0').to_owned()
    }

    /// Wait up to five seconds for `ready`.
    fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = ready() {
                return value;
            }
            assert!(Instant::now() < end, "it did not happen within five seconds");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_microphone_is_heard_and_a_speaker_plays() {
        let server = Server::start("plays");
        let sound = server.sound();
        let devices = sound.devices().unwrap();
        // What a speaker plays is not offered as a microphone.
        assert_eq!(devices.microphones, [Device { id: MICROPHONE.into(), name: "Headset".into() }]);
        assert_eq!(devices.speakers, [Device { id: "speakers".into(), name: "Built-in speakers".into() }]);

        for id in [None, Some(MICROPHONE)] {
            let microphone = sound.microphone(id).unwrap();
            let mut heard = Vec::new();
            while heard.len() < FRAME_SAMPLES * 20 {
                let frame = until(|| microphone.frame());
                assert_eq!(frame.len(), FRAME_SAMPLES);
                heard.extend(frame);
            }
            let level = tone(&heard, 500.0, 48_000);
            assert!((0.4..0.6).contains(&level), "the microphone's tone came as {level}");
            assert!(!microphone.lost());
        }

        // The speaker sets the pace: it wants a frame when it has room, and plays silence while it gets none.
        let speaker = sound.speaker(Some("speakers")).unwrap();
        until(|| (server.played("speakers").len() > FRAME_SAMPLES * 4).then_some(()));
        assert!(server.played("speakers").iter().all(|sample| *sample == 0.0));
        let voice = super::sine(700.0, 48_000, FRAME_SAMPLES * 30);
        let start = Instant::now();
        for frame in voice.chunks(FRAME_SAMPLES) {
            until(|| speaker.wants().then_some(()));
            speaker.play(frame);
        }
        assert!(start.elapsed() > Duration::from_millis(300), "600 ms of sound were wanted at once");
        until(|| {
            let played: Vec<f32> = server.played("speakers").into_iter().skip_while(|sample| *sample == 0.0).collect();
            (played.len() > voice.len()).then(|| assert_eq!(&played[..100], &voice[1..101]))
        });
        assert!(!speaker.lost());
        assert!(server.rules.roles.lock().unwrap().iter().all(|role| role == "phone"));
    }

    #[test]
    fn a_microphone_nobody_reads_keeps_only_what_is_new() {
        let server = Server::start("late");
        server.rules.rises.store(true, Ordering::SeqCst);
        let microphone = server.sound().microphone(None).unwrap();
        until(|| (server.rules.brought.load(Ordering::SeqCst) >= 60).then_some(()));
        let first = microphone.frame().unwrap();
        assert!(first[0] > 0.1, "the oldest sound is still here: {}", first[0]);
        let mut frames = 1;
        while microphone.frame().is_some() {
            frames += 1;
        }
        assert!(frames <= 11, "{frames} frames waited");
    }

    #[test]
    fn a_device_that_goes_away_is_lost() {
        let server = Server::start("gone");
        let (microphone, speaker) = (server.sound().microphone(None).unwrap(), server.sound().speaker(None).unwrap());
        until(|| microphone.frame());
        // Longer than a device may be still: these two are at work, though nobody uses them.
        std::thread::sleep(Duration::from_millis(2_300));
        assert!(!microphone.lost() && !speaker.lost());
        server.rules.gone.store(true, Ordering::SeqCst);
        until(|| (microphone.lost() && speaker.lost()).then_some(()));
    }

    #[test]
    fn what_cannot_be_opened_says_why() {
        let nobody = Sound::at("CrewCraft", &std::env::temp_dir().join("crewcraft-t450-nobody"));
        assert_eq!(nobody.devices().unwrap_err(), Error::NoSoundSystem);
        assert!(matches!(nobody.microphone(None), Err(Error::NoSoundSystem)));

        let server = Server::start("refuses");
        assert!(matches!(server.sound().microphone(Some("unplugged")), Err(Error::NoDevice)));
        assert!(matches!(server.sound().microphone(Some("not\0a name")), Err(Error::NoDevice)));
        server.rules.denies.store(true, Ordering::SeqCst);
        assert!(matches!(server.sound().speaker(None), Err(Error::Denied)));

        // A server that takes the connection and says nothing does not hold the caller for ever.
        server.rules.says_nothing.store(true, Ordering::SeqCst);
        let start = Instant::now();
        assert_eq!(server.sound().devices().unwrap_err(), Error::NoSoundSystem);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
