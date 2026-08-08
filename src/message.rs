//! Strict v1 control envelopes and shared protocol data types.

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::framing::Frame;
use crate::json::{self, JsonError};

#[derive(Debug, Error)]
pub enum MessageError {
    #[error(transparent)]
    Json(#[from] JsonError),
    #[error("invalid control envelope: {0}")]
    Envelope(String),
    #[error("cannot encode control message: {0}")]
    Encode(#[from] serde_json::Error),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: String,
    pub method: String,
    pub params: Map<String, Value>,
}

impl Request {
    pub fn new(
        id: impl Into<String>,
        method: impl Into<String>,
        params: Value,
    ) -> Result<Self, MessageError> {
        let id = id.into();
        validate_request_id(&id)?;
        let params = params
            .as_object()
            .cloned()
            .ok_or_else(|| MessageError::Envelope("params must be an object".into()))?;
        Ok(Self {
            id,
            method: method.into(),
            params,
        })
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, MessageError> {
        let mut object = json::parse_object(bytes)?;
        expect_string(&mut object, "kind", "request")?;
        let id = take_string(&mut object, "id")?;
        validate_request_id(&id)?;
        let method = take_string(&mut object, "method")?;
        if method.is_empty() {
            return Err(MessageError::Envelope("method must not be empty".into()));
        }
        let params = take_object(&mut object, "params")?;
        Ok(Self { id, method, params })
    }

    pub fn params_as<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtocolError> {
        serde_json::from_value(Value::Object(self.params.clone())).map_err(|_| {
            ProtocolError::new(ErrorCode::INVALID_MESSAGE, "request parameters are invalid")
        })
    }

    pub fn to_frame(&self) -> Result<Frame, MessageError> {
        validate_request_id(&self.id)?;
        if self.method.is_empty() || self.method.len() > 128 || self.method.contains(['\r', '\n']) {
            return Err(MessageError::Envelope("invalid request method".into()));
        }
        let value = serde_json::json!({
            "kind": "request",
            "id": self.id,
            "method": self.method,
            "params": self.params,
        });
        Ok(Frame::control(serde_json::to_vec(&value)?))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub details: Option<Map<String, Value>>,
}

impl ProtocolError {
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: sanitize_message(message.into()),
            details: None,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ErrorCode(pub String);

impl ErrorCode {
    pub const INVALID_MESSAGE: &'static str = "invalid_message";
    pub const UNSUPPORTED_PROTOCOL: &'static str = "unsupported_protocol";
    pub const INVALID_STATE: &'static str = "invalid_state";
    pub const WRONG_SESSION: &'static str = "wrong_session";
    pub const METHOD_NOT_SUPPORTED: &'static str = "method_not_supported";
    pub const UNSUPPORTED_SCHEMA_PROFILE: &'static str = "unsupported_schema_profile";
    pub const PROVIDER_MISMATCH: &'static str = "provider_mismatch";
    pub const INVALID_PROVIDER_OPTIONS: &'static str = "invalid_provider_options";
    pub const INCOMPLETE_PROVIDER_OPTIONS: &'static str = "incomplete_provider_options";
    pub const INVALID_UTTERANCE_OPTIONS: &'static str = "invalid_utterance_options";
    pub const UNSUPPORTED_AUDIO_DELIVERY: &'static str = "unsupported_audio_delivery";
    pub const INVALID_TEXT: &'static str = "invalid_text";
    pub const BUSY: &'static str = "busy";
    pub const RESOURCE_BUSY: &'static str = "resource_busy";
    pub const CANCELLED: &'static str = "cancelled";
    pub const TIMEOUT: &'static str = "timeout";
    pub const RESOURCE_MISSING: &'static str = "resource_missing";
    pub const ENGINE_UNAVAILABLE: &'static str = "engine_unavailable";
    pub const NETWORK_ERROR: &'static str = "network_error";
    pub const AUTHENTICATION_FAILED: &'static str = "authentication_failed";
    pub const RATE_LIMITED: &'static str = "rate_limited";
    pub const POLICY_DENIED: &'static str = "policy_denied";
    pub const LICENSE_REQUIRED: &'static str = "license_required";
    pub const INTEGRITY_ERROR: &'static str = "integrity_error";
    pub const PLAN_STALE: &'static str = "plan_stale";
    pub const OUTPUT_TOO_LARGE: &'static str = "output_too_large";
    pub const SYNTHESIS_FAILED: &'static str = "synthesis_failed";
    pub const INTERNAL: &'static str = "internal";
}

impl From<&str> for ErrorCode {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub id: String,
    pub outcome: Result<Value, ProtocolError>,
}

impl Response {
    pub fn success(id: impl Into<String>, result: impl Serialize) -> Result<Self, MessageError> {
        let id = id.into();
        validate_request_id(&id)?;
        let result = serde_json::to_value(result)?;
        if !result.is_object() {
            return Err(MessageError::Envelope("result must be an object".into()));
        }
        Ok(Self {
            id,
            outcome: Ok(result),
        })
    }

    pub fn error(id: impl Into<String>, error: ProtocolError) -> Self {
        Self {
            id: id.into(),
            outcome: Err(error),
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, MessageError> {
        let mut object = json::parse_object(bytes)?;
        expect_string(&mut object, "kind", "response")?;
        let id = take_string(&mut object, "id")?;
        validate_request_id(&id)?;
        let result = object.remove("result");
        let error = object.remove("error");
        let outcome = match (result, error) {
            (Some(result), None) if result.is_object() => Ok(result),
            (Some(_), None) => {
                return Err(MessageError::Envelope("result must be an object".into()));
            }
            (None, Some(error)) => {
                let error: ProtocolError = serde_json::from_value(error).map_err(|_| {
                    MessageError::Envelope("error must be a valid error object".into())
                })?;
                validate_protocol_error(&error)?;
                Err(error)
            }
            _ => {
                return Err(MessageError::Envelope(
                    "response must contain exactly one of result or error".into(),
                ));
            }
        };
        Ok(Self { id, outcome })
    }

    pub fn to_frame(&self) -> Result<Frame, MessageError> {
        validate_request_id(&self.id)?;
        if let Ok(result) = &self.outcome {
            if !result.is_object() {
                return Err(MessageError::Envelope("result must be an object".into()));
            }
        } else if let Err(error) = &self.outcome {
            validate_protocol_error(error)?;
        }
        let value = match &self.outcome {
            Ok(result) => serde_json::json!({"kind":"response", "id":self.id, "result":result}),
            Err(error) => serde_json::json!({"kind":"response", "id":self.id, "error":error}),
        };
        Ok(Frame::control(serde_json::to_vec(&value)?))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub event: String,
    pub params: Map<String, Value>,
}

impl Event {
    pub fn new(event: impl Into<String>, params: impl Serialize) -> Result<Self, MessageError> {
        let event = event.into();
        validate_event_name(&event)?;
        let params = serde_json::to_value(params)?
            .as_object()
            .cloned()
            .ok_or_else(|| MessageError::Envelope("event params must be an object".into()))?;
        Ok(Self { event, params })
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, MessageError> {
        let mut object = json::parse_object(bytes)?;
        expect_string(&mut object, "kind", "event")?;
        let event = take_string(&mut object, "event")?;
        validate_event_name(&event)?;
        let params = take_object(&mut object, "params")?;
        Ok(Self { event, params })
    }

    pub fn to_frame(&self) -> Result<Frame, MessageError> {
        validate_event_name(&self.event)?;
        let value = serde_json::json!({"kind":"event", "event":self.event, "params":self.params});
        Ok(Frame::control(serde_json::to_vec(&value)?))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    Inspect,
    Runtime,
    Management,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryMode {
    Complete,
    Incremental,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HostIdentity {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HelloParams {
    pub protocol: String,
    pub versions: Vec<u32>,
    pub expected_provider: String,
    pub session: SessionMode,
    pub utterance_schema_profiles: Vec<String>,
    pub host: HostIdentity,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProviderIdentity {
    pub slug: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
}

/// Registered capability names. Unknown names remain forward-compatible.
pub struct Capability;

impl Capability {
    pub const SYNTHESIS: &'static str = "synthesis";
    pub const SYNTHESIS_CANCEL: &'static str = "synthesis.cancel";
    pub const CATALOG: &'static str = "catalog";
    pub const PREPARE: &'static str = "prepare";
    pub const REMOVE: &'static str = "remove";
    pub const ASSET_IMPORT: &'static str = "asset.import";
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AudioDelivery {
    pub mode: DeliveryMode,
    pub format: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CatalogDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub item_kind: String,
    pub patchable_provider_options: Vec<String>,
    pub patchable_utterance_options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ImportKindDescriptor {
    pub id: String,
    pub name: String,
    pub media_types: Vec<String>,
    pub max_source_bytes: u64,
    pub patchable_provider_options: Vec<String>,
    pub patchable_utterance_options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HelloResult {
    pub protocol: String,
    pub version: u32,
    pub framing: String,
    pub provider: ProviderIdentity,
    pub capabilities: Vec<String>,
    pub audio_deliveries: Vec<AudioDelivery>,
    pub utterance_schema_profile: String,
    pub provider_options_schema: Value,
    pub management_options_schema: Value,
    pub catalogs: Vec<CatalogDescriptor>,
    pub import_kinds: Vec<ImportKindDescriptor>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RuntimeLimits {
    pub max_text_code_points: u64,
    pub max_audio_bytes: u32,
    pub synthesis_timeout_ms: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RuntimeInitializeParams {
    pub data_dir: String,
    pub cache_dir: String,
    pub provider_options: Map<String, Value>,
    pub limits: RuntimeLimits,
    pub accepted_audio_deliveries: Vec<AudioDelivery>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ManagementInitializeParams {
    pub data_dir: String,
    pub cache_dir: String,
    pub provider_options: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RuntimeInitializeResult {
    pub ready: bool,
    pub audio_deliveries: Vec<AudioDelivery>,
    pub utterance_options_schema: Value,
    pub utterance_options_schema_digest: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ManagementInitializeResult {
    pub ready: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AudioMetadata {
    pub format: String,
    pub byte_length: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub sample_rate_hz: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub channels: Option<u16>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub frame_count: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SynthesisResult {
    pub audio: AudioMetadata,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SynthesisStartParams {
    pub text: String,
    pub audio_delivery: AudioDelivery,
    #[serde(default)]
    pub utterance_options: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SynthesisCancelParams {
    pub request_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AcceptedResult {
    pub accepted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HealthResult {
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ValidationIssue {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub remediation: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ValidateResult {
    pub status: String,
    pub issues: Vec<ValidationIssue>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CatalogItemsParams {
    pub catalog_id: String,
    pub scope: String,
    pub refresh: bool,
    pub limit: u16,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LicenseDescriptor {
    pub id: String,
    pub url: String,
    pub requires_acceptance: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub description: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    pub provider_options_patch: Map<String, Value>,
    pub utterance_options_patch: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub download_bytes: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub installed_bytes: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub license: Option<LicenseDescriptor>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CatalogItemsResult {
    pub items: Vec<CatalogItem>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PreparePlanParams {
    pub refresh: bool,
    pub allow_network: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PrepareApplyParams {
    pub plan_id: String,
    pub accepted_licenses: Vec<String>,
    pub operation_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlanAction {
    pub kind: String,
    pub artifact: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub source: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub download_bytes: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub installed_bytes: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub reclaimed_bytes: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RequiredLicense {
    pub id: String,
    pub name: String,
    pub url: String,
    pub requires_acceptance: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PreparePlanResult {
    pub plan_id: String,
    pub summary: String,
    pub actions: Vec<PlanAction>,
    pub licenses: Vec<RequiredLicense>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PrepareResult {
    pub status: String,
    pub installed: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemovePlanParams {
    pub artifacts: Vec<String>,
    pub purge: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoveApplyParams {
    pub plan_id: String,
    pub operation_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemovePlanResult {
    pub plan_id: String,
    pub summary: String,
    pub actions: Vec<PlanAction>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoveResult {
    pub status: String,
    pub removed: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AssetImportParams {
    pub kind: String,
    pub source_path: String,
    pub requested_id: String,
    pub consent_confirmed: bool,
    pub operation_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AssetImportResult {
    pub artifact_id: String,
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub provider_options_patch: Option<Map<String, Value>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub utterance_options_patch: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProgressParams {
    pub operation_id: String,
    pub phase: String,
    pub completed: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub total: Option<u64>,
    pub unit: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_non_null_option"
    )]
    pub message: Option<String>,
}

pub fn validate_request_id(id: &str) -> Result<(), MessageError> {
    if !(1..=64).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err(MessageError::Envelope("invalid request id".into()));
    }
    Ok(())
}

pub fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn expect_string(
    object: &mut Map<String, Value>,
    key: &str,
    expected: &str,
) -> Result<(), MessageError> {
    let actual = take_string(object, key)?;
    if actual == expected {
        Ok(())
    } else {
        Err(MessageError::Envelope(format!("{key} must be {expected}")))
    }
}

fn take_string(object: &mut Map<String, Value>, key: &str) -> Result<String, MessageError> {
    object
        .remove(key)
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| MessageError::Envelope(format!("{key} must be a string")))
}

fn take_object(
    object: &mut Map<String, Value>,
    key: &str,
) -> Result<Map<String, Value>, MessageError> {
    object
        .remove(key)
        .and_then(|value| value.as_object().cloned())
        .ok_or_else(|| MessageError::Envelope(format!("{key} must be an object")))
}

fn sanitize_message(message: String) -> String {
    message
        .replace(['\r', '\n'], " ")
        .chars()
        .take(512)
        .collect()
}

fn validate_protocol_error(error: &ProtocolError) -> Result<(), MessageError> {
    if error.message.contains(['\r', '\n'])
        || error.message.len() > 512
        || error.code.0.is_empty()
        || error.code.0.len() > 64
        || !error
            .code
            .0
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(MessageError::Envelope(
            "error object is not safely bounded".into(),
        ));
    }
    Ok(())
}

fn validate_event_name(event: &str) -> Result<(), MessageError> {
    if event.is_empty()
        || event.len() > 128
        || !event.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
    {
        return Err(MessageError::Envelope("invalid event name".into()));
    }
    Ok(())
}

fn deserialize_non_null_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Err(serde::de::Error::custom(
            "null is forbidden; omit the optional field",
        ));
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_envelope_members_are_ignored() {
        let request = Request::parse(
            br#"{"kind":"request","id":"r.1","method":"runtime.health","params":{},"future":1}"#,
        )
        .unwrap();
        assert_eq!(request.id, "r.1");
    }

    #[test]
    fn slug_grammar_is_exact() {
        assert!(valid_slug("x"));
        assert!(valid_slug("pocket--tts"));
        assert!(!valid_slug("-x"));
        assert!(!valid_slug("Pocket"));
        assert!(!valid_slug(&"x".repeat(65)));
    }

    #[test]
    fn optional_fields_reject_explicit_null() {
        let response = br#"{"kind":"response","id":"x","error":{"code":"internal","message":"failed","details":null}}"#;
        assert!(Response::parse(response).is_err());
        let audio = serde_json::from_value::<AudioMetadata>(serde_json::json!({
            "format":"audio/pcm;codec=pcm_s16le","byte_length":2,
            "sample_rate_hz":24000,"channels":1,"frame_count":null
        }));
        assert!(audio.is_err());
        let audio = serde_json::from_value::<AudioMetadata>(serde_json::json!({
            "format":"audio/mpeg","byte_length":2,"sample_rate_hz":null
        }));
        assert!(audio.is_err());
    }
}
