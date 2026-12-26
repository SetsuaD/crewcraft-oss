//! Windows, macOS, iOS and Android through `cpal`. A device is used as it is set up, so nothing changes for the other apps
//! that use it: its sample format, channels and rate are converted here.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, SupportedStreamConfig};
use crewcraft_audio::{FRAME_SAMPLES, SAMPLE_RATE};

use crate::queue::Queue;
use crate::rate::Rate;
use crate::{Device, Devices, Error};

pub(crate) type Stream = cpal::Stream;

#[derive(Debug, Clone)]
pub(crate) struct Backend;

impl From<cpal::Error> for Error {
    fn from(error: cpal::Error) -> Self {
        match error.kind() {
            ErrorKind::HostUnavailable => Self::NoSoundSystem,
            ErrorKind::DeviceNotAvailable => Self::NoDevice,
            ErrorKind::PermissionDenied => Self::Denied,
            _ => Self::Other(error.to_string()),
        }
    }
}

/// Whether the stream is over. The other errors are about a moment, or say that the stream goes on elsewhere.
fn ends(error: &cpal::Error) -> bool {
    !matches!(error.kind(), ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun)
}

fn list(devices: impl Iterator<Item = cpal::Device>) -> Vec<Device> {
    devices.filter_map(|device| Some(Device { id: device.id().ok()?.to_string(), name: device.description().ok()?.name().to_owned() })).collect()
}

fn find(id: &str) -> Result<cpal::Device, Error> {
    let id = id.parse().map_err(|_| Error::NoDevice)?;
    cpal::default_host().device_by_id(&id).ok_or(Error::NoDevice)
}

impl Backend {
    pub(crate) fn new(_app: &str) -> Self {
        Self
    }

    pub(crate) fn devices(&self) -> Result<Devices, Error> {
        let host = cpal::default_host();
        Ok(Devices { microphones: list(host.input_devices()?), speakers: list(host.output_devices()?) })
    }

    pub(crate) fn microphone(&self, id: Option<&str>, queue: Queue) -> Result<Stream, Error> {
        let device = match id {
            Some(id) => find(id)?,
            // Without any microphone a Mac still names a default one, which then fails with a number for a reason.
            None if cpal::default_host().input_devices()?.next().is_none() => return Err(Error::NoDevice),
            None => cpal::default_host().default_input_device().ok_or(Error::NoDevice)?,
        };
        let config = device.default_input_config()?;
        let stream = match config.sample_format() {
            SampleFormat::F32 => record::<f32>(&device, &config, queue),
            SampleFormat::I16 => record::<i16>(&device, &config, queue),
            SampleFormat::I32 => record::<i32>(&device, &config, queue),
            SampleFormat::U8 => record::<u8>(&device, &config, queue),
            other => Err(Error::Other(format!("sample format {other}"))),
        }?;
        stream.play()?;
        Ok(stream)
    }

    pub(crate) fn speaker(&self, id: Option<&str>, queue: Queue) -> Result<Stream, Error> {
        let device = match id {
            Some(id) => find(id)?,
            None if cpal::default_host().output_devices()?.next().is_none() => return Err(Error::NoDevice),
            None => cpal::default_host().default_output_device().ok_or(Error::NoDevice)?,
        };
        let config = device.default_output_config()?;
        let stream = match config.sample_format() {
            SampleFormat::F32 => play::<f32>(&device, &config, queue),
            SampleFormat::I16 => play::<i16>(&device, &config, queue),
            SampleFormat::I32 => play::<i32>(&device, &config, queue),
            SampleFormat::U8 => play::<u8>(&device, &config, queue),
            other => Err(Error::Other(format!("sample format {other}"))),
        }?;
        stream.play()?;
        Ok(stream)
    }
}

fn record<T: SizedSample>(device: &cpal::Device, config: &SupportedStreamConfig, queue: Queue) -> Result<Stream, Error>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels()).max(1);
    let mut rate = Rate::new(config.sample_rate(), SAMPLE_RATE);
    let failed = queue.clone();
    let take = move |data: &[T], _: &cpal::InputCallbackInfo| {
        let mono = data.chunks(channels).map(|frame| frame.iter().map(|sample| f32::from_sample(*sample)).sum::<f32>() / channels as f32);
        let mut out = Vec::new();
        rate.convert(mono, &mut out);
        queue.push(out);
        queue.alive();
    };
    let error = move |error: cpal::Error| {
        if ends(&error) {
            failed.broken();
        }
    };
    Ok(device.build_input_stream::<T, _, _>(config.config(), take, error, None)?)
}

fn play<T: SizedSample + FromSample<f32>>(device: &cpal::Device, config: &SupportedStreamConfig, queue: Queue) -> Result<Stream, Error> {
    let channels = usize::from(config.channels()).max(1);
    let mut rate = Rate::new(SAMPLE_RATE, config.sample_rate());
    let mut ready: Vec<f32> = Vec::new();
    let failed = queue.clone();
    let give = move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
        queue.alive();
        let frames = data.len() / channels;
        while ready.len() < frames {
            rate.convert(queue.fill(FRAME_SAMPLES / 4), &mut ready);
        }
        for (frame, sample) in data.chunks_mut(channels).zip(ready.drain(..frames)) {
            frame.fill(T::from_sample(sample));
        }
    };
    let error = move |error: cpal::Error| {
        if ends(&error) {
            failed.broken();
        }
    };
    Ok(device.build_output_stream::<T, _, _>(config.config(), give, error, None)?)
}
