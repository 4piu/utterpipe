//! Protocol v2 (docs/SPEC-V2.md): UTP2 framing, typed and flow-controlled
//! streams, negotiated extensions, and operation slots.
//!
//! Control payloads are v1's JSON envelopes ([`crate::message`]); this
//! module adds what v2 changes. The opening `protocol.hello` exchange stays
//! in UTP1 framing in every major ([`crate::framing`]).

pub mod framing;
pub mod message;
pub mod stream;

pub mod conformance;
pub mod fake;
