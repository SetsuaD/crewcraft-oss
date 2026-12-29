//! Try this computer's microphones and speakers as a call would use them:
//! `cargo run -p crewcraft-sound --example sound_check [<microphone id> [<speaker id> [<loudness, 0 to 1>]]]`
//! ("-" is the system's own choice). It lists the devices, plays a tone of 440 Hz for three seconds (quietly, unless told
//! otherwise) and says how loud the microphone was meanwhile and how much of that was the tone.

use std::time::{Duration, Instant};

use crewcraft_audio::{FRAME_SAMPLES, SAMPLE_RATE};
use crewcraft_sound::{Error, Sound};

const TONE: f32 = 440.0;

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1).map(|arg| (arg != "-").then_some(arg));
    let (microphone, speaker) = (args.next().flatten(), args.next().flatten());
    let loud: f32 = args.next().flatten().and_then(|loud| loud.parse().ok()).unwrap_or(0.05);

    let sound = Sound::new("CrewCraft");
    let devices = sound.devices()?;
    for (kind, list) in [("microphone", &devices.microphones), ("speaker", &devices.speakers)] {
        for device in list {
            println!("{kind}: {} [{}]", device.name, device.id);
        }
    }
    let microphone = sound.microphone(microphone.as_deref());
    let speaker = sound.speaker(speaker.as_deref());
    for (kind, error) in [("microphone", microphone.as_ref().err()), ("speaker", speaker.as_ref().err())] {
        println!("{kind}: {}", error.map_or("open".to_owned(), ToString::to_string));
    }

    let (start, mut played, mut heard) = (Instant::now(), 0_usize, Vec::new());
    while start.elapsed() < Duration::from_secs(3) {
        if let Ok(speaker) = &speaker
            && speaker.wants()
        {
            let at = |n: usize| (std::f32::consts::TAU * TONE * (n % SAMPLE_RATE as usize) as f32 / SAMPLE_RATE as f32).sin();
            speaker.play(&(played..played + FRAME_SAMPLES).map(|n| loud * at(n)).collect::<Vec<f32>>());
            played += FRAME_SAMPLES;
        }
        if let Some(frame) = microphone.as_ref().ok().and_then(|microphone| microphone.frame()) {
            heard.extend(frame);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let seconds = |samples: usize| samples as f32 / SAMPLE_RATE as f32;
    println!("played {:.2} s, heard {:.2} s", seconds(played), seconds(heard.len()));
    let level = (heard.iter().map(|sample| sample * sample).sum::<f32>() / heard.len().max(1) as f32).sqrt();
    // The last second, when the tone has long arrived.
    let last = &heard[heard.len().saturating_sub(SAMPLE_RATE as usize)..];
    let part = |wave: fn(f32) -> f32| {
        last.iter().zip(0_u16..).map(|(sample, n)| sample * wave(std::f32::consts::TAU * TONE * f32::from(n) / SAMPLE_RATE as f32)).sum::<f32>()
    };
    println!("microphone level {level:.4}, of it the tone {:.4}", 2.0 * part(f32::sin).hypot(part(f32::cos)) / last.len().max(1) as f32);
    println!("lost: microphone {}, speaker {}", microphone.is_ok_and(|it| it.lost()), speaker.is_ok_and(|it| it.lost()));
    Ok(())
}
