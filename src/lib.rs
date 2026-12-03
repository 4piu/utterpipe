//! Protocol primitives and reference tooling for UtterPipe v1, and v2
//! (draft, [`v2`]).

pub mod audio;
pub mod client;
pub mod fake;
pub mod framing;
pub mod json;
pub mod message;
pub mod schema;
pub mod store;
pub mod v2;

pub use framing::{Frame, FrameKind, Limits};
pub use message::{ErrorCode, Event, ProtocolError, Request, Response};

/// Protocol identifier used in every v1 handshake.
pub const PROTOCOL_ID: &str = "utterpipe.tts";
/// The protocol major of the v1 modules; v2 is [`v2::message::PROTOCOL_MAJOR`].
pub const PROTOCOL_MAJOR: u32 = 1;
/// The utterance-options schema profile implemented by this crate.
pub const UTTERANCE_SCHEMA_PROFILE: &str = "utterpipe.utterance-options/1";
