//! Reference host-side sequencing and audio validation.

use serde::Deserialize;
use thiserror::Error;

use crate::audio::{self, PcmFormat, RegisteredAudioFormat};
use crate::framing::{Frame, FrameKind, MAX_INCREMENTAL_AUDIO_FRAME_BYTES};
use crate::message::{AudioMetadata, Event, Response, SynthesisResult};

#[derive(Debug, Error)]
pub enum HostError {
    #[error("unexpected audio frame")]
    UnexpectedAudio,
    #[error("unexpected control message: {0}")]
    UnexpectedControl(String),
    #[error("audio metadata is invalid")]
    InvalidMetadata,
    #[error("audio byte limit exceeded")]
    OutputTooLarge,
    #[error("audio frame is not PCM sample-aligned")]
    MisalignedAudio,
    #[error("audio counts do not match terminal metadata")]
    CountMismatch,
    #[error("complete WAV failed validation: {0}")]
    InvalidWave(#[from] audio::AudioError),
    #[error("provider returned {0}: {1}")]
    Provider(String, String),
}

#[derive(Debug)]
enum State {
    Waiting,
    CompletePending(AudioMetadata),
    Incremental {
        format_name: String,
        format: RegisteredAudioFormat,
        pcm: Option<PcmFormat>,
        bytes: u64,
        frames: u64,
    },
    Done,
    Failed {
        partial: bool,
    },
}

/// Validates all frames associated with one synthesis request.
#[derive(Debug)]
pub struct SynthesisTracker {
    request_id: String,
    max_audio_bytes: u64,
    expected_format: Option<String>,
    state: State,
}

impl SynthesisTracker {
    pub fn new(request_id: impl Into<String>, max_audio_bytes: u32) -> Self {
        Self {
            request_id: request_id.into(),
            max_audio_bytes: u64::from(max_audio_bytes),
            expected_format: None,
            state: State::Waiting,
        }
    }

    pub fn new_for_format(
        request_id: impl Into<String>,
        max_audio_bytes: u32,
        expected_format: impl Into<String>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            max_audio_bytes: u64::from(max_audio_bytes),
            expected_format: Some(expected_format.into()),
            state: State::Waiting,
        }
    }

    pub fn accept_event(&mut self, event: &Event) -> Result<(), HostError> {
        if event.event != "synthesis.audio_begin" || !matches!(self.state, State::Waiting) {
            return Err(HostError::UnexpectedControl(event.event.clone()));
        }
        let begin: AudioBegin =
            serde_json::from_value(serde_json::Value::Object(event.params.clone()))
                .map_err(|_| HostError::InvalidMetadata)?;
        if begin.request_id != self.request_id
            || self
                .expected_format
                .as_ref()
                .is_some_and(|expected| expected != &begin.format)
        {
            return Err(HostError::InvalidMetadata);
        }
        let format = RegisteredAudioFormat::parse(&begin.format)
            .filter(|format| format.supports_incremental())
            .ok_or(HostError::InvalidMetadata)?;
        let pcm = validate_sample_metadata(format, begin.sample_rate_hz, begin.channels)?;
        self.state = State::Incremental {
            format_name: begin.format,
            format,
            pcm,
            bytes: 0,
            frames: 0,
        };
        Ok(())
    }

