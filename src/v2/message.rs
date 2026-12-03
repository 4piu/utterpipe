//! v2 additions to the control messages (SPEC-V2 §5–10).
//!
//! The envelopes are v1's ([`crate::message`]); these are the members and
//! events v2 adds. A v1 message still parses with the v1 types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::message::{
    AudioDelivery, DeliveryMode, ErrorCode, HelloParams, HelloResult, ProtocolError,
    RuntimeInitializeParams, RuntimeInitializeResult,
};

pub const PROTOCOL_MAJOR: u32 = 2;
pub const FRAMING: &str = "UTP2";

pub const EVENT_STREAM_OPEN: &str = "stream.open";
pub const EVENT_STREAM_CREDIT: &str = "stream.credit";

/// `unsupported_extension` (SPEC-V2 §13).
pub const UNSUPPORTED_EXTENSION: &str = "unsupported_extension";

pub const SLOT_SYNTHESIS: &str = "synthesis";
pub const SLOT_MANAGEMENT: &str = "management";

pub const DEFAULT_STREAM_WINDOW: u32 = 262_144;
pub const MIN_STREAM_WINDOW: u32 = 65_536;
pub const MAX_STREAM_WINDOW: u32 = 16_777_216;
/// The largest single `stream.credit` grant.
pub const MAX_CREDIT_GRANT: u32 = 16_777_216;

/// Slot counts by operation class, e.g. `{"synthesis": 2}`.
pub type Slots = BTreeMap<String, u32>;

/// One extension the host offers in hello.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExtensionOffer {
    pub name: String,
    pub versions: Vec<u32>,
    #[serde(default)]
    pub required: bool,
}

/// One extension the session uses.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Extension {
    pub name: String,
    pub version: u32,
}

/// The host's hello: v1's params plus extension offers.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HelloParamsV2 {
    #[serde(flatten)]
    pub base: HelloParams,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<ExtensionOffer>,
}

