//! The 12-byte UTP1 framing layer.

use std::io::{self, ErrorKind};

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAGIC: &[u8; 4] = b"UTP1";
const HEADER_LEN: usize = 12;
pub const MAX_CONTROL_BYTES: u32 = 1_048_576;
pub const PROTOCOL_MAX_AUDIO_BYTES: u32 = 268_435_456;
pub const MAX_INCREMENTAL_AUDIO_FRAME_BYTES: u32 = 1_048_576;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FrameKind {
    Control = 0x01,
    Audio = 0x02,
}

impl TryFrom<u8> for FrameKind {
    type Error = FrameError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Control),
            0x02 => Ok(Self::Audio),
            other => Err(FrameError::UnknownKind(other)),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_control_bytes: u32,
    pub max_audio_bytes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_control_bytes: MAX_CONTROL_BYTES,
            max_audio_bytes: PROTOCOL_MAX_AUDIO_BYTES,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn control(payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: FrameKind::Control,
            payload: payload.into(),
        }
    }

    pub fn audio(payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: FrameKind::Audio,
            payload: payload.into(),
        }
    }

    pub fn encode(&self, limits: Limits) -> Result<Vec<u8>, FrameError> {
        validate_length(self.kind, self.payload.len(), limits)?;
        let length = u32::try_from(self.payload.len()).map_err(|_| FrameError::LengthOverflow)?;
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.extend_from_slice(MAGIC);
        bytes.push(self.kind as u8);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(&self.payload);
        Ok(bytes)
    }
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("I/O error: {0}")]
    Io(#[source] io::Error),
    #[error("EOF within a frame")]
    Truncated,
    #[error("invalid frame magic")]
    BadMagic,
    #[error("unknown frame kind 0x{0:02x}")]
    UnknownKind(u8),
    #[error("frame flags must be zero")]
    NonzeroFlags,
    #[error("reserved frame bytes must be zero")]
    NonzeroReserved,
    #[error("control payload length must be in 2..={MAX_CONTROL_BYTES}")]
    InvalidControlLength,
    #[error("audio payload must be nonempty")]
    EmptyAudio,
    #[error("{kind:?} payload length {length} exceeds limit {limit}")]
    TooLarge {
        kind: FrameKind,
        length: usize,
        limit: u32,
    },
    #[error("payload length cannot be represented by the frame header")]
    LengthOverflow,
}

/// Reads one frame. `Ok(None)` means clean EOF on a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    limits: Limits,
) -> Result<Option<Frame>, FrameError> {
    let mut header = [0_u8; HEADER_LEN];
    match reader.read(&mut header[..1]).await {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(error) => return Err(FrameError::Io(error)),
    }
    read_exact_or_truncated(reader, &mut header[1..]).await?;

    if &header[..4] != MAGIC {
        return Err(FrameError::BadMagic);
    }
    let kind = FrameKind::try_from(header[4])?;
    if header[5] != 0 {
        return Err(FrameError::NonzeroFlags);
    }
    if header[6] != 0 || header[7] != 0 {
        return Err(FrameError::NonzeroReserved);
    }
    let length = u32::from_be_bytes(header[8..12].try_into().expect("fixed header")) as usize;
    validate_length(kind, length, limits)?;

    let mut payload = vec![0; length];
    read_exact_or_truncated(reader, &mut payload).await?;
    Ok(Some(Frame { kind, payload }))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &Frame,
    limits: Limits,
) -> Result<(), FrameError> {
    let bytes = frame.encode(limits)?;
    writer.write_all(&bytes).await.map_err(FrameError::Io)?;
    writer.flush().await.map_err(FrameError::Io)
}

fn validate_length(kind: FrameKind, length: usize, limits: Limits) -> Result<(), FrameError> {
    match kind {
        FrameKind::Control if !(2..=MAX_CONTROL_BYTES as usize).contains(&length) => {
            Err(FrameError::InvalidControlLength)
        }
        FrameKind::Control if length > limits.max_control_bytes.min(MAX_CONTROL_BYTES) as usize => {
            Err(FrameError::TooLarge {
                kind,
                length,
                limit: limits.max_control_bytes.min(MAX_CONTROL_BYTES),
            })
        }
        FrameKind::Audio if length == 0 => Err(FrameError::EmptyAudio),
        FrameKind::Audio
            if length > limits.max_audio_bytes.min(PROTOCOL_MAX_AUDIO_BYTES) as usize =>
        {
            Err(FrameError::TooLarge {
                kind,
                length,
                limit: limits.max_audio_bytes.min(PROTOCOL_MAX_AUDIO_BYTES),
            })
        }
        _ => Ok(()),
    }
}

async fn read_exact_or_truncated<R: AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut [u8],
) -> Result<(), FrameError> {
    reader
        .read_exact(buffer)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.kind() == ErrorKind::UnexpectedEof {
                FrameError::Truncated
            } else {
                FrameError::Io(error)
            }
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::message::Request;

    #[tokio::test]
    async fn round_trip_partial_reads() {
        let frame = Frame::control(br#"{"kind":"request"}"#.to_vec());
        let bytes = frame.encode(Limits::default()).unwrap();
        let mut reader = OneByteReader { bytes, position: 0 };
        assert_eq!(
            read_frame(&mut reader, Limits::default()).await.unwrap(),
            Some(frame)
        );
    }

    #[test]
    fn golden_health_request_is_stable() {
        let expected = decode_hex(include_str!("../fixtures/golden/health-request.hex"));
        let request = Request::new("h", "runtime.health", json!({})).unwrap();
        let actual = request
            .to_frame()
            .unwrap()
            .encode(Limits::default())
            .unwrap();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn adversarial_frame_fixtures_are_rejected() {
        type ErrorPredicate = fn(&FrameError) -> bool;
        let cases: &[(&str, ErrorPredicate)] = &[
            (
                include_str!("../fixtures/adversarial/bad-magic.hex"),
                |error| matches!(error, FrameError::BadMagic),
            ),
            (
                include_str!("../fixtures/adversarial/bad-kind.hex"),
                |error| matches!(error, FrameError::UnknownKind(3)),
            ),
            (
                include_str!("../fixtures/adversarial/bad-flags.hex"),
                |error| matches!(error, FrameError::NonzeroFlags),
            ),
            (
                include_str!("../fixtures/adversarial/bad-reserved.hex"),
                |error| matches!(error, FrameError::NonzeroReserved),
            ),
            (
                include_str!("../fixtures/adversarial/truncated-header.hex"),
                |error| matches!(error, FrameError::Truncated),
            ),
            (
                include_str!("../fixtures/adversarial/truncated-payload.hex"),
                |error| matches!(error, FrameError::Truncated),
            ),
            (
                include_str!("../fixtures/adversarial/oversized-control.hex"),
                |error| matches!(error, FrameError::InvalidControlLength),
            ),
        ];
        for (hex, predicate) in cases {
            let bytes = decode_hex(hex);
            let error = read_frame(&mut bytes.as_slice(), Limits::default())
                .await
                .unwrap_err();
            assert!(predicate(&error), "unexpected error: {error}");
        }
    }

    fn decode_hex(hex: &str) -> Vec<u8> {
        let hex = hex.trim();
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect()
    }

    struct OneByteReader {
        bytes: Vec<u8>,
        position: usize,
    }

    impl AsyncRead for OneByteReader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            if self.position < self.bytes.len() && buffer.remaining() > 0 {
                buffer.put_slice(&self.bytes[self.position..=self.position]);
                self.position += 1;
            }
            std::task::Poll::Ready(Ok(()))
        }
    }
}