    pub fn accept_response(&mut self, response: &Response) -> Result<(), HostError> {
        if response.id != self.request_id {
            return Err(HostError::UnexpectedControl(response.id.clone()));
        }
        let result = match &response.outcome {
            Ok(result) => serde_json::from_value::<SynthesisResult>(result.clone())
                .map_err(|_| HostError::InvalidMetadata)?,
            Err(error) => {
                let partial = matches!(self.state, State::Incremental { bytes, .. } if bytes > 0);
                self.state = State::Failed { partial };
                return Err(HostError::Provider(
                    error.code.0.clone(),
                    error.message.clone(),
                ));
            }
        };
        if self
            .expected_format
            .as_ref()
            .is_some_and(|expected| expected != &result.audio.format)
        {
            return Err(HostError::InvalidMetadata);
        }
        match &self.state {
            State::Waiting => {
                validate_complete_metadata(&result.audio, self.max_audio_bytes)?;
                self.state = State::CompletePending(result.audio);
                Ok(())
            }
            State::Incremental {
                format_name,
                format,
                pcm,
                bytes,
                frames,
            } => {
                if *bytes == 0
                    || *frames == 0
                    || result.audio.format != *format_name
                    || result.audio.byte_length != *bytes
                    || result.audio.frame_count != Some(*frames)
                    || validate_sample_metadata(
                        *format,
                        result.audio.sample_rate_hz,
                        result.audio.channels,
                    )
                    .ok()
                        != Some(*pcm)
                {
                    return Err(HostError::CountMismatch);
                }
                self.state = State::Done;
                Ok(())
            }
            _ => Err(HostError::UnexpectedControl(response.id.clone())),
        }
    }