/// The provider's hello result when it selects major 2.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HelloResultV2 {
    #[serde(flatten)]
    pub base: HelloResult,
    pub extensions: Vec<Extension>,
    pub required_extensions: Vec<String>,
    /// Advisory upper bounds; the grant comes at initialization.
    pub max_slots: Slots,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RuntimeInitializeParamsV2 {
    #[serde(flatten)]
    pub base: RuntimeInitializeParams,
    #[serde(default)]
    pub slots: Slots,
    #[serde(default = "default_window")]
    pub initial_stream_window_bytes: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RuntimeInitializeResultV2 {
    #[serde(flatten)]
    pub base: RuntimeInitializeResult,
    pub slots: Slots,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ManagementInitializeParamsV2 {
    pub data_dir: String,
    pub cache_dir: String,
    pub provider_options: Map<String, Value>,
    #[serde(default)]
    pub slots: Slots,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ManagementInitializeResultV2 {
    pub ready: bool,
    pub slots: Slots,
}

fn default_window() -> u32 {
    DEFAULT_STREAM_WINDOW
}

/// What a stream carries (SPEC-V2 §5.2). The core defines `audio`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StreamContent {
    #[serde(rename = "type")]
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<DeliveryMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    /// Required for complete delivery, absent for incremental.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_length: Option<u64>,
}

impl StreamContent {
    pub const AUDIO: &'static str = "audio";

    /// Audio for one synthesis. Raw PCM and WAV carry sample metadata;
    /// encoded formats omit it. Complete delivery announces its size.
    pub fn audio(
        delivery: &AudioDelivery,
        sample: Option<(u32, u16)>,
        byte_length: Option<u64>,
    ) -> Self {
        Self {
            content_type: Self::AUDIO.into(),
            mode: Some(delivery.mode),
            format: Some(delivery.format.clone()),
            sample_rate_hz: sample.map(|(rate, _)| rate),
            channels: sample.map(|(_, channels)| channels),
            byte_length,
        }
    }

    /// Checks an audio stream against the delivery its request selected.
    pub fn check_audio(&self, selected: &AudioDelivery) -> Result<(), StreamContentError> {
        if self.content_type != Self::AUDIO {
            return Err(StreamContentError("not an audio stream"));
        }
        if self.mode != Some(selected.mode) || self.format.as_deref() != Some(&selected.format) {
            return Err(StreamContentError(
                "audio stream does not match the selected delivery",
            ));
        }
        let needs_sample = needs_sample_metadata(&selected.format);
        let has_sample = self.sample_rate_hz.is_some() && self.channels.is_some();
        let has_any_sample = self.sample_rate_hz.is_some() || self.channels.is_some();
        if needs_sample && !has_sample {
            return Err(StreamContentError("raw PCM and WAV need sample metadata"));
        }
        if !needs_sample && has_any_sample {
            return Err(StreamContentError("encoded formats omit sample metadata"));
        }
        if let (Some(rate), Some(channels)) = (self.sample_rate_hz, self.channels)
            && (!(8_000..=96_000).contains(&rate) || !(1..=2).contains(&channels))
        {
            return Err(StreamContentError("sample metadata is out of range"));
        }
        match (selected.mode, self.byte_length) {
            (DeliveryMode::Complete, None) => Err(StreamContentError(
                "complete delivery announces byte_length",
            )),
            (DeliveryMode::Incremental, Some(_)) => Err(StreamContentError(
                "incremental delivery has no byte_length",
            )),
            _ => Ok(()),
        }
    }
}

/// Raw PCM and WAV carry sample metadata (v1 §8.2).
pub fn needs_sample_metadata(format: &str) -> bool {
    format.starts_with("audio/pcm") || format.starts_with("audio/wav")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct StreamContentError(pub &'static str);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StreamOpenParams {
    pub stream: u32,
    pub request_id: String,
    pub content: StreamContent,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StreamCreditParams {
    pub stream: u32,
    pub bytes: u32,
}

/// A synthesis's terminal success (SPEC-V2 §10): its outcome, not its size.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SynthesisAudio {
    pub stream: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SynthesisResultV2 {
    pub audio: SynthesisAudio,
}

/// The provider's choice of extensions from the host's offers (§8.1):
/// the first offered version it implements, failing on a required one it
/// lacks or on one it requires that the host didn't offer.
pub fn negotiate_extensions(
    offers: &[ExtensionOffer],
    supported: &[Extension],
    provider_requires: &[&str],
) -> Result<Vec<Extension>, ProtocolError> {
    let mut accepted = Vec::new();
    for offer in offers {
        let version = offer.versions.iter().copied().find(|version| {
            supported
                .iter()
                .any(|known| known.name == offer.name && known.version == *version)
        });
        match version {
            Some(version) => accepted.push(Extension {
                name: offer.name.clone(),
                version,
            }),
            None if offer.required => return Err(unsupported_extension(&offer.name)),
            None => {}
        }
    }
    for required in provider_requires {
        if !accepted.iter().any(|extension| extension.name == *required) {
            return Err(unsupported_extension(required));
        }
    }
    Ok(accepted)
}

/// The grant for one class: 1 up to the host's request, capped by what the
/// provider can do (§8.2). An omitted request means 1.
pub fn grant_slots(requested: Option<u32>, provider_max: u32) -> u32 {
    requested.unwrap_or(1).clamp(1, provider_max.max(1))
}

/// Grants for exactly the classes a session has; a request for any other
/// class is `invalid_message` (§9).
pub fn grant_session_slots(requested: &Slots, available: &Slots) -> Result<Slots, ProtocolError> {
    if let Some(unknown) = requested
        .keys()
        .find(|class| !available.contains_key(*class))
    {
        let mut error = ProtocolError::new(
            ErrorCode::INVALID_MESSAGE,
            "slot class does not exist in this session",
        );
        error.details = Some(Map::from_iter([(
            "class".to_owned(),
            Value::String(unknown.clone()),
        )]));
        return Err(error);
    }
    if requested.values().any(|count| *count == 0) {
        return Err(ProtocolError::new(
            ErrorCode::INVALID_MESSAGE,
            "slot requests are at least 1",
        ));
    }
    Ok(available
        .iter()
        .map(|(class, max)| {
            (
                class.clone(),
                grant_slots(requested.get(class).copied(), *max),
            )
        })
        .collect())
}

fn unsupported_extension(name: &str) -> ProtocolError {
    let mut error =
        ProtocolError::new(UNSUPPORTED_EXTENSION, "a required extension is unsupported");
    error.details = Some(Map::from_iter([(
        "extension".to_owned(),
        Value::String(name.to_owned()),
    )]));
    error
}

/// Whether an extension name has the registered or private shape (§8.1).
pub fn valid_extension_name(name: &str) -> bool {
    let tail_ok = |tail: &str| {
        !tail.is_empty()
            && tail.len() <= 64
            && tail
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    if let Some(tail) = name.strip_prefix("utterpipe.") {
        return tail_ok(tail);
    }
    name.strip_prefix("x-")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(vendor, tail)| tail_ok(vendor) && tail_ok(tail))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn offer(name: &str, versions: &[u32], required: bool) -> ExtensionOffer {
        ExtensionOffer {
            name: name.into(),
            versions: versions.to_vec(),
            required,
        }
    }

    fn known(name: &str, version: u32) -> Extension {
        Extension {
            name: name.into(),
            version,
        }
    }

    #[test]
    fn extensions_follow_host_preference_and_required_flags() {
        let supported = [
            known("utterpipe.text-stream", 1),
            known("x-acme.lexicon", 1),
        ];
        let accepted = negotiate_extensions(
            &[
                offer("x-acme.lexicon", &[2, 1], false),
                offer("utterpipe.upload", &[1], false),
                offer("utterpipe.text-stream", &[1], true),
            ],
            &supported,
            &[],
        )
        .unwrap();
        assert_eq!(
            accepted,
            [
                known("x-acme.lexicon", 1),
                known("utterpipe.text-stream", 1)
            ]
        );

        let error = negotiate_extensions(&[offer("utterpipe.upload", &[1], true)], &supported, &[])
            .unwrap_err();
        assert_eq!(error.code.0, UNSUPPORTED_EXTENSION);
        assert_eq!(error.details.unwrap()["extension"], "utterpipe.upload");

        let error = negotiate_extensions(&[], &supported, &["x-acme.lexicon"]).unwrap_err();
        assert_eq!(error.code.0, UNSUPPORTED_EXTENSION);
    }

    #[test]
    fn slot_grants_stay_between_one_and_the_request() {
        assert_eq!(grant_slots(None, 4), 1);
        assert_eq!(grant_slots(Some(3), 4), 3);
        assert_eq!(grant_slots(Some(8), 4), 4);
        assert_eq!(grant_slots(Some(2), 0), 1);

        let available = Slots::from([(SLOT_SYNTHESIS.to_owned(), 2)]);
        let granted = grant_session_slots(&Slots::new(), &available).unwrap();
        assert_eq!(granted, Slots::from([(SLOT_SYNTHESIS.to_owned(), 1)]));
        let granted =
            grant_session_slots(&Slots::from([(SLOT_SYNTHESIS.to_owned(), 5)]), &available)
                .unwrap();
        assert_eq!(granted[SLOT_SYNTHESIS], 2);
        let error =
            grant_session_slots(&Slots::from([(SLOT_MANAGEMENT.to_owned(), 1)]), &available)
                .unwrap_err();
        assert_eq!(error.code.0, ErrorCode::INVALID_MESSAGE);
        assert!(
            grant_session_slots(&Slots::from([(SLOT_SYNTHESIS.to_owned(), 0)]), &available)
                .is_err()
        );
    }

    #[test]
    fn audio_streams_match_their_delivery() {
        let pcm = AudioDelivery {
            mode: DeliveryMode::Incremental,
            format: "audio/pcm;codec=pcm_s16le".into(),
        };
        let wav = AudioDelivery {
            mode: DeliveryMode::Complete,
            format: "audio/wav;codec=pcm_s16le".into(),
        };
        let mp3 = AudioDelivery {
            mode: DeliveryMode::Complete,
            format: "audio/mpeg".into(),
        };
        assert!(
            StreamContent::audio(&pcm, Some((24_000, 1)), None)
                .check_audio(&pcm)
                .is_ok()
        );
        assert!(
            StreamContent::audio(&pcm, None, None)
                .check_audio(&pcm)
                .is_err()
        );
        assert!(
            StreamContent::audio(&pcm, Some((24_000, 1)), Some(2))
                .check_audio(&pcm)
                .is_err()
        );
        assert!(
            StreamContent::audio(&wav, Some((24_000, 1)), Some(44))
                .check_audio(&wav)
                .is_ok()
        );
        assert!(
            StreamContent::audio(&wav, Some((24_000, 1)), None)
                .check_audio(&wav)
                .is_err()
        );
        assert!(
            StreamContent::audio(&mp3, None, Some(10))
                .check_audio(&mp3)
                .is_ok()
        );
        assert!(
            StreamContent::audio(&mp3, Some((44_100, 2)), Some(10))
                .check_audio(&mp3)
                .is_err()
        );
        assert!(
            StreamContent::audio(&mp3, None, Some(10))
                .check_audio(&wav)
                .is_err()
        );
        assert!(
            StreamContent::audio(&pcm, Some((4_000, 1)), None)
                .check_audio(&pcm)
                .is_err()
        );
    }

    #[test]
    fn v2_members_extend_v1_messages() {
        let hello: HelloParamsV2 = serde_json::from_value(json!({
            "protocol":"utterpipe.tts","versions":[2,1],"expected_provider":"fake",
            "session":"runtime","utterance_schema_profiles":["utterpipe.utterance-options/1"],
            "host":{"name":"h","version":"1"},
            "extensions":[{"name":"utterpipe.text-stream","versions":[1]}]
        }))
        .unwrap();
        assert_eq!(hello.base.versions, [2, 1]);
        assert!(!hello.extensions[0].required);

        let initialize: RuntimeInitializeParamsV2 = serde_json::from_value(json!({
            "data_dir":"/d","cache_dir":"/c","provider_options":{},
            "limits":{"max_text_code_points":500,"max_audio_bytes":1024,"synthesis_timeout_ms":1000},
            "accepted_audio_deliveries":[{"mode":"complete","format":"audio/mpeg"}]
        }))
        .unwrap();
        assert_eq!(
            initialize.initial_stream_window_bytes,
            DEFAULT_STREAM_WINDOW
        );
        assert!(initialize.slots.is_empty());

        let result = serde_json::to_value(SynthesisResultV2 {
            audio: SynthesisAudio { stream: 3 },
        })
        .unwrap();
        assert_eq!(result, json!({"audio":{"stream":3}}));
    }

    #[test]
    fn extension_names_are_registered_or_private() {
        assert!(valid_extension_name("utterpipe.text-stream"));
        assert!(valid_extension_name("x-acme.lexicon"));
        assert!(!valid_extension_name("acme.lexicon"));
        assert!(!valid_extension_name("x-acme"));
        assert!(!valid_extension_name("utterpipe.Text"));
        assert!(!valid_extension_name("utterpipe."));
    }
}
