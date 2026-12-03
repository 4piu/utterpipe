//! Stream bookkeeping for one direction of a session (SPEC-V2 §5–6).
//!
//! [`Inbound`] is the receiving side: it checks every rule a sender must
//! follow (numbering, open before data, credit, END/ABORT, complete size) and
//! hands out credit. [`Outbound`] is the sending side: it numbers streams and
//! tracks how much credit is left. Neither does I/O.

use std::collections::BTreeMap;

use thiserror::Error;

use super::framing::{Ending, Frame, FrameKind};
use super::message::{MAX_CREDIT_GRANT, StreamContent, StreamCreditParams, StreamOpenParams};

/// Which side of the session allocates a stream's number (§5.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    /// Odd numbers: 1, 3, 5, …
    Provider,
    /// Even numbers: 2, 4, 6, …
    Host,
}

impl Side {
    fn first(self) -> u32 {
        match self {
            Self::Provider => 1,
            Self::Host => 2,
        }
    }
}

/// A stream rule broken by the sender. Every one is fatal to the session.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum StreamError {
    #[error("stream {stream} opened out of order; expected {expected}")]
    OutOfOrder { stream: u32, expected: u32 },
    #[error("stream numbers are exhausted")]
    Exhausted,
    #[error("stream content type `{0}` was not negotiated")]
    UnknownContent(String),
    #[error("data for stream {0}, which is not open")]
    NotOpen(u32),
    #[error("stream {stream} exceeded its credit by {over} bytes")]
    CreditExceeded { stream: u32, over: u64 },
    #[error("stream {stream} carried {received} bytes but announced {announced}")]
    LengthMismatch {
        stream: u32,
        announced: u64,
        received: u64,
    },
    #[error("credit grant must be 1..={MAX_CREDIT_GRANT} bytes")]
    BadGrant,
    #[error("request `{0}` ended while one of its streams was open")]
    EndedWithOpenStream(String),
    #[error("not a data frame")]
    NotData,
}

/// What a data frame did to its stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Delivery {
    /// Bytes for the stream; more may follow.
    Data { stream: u32, bytes: Vec<u8> },
    /// The stream completed; `bytes` are its last (possibly none).
    Ended { stream: u32, bytes: Vec<u8> },
    /// The stream ended incomplete; discard what it delivered.
    Aborted { stream: u32 },
}

#[derive(Clone, Debug)]
struct InboundStream {
    request_id: String,
    announced: Option<u64>,
    received: u64,
    /// Bytes the sender may still send.
    credit: u64,
}

/// The receiving side of one direction.
#[derive(Debug)]
pub struct Inbound {
    next: u32,
    window: u32,
    /// Content types the session may carry: `audio`, plus extension types.
    content_types: Vec<String>,
    open: BTreeMap<u32, InboundStream>,
}

impl Inbound {
    /// Streams numbered by `sender`, each starting with `window` credit.
    pub fn new(sender: Side, window: u32) -> Self {
        Self {
            next: sender.first(),
            window,
            content_types: vec![StreamContent::AUDIO.to_owned()],
            open: BTreeMap::new(),
        }
    }

    /// Allow a content type a negotiated extension defines.
    pub fn allow_content(&mut self, content_type: impl Into<String>) {
        self.content_types.push(content_type.into());
    }

    /// A `stream.open` from the sender. The caller checks the content
    /// against the request (e.g. [`StreamContent::check_audio`]).
    pub fn open(&mut self, params: &StreamOpenParams) -> Result<(), StreamError> {
        if params.stream != self.next {
            return Err(StreamError::OutOfOrder {
                stream: params.stream,
                expected: self.next,
            });
        }
        if !self.content_types.contains(&params.content.content_type) {
            return Err(StreamError::UnknownContent(
                params.content.content_type.clone(),
            ));
        }
        self.next = self.next.checked_add(2).ok_or(StreamError::Exhausted)?;
        self.open.insert(
            params.stream,
            InboundStream {
                request_id: params.request_id.clone(),
                announced: params.content.byte_length,
                received: 0,
                credit: u64::from(self.window),
            },
        );
        Ok(())
    }

    /// A data frame from the sender.
    pub fn accept(&mut self, frame: Frame) -> Result<Delivery, StreamError> {
        if frame.kind != FrameKind::Data {
            return Err(StreamError::NotData);
        }
        let stream = frame.stream;
        let state = self
            .open
            .get_mut(&stream)
            .ok_or(StreamError::NotOpen(stream))?;
        let length = frame.payload.len() as u64;
        if length > state.credit {
            return Err(StreamError::CreditExceeded {
                stream,
                over: length - state.credit,
            });
        }
        state.credit -= length;
        state.received += length;
        if let Some(announced) = state.announced
            && state.received > announced
        {
            return Err(StreamError::LengthMismatch {
                stream,
                announced,
                received: state.received,
            });
        }
        match frame.ending {
            Ending::Open => Ok(Delivery::Data {
                stream,
                bytes: frame.payload,
            }),
            Ending::End => {
                let state = self.open.remove(&stream).expect("checked above");
                if let Some(announced) = state.announced
                    && state.received != announced
                {
                    return Err(StreamError::LengthMismatch {
                        stream,
                        announced,
                        received: state.received,
                    });
                }
                Ok(Delivery::Ended {
                    stream,
                    bytes: frame.payload,
                })
            }
            Ending::Abort => {
                self.open.remove(&stream);
                Ok(Delivery::Aborted { stream })
            }
        }
    }