    pub fn accept_audio(&mut self, frame: &Frame) -> Result<(), HostError> {
        if frame.kind != FrameKind::Audio {
            return Err(HostError::UnexpectedAudio);
        }
        match &mut self.state {
            State::CompletePending(metadata) => {
                if metadata.byte_length != frame.payload.len() as u64 {
                    return Err(HostError::CountMismatch);
                }
                if RegisteredAudioFormat::parse(&metadata.format)
                    == Some(RegisteredAudioFormat::PcmWave)
                {
                    let format = audio::validate_pcm16_wave(&frame.payload)?;
                    if metadata.sample_rate_hz != Some(format.sample_rate_hz)
                        || metadata.channels != Some(format.channels)
                    {
                        return Err(HostError::InvalidMetadata);
                    }
                }
                self.state = State::Done;
                Ok(())
            }
            State::Incremental {
                pcm, bytes, frames, ..
            } => {
                if frame.payload.is_empty()
                    || frame.payload.len() > MAX_INCREMENTAL_AUDIO_FRAME_BYTES as usize
                {
                    return Err(HostError::OutputTooLarge);
                }
                if let Some(pcm) = pcm {
                    pcm.validate_pcm(&frame.payload)
                        .map_err(|_| HostError::MisalignedAudio)?;
                }
                *bytes = bytes
                    .checked_add(frame.payload.len() as u64)
                    .ok_or(HostError::OutputTooLarge)?;
                if *bytes > self.max_audio_bytes {
                    return Err(HostError::OutputTooLarge);
                }
                *frames += 1;
                Ok(())
            }
            _ => Err(HostError::UnexpectedAudio),
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    pub fn has_partial_audio(&self) -> bool {
        matches!(self.state, State::Incremental { bytes, .. } if bytes > 0)
            || matches!(self.state, State::Failed { partial: true })
    }
}

#[derive(Deserialize)]
struct AudioBegin {
    request_id: String,
    format: String,
    #[serde(default, deserialize_with = "deserialize_non_null_option")]
    sample_rate_hz: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_non_null_option")]
    channels: Option<u16>,
}

fn validate_complete_metadata(metadata: &AudioMetadata, limit: u64) -> Result<(), HostError> {
    let format = RegisteredAudioFormat::parse(&metadata.format)
        .filter(|format| format.supports_complete())
        .ok_or(HostError::InvalidMetadata)?;
    if metadata.frame_count.is_some() || metadata.byte_length == 0 || metadata.byte_length > limit {
        return Err(HostError::InvalidMetadata);
    }
    validate_sample_metadata(format, metadata.sample_rate_hz, metadata.channels).map(|_| ())
}

fn validate_sample_metadata(
    format: RegisteredAudioFormat,
    sample_rate_hz: Option<u32>,
    channels: Option<u16>,
) -> Result<Option<PcmFormat>, HostError> {
    if format.requires_sample_metadata() {
        let pcm = PcmFormat {
            sample_rate_hz: sample_rate_hz.ok_or(HostError::InvalidMetadata)?,
            channels: channels.ok_or(HostError::InvalidMetadata)?,
        };
        pcm.validate().map_err(|_| HostError::InvalidMetadata)?;
        Ok(Some(pcm))
    } else if sample_rate_hz.is_none() && channels.is_none() {
        Ok(None)
    } else {
        Err(HostError::InvalidMetadata)
    }
}

fn deserialize_non_null_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn incremental_counts_are_enforced() {
        let mut tracker = SynthesisTracker::new("s1", 100);
        let begin = Event::new(
            "synthesis.audio_begin",
            json!({"request_id":"s1","format":"audio/pcm;codec=pcm_s16le","sample_rate_hz":24000,"channels":1}),
        )
        .unwrap();
        tracker.accept_event(&begin).unwrap();
        tracker.accept_audio(&Frame::audio(vec![0; 4])).unwrap();
        let response = Response::success(
            "s1",
            json!({"audio":{"format":"audio/pcm;codec=pcm_s16le","byte_length":6,"sample_rate_hz":24000,"channels":1,"frame_count":1}}),
        )
        .unwrap();
        assert!(matches!(
            tracker.accept_response(&response),
            Err(HostError::CountMismatch)
        ));
    }

    #[test]
    fn incremental_success_requires_at_least_one_audio_frame() {
        let mut tracker = SynthesisTracker::new("s1", 100);
        let begin = Event::new(
            "synthesis.audio_begin",
            json!({"request_id":"s1","format":"audio/pcm;codec=pcm_s16le","sample_rate_hz":24000,"channels":1}),
        )
        .unwrap();
        tracker.accept_event(&begin).unwrap();
        let terminal = Response::success(
            "s1",
            json!({"audio":{"format":"audio/pcm;codec=pcm_s16le","byte_length":0,"sample_rate_hz":24000,"channels":1,"frame_count":0}}),
        )
        .unwrap();
        assert!(matches!(
            tracker.accept_response(&terminal),
            Err(HostError::CountMismatch)
        ));
    }

    #[test]
    fn incremental_encoded_frames_have_arbitrary_boundaries() {
        let mut tracker = SynthesisTracker::new("s1", 100);
        let begin = Event::new(
            "synthesis.audio_begin",
            json!({"request_id":"s1","format":"audio/ogg;codecs=opus"}),
        )
        .unwrap();
        tracker.accept_event(&begin).unwrap();
        tracker.accept_audio(&Frame::audio(vec![1])).unwrap();
        tracker.accept_audio(&Frame::audio(vec![2, 3, 4])).unwrap();
        let terminal = Response::success(
            "s1",
            json!({"audio":{"format":"audio/ogg;codecs=opus","byte_length":4,"frame_count":2}}),
        )
        .unwrap();
        tracker.accept_response(&terminal).unwrap();
        assert!(tracker.is_done());
    }

    #[test]
    fn encoded_streams_forbid_sample_metadata() {
        let mut tracker = SynthesisTracker::new("s1", 100);
        let begin = Event::new(
            "synthesis.audio_begin",
            json!({"request_id":"s1","format":"audio/mpeg","sample_rate_hz":24000,"channels":1}),
        )
        .unwrap();
        assert!(matches!(
            tracker.accept_event(&begin),
            Err(HostError::InvalidMetadata)
        ));
    }

    #[test]
    fn complete_encoded_delivery_is_transport_validated() {
        let mut tracker = SynthesisTracker::new("s1", 100);
        let response = Response::success(
            "s1",
            json!({"audio":{"format":"audio/mpeg","byte_length":3}}),
        )
        .unwrap();
        tracker.accept_response(&response).unwrap();
        tracker
            .accept_audio(&Frame::audio(vec![0xff, 0xfb, 0x90]))
            .unwrap();
        assert!(tracker.is_done());
    }
}
