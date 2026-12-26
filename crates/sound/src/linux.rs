//! Linux: the sound server (PipeWire or PulseAudio) over its socket. It converts between its devices' formats and ours, and
//! moves a stream to another device by itself when the person chooses one in the system's settings.

use std::ffi::CString;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crewcraft_audio::{FRAME_SAMPLES, SAMPLE_RATE};
use futures_executor::block_on;
use pulseaudio::protocol::stream::{BufferAttr, StreamFlags};
use pulseaudio::protocol::{
    ChannelMap, DEFAULT_SINK, DEFAULT_SOURCE, PlaybackStreamParams, Prop, Props, ProtocolError, PulseError, RecordStreamParams, SampleFormat,
    SampleSpec,
};
use pulseaudio::{AsPlaybackSource, Client, ClientError, PlaybackStream, RecordStream};

use crate::queue::Queue;
use crate::{Device, Devices, Error};

/// How long the sound server may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);
const BYTES: usize = size_of::<f32>();

#[derive(Debug, Clone)]
pub(crate) struct Backend {
    app: CString,
    socket: Option<PathBuf>,
}

/// An open stream, with the connection it runs over.
pub(crate) enum Stream {
    Microphone { _stream: RecordStream, _client: Client },
    Speaker { _stream: PlaybackStream, _client: Client },
}

impl From<ClientError> for Error {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::ServerUnavailable
            | ClientError::Io(_)
            | ClientError::Disconnected
            | ClientError::Protocol(ProtocolError::Io(_) | ProtocolError::Timeout) => Self::NoSoundSystem,
            // Before the connection stands and after it, the same refusal comes in two forms.
            ClientError::ServerError(refused) | ClientError::Protocol(ProtocolError::ServerError(refused)) => match refused {
                PulseError::NoEntity => Self::NoDevice,
                PulseError::AccessDenied | PulseError::AuthKey => Self::Denied,
                other => Self::Other(format!("{other:?}")),
            },
            other => Self::Other(other.to_string()),
        }
    }
}

/// `work` on a thread of its own, for a server that takes a connection and then says nothing.
fn within<T: Send + 'static>(work: impl FnOnce() -> Result<T, Error> + Send + 'static) -> Result<T, Error> {
    let (done, answer) = mpsc::channel();
    let run = move || {
        let _ = done.send(work());
    };
    std::thread::Builder::new().name("sound server".into()).spawn(run).map_err(|error| Error::Other(error.to_string()))?;
    answer.recv_timeout(PATIENCE).unwrap_or(Err(Error::NoSoundSystem))
}

fn name(id: Option<&str>, default: &std::ffi::CStr) -> Result<CString, Error> {
    id.map_or_else(|| Ok(default.to_owned()), |id| CString::new(id).map_err(|_| Error::NoDevice))
}

fn spec() -> SampleSpec {
    SampleSpec { format: SampleFormat::Float32Le, channels: 1, sample_rate: SAMPLE_RATE }
}

/// `frames` of 20 ms, in bytes.
fn bytes(frames: f32) -> u32 {
    (frames * (FRAME_SAMPLES * BYTES) as f32) as u32
}

impl Backend {
    pub(crate) fn new(app: &str) -> Self {
        Self { app: CString::new(app).unwrap_or_default(), socket: None }
    }

    pub(crate) fn at(app: &str, socket: &Path) -> Self {
        Self { socket: Some(socket.to_owned()), ..Self::new(app) }
    }

    fn connect(&self) -> Result<Client, Error> {
        let socket = self.socket.clone().or_else(pulseaudio::socket_path_from_env).ok_or(Error::NoSoundSystem)?;
        let socket = UnixStream::connect(socket).map_err(|_| Error::NoSoundSystem)?;
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
        Ok(Client::new_unix(&self.app, socket, cookie)?)
    }

    /// The system turns other sound down, or takes echo out, for a stream that says it is a call.
    fn props(&self) -> Props {
        let mut props = Props::new();
        props.set(Prop::MediaName, &self.app);
        props.set(Prop::MediaRole, c"phone");
        props
    }

    pub(crate) fn devices(&self) -> Result<Devices, Error> {
        let backend = self.clone();
        within(move || {
            let client = backend.connect()?;
            let device = |id: CString, name: Option<CString>| {
                let id = id.to_string_lossy().into_owned();
                Device { name: name.map_or_else(|| id.clone(), |name| name.to_string_lossy().into_owned()), id }
            };
            // A "monitor" is what a speaker plays, offered as if it were a microphone.
            let sources = block_on(client.list_sources())?.into_iter().filter(|source| source.monitor_of_sink_index.is_none());
            Ok(Devices {
                microphones: sources.map(|source| device(source.name, source.description)).collect(),
                speakers: block_on(client.list_sinks())?.into_iter().map(|sink| device(sink.name, sink.description)).collect(),
            })
        })
    }

    pub(crate) fn microphone(&self, id: Option<&str>, queue: Queue) -> Result<Stream, Error> {
        let (backend, source) = (self.clone(), name(id, DEFAULT_SOURCE)?);
        within(move || {
            let client = backend.connect()?;
            let params = RecordStreamParams {
                sample_spec: spec(),
                channel_map: ChannelMap::mono(),
                source_name: Some(source),
                buffer_attr: BufferAttr { fragment_size: bytes(0.5), ..Default::default() },
                flags: StreamFlags { adjust_latency: true, ..Default::default() },
                props: backend.props(),
                ..Default::default()
            };
            // Pieces of the stream need not end where a sample does.
            let mut rest: Vec<u8> = Vec::new();
            let take = move |piece: &[u8]| {
                rest.extend_from_slice(piece);
                let (samples, left) = rest.as_chunks::<BYTES>();
                queue.push(samples.iter().map(|sample| f32::from_le_bytes(*sample)));
                rest = left.to_vec();
                queue.alive();
            };
            let stream = block_on(client.create_record_stream(params, take))?;
            Ok(Stream::Microphone { _stream: stream, _client: client })
        })
    }

    pub(crate) fn speaker(&self, id: Option<&str>, queue: Queue) -> Result<Stream, Error> {
        let (backend, sink) = (self.clone(), name(id, DEFAULT_SINK)?);
        within(move || {
            let client = backend.connect()?;
            let params = PlaybackStreamParams {
                sample_spec: spec(),
                channel_map: ChannelMap::mono(),
                sink_name: Some(sink),
                buffer_attr: BufferAttr {
                    target_length: bytes(2.0),
                    pre_buffering: bytes(1.0),
                    minimum_request_length: bytes(0.5),
                    ..Default::default()
                },
                flags: StreamFlags { adjust_latency: true, ..Default::default() },
                props: backend.props(),
                ..Default::default()
            };
            let give = move |piece: &mut [u8]| {
                queue.alive();
                let (samples, _) = piece.as_chunks_mut::<BYTES>();
                let sound = queue.fill(samples.len());
                samples.iter_mut().zip(&sound).for_each(|(bytes, sample)| *bytes = sample.to_le_bytes());
                samples.len() * BYTES
            };
            let stream = block_on(client.create_playback_stream(params, give.as_playback_source()))?;
            Ok(Stream::Speaker { _stream: stream, _client: client })
        })
    }
}
