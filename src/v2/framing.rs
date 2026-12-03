//! The 16-byte UTP2 framing layer (SPEC-V2 §4.2).
//!
//! Control frames travel on stream 0 with no flags. Data frames carry a
//! stream number and may end (`END`) or abort (`ABORT`) their stream. Every
//! data frame is at most 1 MiB whatever the delivery mode, so a reader never
//! has to switch allocation limits.

use std::io::{self, ErrorKind};

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAGIC: &[u8; 4] = b"UTP2";
pub const HEADER_LEN: usize = 16;
/// Control payloads keep the v1 bounds.
pub const MAX_CONTROL_BYTES: u32 = 1_048_576;
/// Every data frame, complete or incremental.
pub const MAX_DATA_FRAME_BYTES: u32 = 1_048_576;

const FLAG_END: u8 = 0b01;
const FLAG_ABORT: u8 = 0b10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FrameKind {
    Control = 0x01,
    Data = 0x02,
}

/// How a data frame relates to the end of its stream.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Ending {
    /// More frames may follow on the stream.
    #[default]
    Open,
    /// The stream's last frame; its payload may be empty.
    End,
    /// The stream ends incomplete; the payload is empty.
    Abort,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    pub ending: Ending,
    /// 0 for control frames, at least 1 for data frames.
    pub stream: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn control(payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: FrameKind::Control,
            ending: Ending::Open,
            stream: 0,
            payload: payload.into(),
        }
    }

    pub fn data(stream: u32, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: FrameKind::Data,
            ending: Ending::Open,
            stream,
            payload: payload.into(),
        }
    }

    /// The last frame of a stream, optionally carrying its final bytes.
    pub fn end(stream: u32, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            ending: Ending::End,
            ..Self::data(stream, payload)
        }
    }

    pub fn abort(stream: u32) -> Self {
        Self {
            ending: Ending::Abort,
            ..Self::data(stream, Vec::new())
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        validate(self.kind, self.ending, self.stream, self.payload.len())?;
        let length = u32::try_from(self.payload.len()).map_err(|_| FrameError::LengthOverflow)?;
        let flags = match self.ending {
            Ending::Open => 0,
            Ending::End => FLAG_END,
            Ending::Abort => FLAG_ABORT,
        };
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.extend_from_slice(MAGIC);
        bytes.push(self.kind as u8);
        bytes.push(flags);
        bytes.extend_from_slice(&[0, 0]);
        bytes.extend_from_slice(&self.stream.to_be_bytes());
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
    #[error("invalid frame flags 0x{0:02x}")]
    BadFlags(u8),
    #[error("reserved frame bytes must be zero")]
    NonzeroReserved,
    #[error("control frames use stream 0 and no flags")]
    BadControlFrame,
    #[error("data frames use a stream number of at least 1")]
    DataOnStreamZero,
    #[error("an ABORT frame has no payload")]
    AbortWithPayload,
    #[error("a data frame without END or ABORT carries at least one byte")]
    EmptyData,
    #[error("control payload length must be in 2..={MAX_CONTROL_BYTES}")]
    InvalidControlLength,
    #[error("data payload length {0} exceeds {MAX_DATA_FRAME_BYTES}")]
    DataTooLarge(usize),
    #[error("payload length cannot be represented by the frame header")]
    LengthOverflow,
}

/// Reads one frame. `Ok(None)` means clean EOF on a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<Frame>, FrameError> {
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
    let kind = match header[4] {
        0x01 => FrameKind::Control,
        0x02 => FrameKind::Data,
        other => return Err(FrameError::UnknownKind(other)),
    };
    let ending = match header[5] {
        0 => Ending::Open,
        FLAG_END => Ending::End,
        FLAG_ABORT => Ending::Abort,
        other => return Err(FrameError::BadFlags(other)),
    };
    if header[6] != 0 || header[7] != 0 {
        return Err(FrameError::NonzeroReserved);
    }
    let stream = u32::from_be_bytes(header[8..12].try_into().expect("fixed header"));
    let length = u32::from_be_bytes(header[12..16].try_into().expect("fixed header")) as usize;
    // Validated before allocating the payload.
    validate(kind, ending, stream, length)?;

    let mut payload = vec![0; length];
    read_exact_or_truncated(reader, &mut payload).await?;
    Ok(Some(Frame {
        kind,
        ending,
        stream,
        payload,
    }))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &Frame,
) -> Result<(), FrameError> {
    let bytes = frame.encode()?;
    writer.write_all(&bytes).await.map_err(FrameError::Io)?;
    writer.flush().await.map_err(FrameError::Io)
}

