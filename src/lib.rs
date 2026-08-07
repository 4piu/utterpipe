//! Protocol primitives and reference tooling for `UtterPipe` v2.

pub mod audio;
pub mod client;
pub mod fake;
pub mod framing;
pub mod json;
pub mod message;
pub mod schema;
pub mod store;

pub use framing::{Frame, FrameKind, Limits};
pub use message::{ErrorCode, Event, ProtocolError, Request, Response};

/// Protocol identifier used in every v2 handshake.
pub const PROTOCOL_ID: &str = "utterpipe.tts";
/// The only protocol major implemented by this crate.
pub const PROTOCOL_MAJOR: u32 = 2;
/// The utterance-options schema profile implemented by this crate.
pub const UTTERANCE_SCHEMA_PROFILE: &str = "utterpipe.utterance-options/1";