    /// Give a stream more credit. Returns the `stream.credit` params to
    /// send, or `None` when the stream has already ended (nothing to send).
    pub fn grant(
        &mut self,
        stream: u32,
        bytes: u32,
    ) -> Result<Option<StreamCreditParams>, StreamError> {
        if !(1..=MAX_CREDIT_GRANT).contains(&bytes) {
            return Err(StreamError::BadGrant);
        }
        Ok(self.open.get_mut(&stream).map(|state| {
            state.credit += u64::from(bytes);
            StreamCreditParams { stream, bytes }
        }))
    }

    /// Credit the sender still has on a stream.
    pub fn credit(&self, stream: u32) -> Option<u64> {
        self.open.get(&stream).map(|state| state.credit)
    }

    /// A request's terminal response arrived: none of its streams may still
    /// be open (§5.3).
    pub fn request_ended(&self, request_id: &str) -> Result<(), StreamError> {
        if self
            .open
            .values()
            .any(|state| state.request_id == request_id)
        {
            return Err(StreamError::EndedWithOpenStream(request_id.to_owned()));
        }
        Ok(())
    }

    pub fn is_open(&self, stream: u32) -> bool {
        self.open.contains_key(&stream)
    }
}

/// The sending side of one direction.
#[derive(Debug)]
pub struct Outbound {
    next: u32,
    window: u32,
    credit: BTreeMap<u32, u64>,
}

impl Outbound {
    pub fn new(sender: Side, window: u32) -> Self {
        Self {
            next: sender.first(),
            window,
            credit: BTreeMap::new(),
        }
    }

    /// Number a new stream; send `stream.open` with it before any data.
    pub fn open(
        &mut self,
        request_id: impl Into<String>,
        content: StreamContent,
    ) -> Result<StreamOpenParams, StreamError> {
        let stream = self.next;
        self.next = self.next.checked_add(2).ok_or(StreamError::Exhausted)?;
        self.credit.insert(stream, u64::from(self.window));
        Ok(StreamOpenParams {
            stream,
            request_id: request_id.into(),
            content,
        })
    }

    /// Bytes that may be sent on a stream now.
    pub fn available(&self, stream: u32) -> u64 {
        self.credit.get(&stream).copied().unwrap_or(0)
    }

    /// Record bytes sent. Sending past the credit is a bug in the caller.
    pub fn spend(&mut self, stream: u32, bytes: u64) -> Result<(), StreamError> {
        let credit = self
            .credit
            .get_mut(&stream)
            .ok_or(StreamError::NotOpen(stream))?;
        if bytes > *credit {
            return Err(StreamError::CreditExceeded {
                stream,
                over: bytes - *credit,
            });
        }
        *credit -= bytes;
        Ok(())
    }

    /// A `stream.credit` from the receiver. Grants for ended streams are
    /// ignored (§6).
    pub fn credited(&mut self, params: &StreamCreditParams) -> Result<(), StreamError> {
        if !(1..=MAX_CREDIT_GRANT).contains(&params.bytes) {
            return Err(StreamError::BadGrant);
        }
        if let Some(credit) = self.credit.get_mut(&params.stream) {
            *credit += u64::from(params.bytes);
        }
        Ok(())
    }