fn validate(kind: FrameKind, ending: Ending, stream: u32, length: usize) -> Result<(), FrameError> {
    match kind {
        FrameKind::Control => {
            if stream != 0 || ending != Ending::Open {
                return Err(FrameError::BadControlFrame);
            }
            if !(2..=MAX_CONTROL_BYTES as usize).contains(&length) {
                return Err(FrameError::InvalidControlLength);
            }
        }
        FrameKind::Data => {
            if stream == 0 {
                return Err(FrameError::DataOnStreamZero);
            }
            if length > MAX_DATA_FRAME_BYTES as usize {
                return Err(FrameError::DataTooLarge(length));
            }
            match ending {
                Ending::Abort if length != 0 => return Err(FrameError::AbortWithPayload),
                Ending::Open if length == 0 => return Err(FrameError::EmptyData),
                _ => {}
            }
        }
    }
    Ok(())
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
    use super::*;

    async fn decode(bytes: &[u8]) -> Result<Option<Frame>, FrameError> {
        read_frame(&mut &bytes[..]).await
    }

    fn header(kind: u8, flags: u8, reserved: [u8; 2], stream: u32, length: u32) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&[kind, flags]);
        bytes.extend_from_slice(&reserved);
        bytes.extend_from_slice(&stream.to_be_bytes());
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes
    }

    #[tokio::test]
    async fn every_frame_shape_round_trips() {
        for frame in [
            Frame::control(br#"{"kind":"event"}"#.to_vec()),
            Frame::data(1, vec![1, 2, 3]),
            Frame::end(3, vec![4]),
            Frame::end(5, Vec::new()),
            Frame::abort(7),
            Frame::data(u32::MAX, vec![0; MAX_DATA_FRAME_BYTES as usize]),
        ] {
            let bytes = frame.encode().unwrap();
            assert_eq!(decode(&bytes).await.unwrap(), Some(frame));
        }
    }

    #[test]
    fn header_layout_is_exact() {
        let bytes = Frame::end(0x0102_0304, vec![9]).encode().unwrap();
        assert_eq!(
            bytes,
            [
                b'U', b'T', b'P', b'2', 0x02, 0x01, 0, 0, 1, 2, 3, 4, 0, 0, 0, 1, 9
            ]
        );
    }

    #[tokio::test]
    async fn clean_eof_is_none_and_partial_header_is_truncated() {
        assert!(decode(&[]).await.unwrap().is_none());
        let bytes = Frame::data(1, vec![1]).encode().unwrap();
        assert!(matches!(
            decode(&bytes[..10]).await,
            Err(FrameError::Truncated)
        ));
        assert!(matches!(
            decode(&bytes[..HEADER_LEN]).await,
            Err(FrameError::Truncated)
        ));
    }

    #[tokio::test]
    async fn invalid_headers_are_fatal_before_allocation() {
        type Check = fn(&FrameError) -> bool;
        let cases: Vec<(Vec<u8>, Check)> = vec![
            (
                {
                    let mut bytes = header(1, 0, [0, 0], 0, 2);
                    bytes[3] = b'1';
                    bytes
                },
                |error| matches!(error, FrameError::BadMagic),
            ),
            (header(3, 0, [0, 0], 1, 1), |error| {
                matches!(error, FrameError::UnknownKind(3))
            }),
            (header(2, 0b11, [0, 0], 1, 0), |error| {
                matches!(error, FrameError::BadFlags(3))
            }),
            (header(2, 0b100, [0, 0], 1, 1), |error| {
                matches!(error, FrameError::BadFlags(4))
            }),
            (header(2, 0, [0, 1], 1, 1), |error| {
                matches!(error, FrameError::NonzeroReserved)
            }),
            (header(1, 0, [0, 0], 1, 2), |error| {
                matches!(error, FrameError::BadControlFrame)
            }),
            (header(1, FLAG_END, [0, 0], 0, 2), |error| {
                matches!(error, FrameError::BadControlFrame)
            }),
            (header(1, 0, [0, 0], 0, 1), |error| {
                matches!(error, FrameError::InvalidControlLength)
            }),
            (header(2, 0, [0, 0], 0, 1), |error| {
                matches!(error, FrameError::DataOnStreamZero)
            }),
            (header(2, FLAG_ABORT, [0, 0], 1, 1), |error| {
                matches!(error, FrameError::AbortWithPayload)
            }),
            (header(2, 0, [0, 0], 1, 0), |error| {
                matches!(error, FrameError::EmptyData)
            }),
            // A hostile length is refused from the header alone.
            (header(2, 0, [0, 0], 1, u32::MAX), |error| {
                matches!(error, FrameError::DataTooLarge(_))
            }),
            (header(1, 0, [0, 0], 0, MAX_CONTROL_BYTES + 1), |error| {
                matches!(error, FrameError::InvalidControlLength)
            }),
        ];
        for (bytes, check) in cases {
            let error = decode(&bytes).await.unwrap_err();
            assert!(check(&error), "unexpected error: {error}");
        }
    }

    #[test]
    fn invalid_frames_are_not_encoded() {
        assert!(Frame::data(0, vec![1]).encode().is_err());
        assert!(Frame::data(1, Vec::new()).encode().is_err());
        assert!(
            Frame {
                payload: vec![1],
                ..Frame::abort(1)
            }
            .encode()
            .is_err()
        );
        assert!(
            Frame {
                stream: 1,
                ..Frame::control(b"{}".to_vec())
            }
            .encode()
            .is_err()
        );
    }
}