    /// The stream sent `END` or `ABORT`.
    pub fn close(&mut self, stream: u32) {
        self.credit.remove(&stream);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{AudioDelivery, DeliveryMode};

    fn delivery(mode: DeliveryMode) -> AudioDelivery {
        AudioDelivery {
            mode,
            format: "audio/mpeg".into(),
        }
    }

    fn open(stream: u32, request: &str, byte_length: Option<u64>) -> StreamOpenParams {
        let mode = if byte_length.is_some() {
            DeliveryMode::Complete
        } else {
            DeliveryMode::Incremental
        };
        StreamOpenParams {
            stream,
            request_id: request.into(),
            content: StreamContent::audio(&delivery(mode), None, byte_length),
        }
    }

    #[test]
    fn streams_open_in_order_with_their_sides_parity() {
        let mut inbound = Inbound::new(Side::Provider, 64);
        assert_eq!(
            inbound.open(&open(3, "a", None)),
            Err(StreamError::OutOfOrder {
                stream: 3,
                expected: 1
            })
        );
        inbound.open(&open(1, "a", None)).unwrap();
        inbound.open(&open(3, "b", None)).unwrap();
        assert!(inbound.open(&open(4, "c", None)).is_err());

        let mut host = Inbound::new(Side::Host, 64);
        assert!(host.open(&open(1, "a", None)).is_err());
        host.allow_content("text");
        let mut text = open(2, "a", None);
        text.content.content_type = "text".into();
        host.open(&text).unwrap();

        let mut unknown = open(1, "a", None);
        unknown.content.content_type = "video".into();
        assert_eq!(
            Inbound::new(Side::Provider, 64).open(&unknown),
            Err(StreamError::UnknownContent("video".into()))
        );
    }

    #[test]
    fn interleaved_streams_deliver_independently() {
        let mut inbound = Inbound::new(Side::Provider, 64);
        inbound.open(&open(1, "a", None)).unwrap();
        inbound.open(&open(3, "b", Some(3))).unwrap();
        assert_eq!(
            inbound.accept(Frame::data(1, vec![1])).unwrap(),
            Delivery::Data {
                stream: 1,
                bytes: vec![1]
            }
        );
        assert_eq!(
            inbound.accept(Frame::data(3, vec![2, 2])).unwrap(),
            Delivery::Data {
                stream: 3,
                bytes: vec![2, 2]
            }
        );
        assert_eq!(
            inbound.accept(Frame::abort(1)).unwrap(),
            Delivery::Aborted { stream: 1 }
        );
        assert_eq!(
            inbound.accept(Frame::end(3, vec![3])).unwrap(),
            Delivery::Ended {
                stream: 3,
                bytes: vec![3]
            }
        );
        assert_eq!(
            inbound.accept(Frame::data(3, vec![4])),
            Err(StreamError::NotOpen(3)),
            "nothing after END"
        );
        inbound.request_ended("a").unwrap();
        inbound.request_ended("b").unwrap();
    }

    #[test]
    fn complete_streams_carry_exactly_their_announced_size() {
        let mut inbound = Inbound::new(Side::Provider, 64);
        inbound.open(&open(1, "a", Some(4))).unwrap();
        inbound.accept(Frame::data(1, vec![0; 3])).unwrap();
        assert_eq!(
            inbound.accept(Frame::end(1, Vec::new())),
            Err(StreamError::LengthMismatch {
                stream: 1,
                announced: 4,
                received: 3
            })
        );

        let mut inbound = Inbound::new(Side::Provider, 64);
        inbound.open(&open(1, "a", Some(2))).unwrap();
        assert!(matches!(
            inbound.accept(Frame::data(1, vec![0; 3])),
            Err(StreamError::LengthMismatch { .. })
        ));
    }

    #[test]
    fn credit_bounds_each_stream_separately() {
        let mut inbound = Inbound::new(Side::Provider, 4);
        inbound.open(&open(1, "a", None)).unwrap();
        inbound.open(&open(3, "b", None)).unwrap();
        inbound.accept(Frame::data(1, vec![0; 4])).unwrap();
        assert_eq!(inbound.credit(1), Some(0));
        assert_eq!(inbound.credit(3), Some(4), "the other stream is untouched");
        assert_eq!(
            inbound.accept(Frame::data(1, vec![0])),
            Err(StreamError::CreditExceeded { stream: 1, over: 1 })
        );

        let mut inbound = Inbound::new(Side::Provider, 4);
        inbound.open(&open(1, "a", None)).unwrap();
        assert_eq!(
            inbound.grant(1, 6).unwrap(),
            Some(StreamCreditParams {
                stream: 1,
                bytes: 6
            })
        );
        inbound.accept(Frame::data(1, vec![0; 10])).unwrap();
        assert!(inbound.grant(1, 0).is_err());
        inbound.accept(Frame::end(1, Vec::new())).unwrap();
        assert_eq!(
            inbound.grant(1, 5).unwrap(),
            None,
            "ended streams get no credit"
        );
    }

    #[test]
    fn a_request_cannot_end_before_its_streams() {
        let mut inbound = Inbound::new(Side::Provider, 64);
        inbound.open(&open(1, "a", None)).unwrap();
        assert_eq!(
            inbound.request_ended("a"),
            Err(StreamError::EndedWithOpenStream("a".into()))
        );
        inbound.request_ended("b").unwrap();
    }

    #[test]
    fn the_sender_spends_only_its_credit() {
        let mut outbound = Outbound::new(Side::Provider, 4);
        let first = outbound
            .open(
                "a",
                StreamContent::audio(&delivery(DeliveryMode::Incremental), None, None),
            )
            .unwrap();
        let second = outbound
            .open(
                "b",
                StreamContent::audio(&delivery(DeliveryMode::Incremental), None, None),
            )
            .unwrap();
        assert_eq!((first.stream, second.stream), (1, 3));
        outbound.spend(1, 4).unwrap();
        assert_eq!(outbound.available(1), 0);
        assert!(outbound.spend(1, 1).is_err());
        outbound
            .credited(&StreamCreditParams {
                stream: 1,
                bytes: 8,
            })
            .unwrap();
        assert_eq!(outbound.available(1), 8);
        outbound.close(1);
        outbound
            .credited(&StreamCreditParams {
                stream: 1,
                bytes: 8,
            })
            .unwrap();
        assert_eq!(outbound.available(1), 0, "late grants are ignored");
        assert_eq!(
            Outbound::new(Side::Host, 1)
                .open(
                    "x",
                    StreamContent::audio(&delivery(DeliveryMode::Incremental), None, None)
                )
                .unwrap()
                .stream,
            2
        );
    }
}
