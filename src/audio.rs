//! Mandatory PCM16 WAV construction and defensive validation.

use thiserror::Error;

pub const PCM_WAVE_FORMAT: &str = "audio/wav;codec=pcm_s16le";
pub const RAW_PCM_FORMAT: &str = "audio/pcm;codec=pcm_s16le";
pub const MP3_FORMAT: &str = "audio/mpeg";
pub const OGG_OPUS_FORMAT: &str = "audio/ogg;codecs=opus";
pub const AAC_FORMAT: &str = "audio/aac";
pub const FLAC_FORMAT: &str = "audio/flac";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisteredAudioFormat {
    PcmWave,
    RawPcm,
    Mp3,
    OggOpus,
    Aac,
    Flac,
}

impl RegisteredAudioFormat {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            PCM_WAVE_FORMAT => Some(Self::PcmWave),
            RAW_PCM_FORMAT => Some(Self::RawPcm),
            MP3_FORMAT => Some(Self::Mp3),
            OGG_OPUS_FORMAT => Some(Self::OggOpus),
            AAC_FORMAT => Some(Self::Aac),
            FLAC_FORMAT => Some(Self::Flac),
            _ => None,
        }
    }

    pub fn supports_complete(self) -> bool {
        !matches!(self, Self::RawPcm)
    }

    pub fn supports_incremental(self) -> bool {
        !matches!(self, Self::PcmWave)
    }

    pub fn requires_sample_metadata(self) -> bool {
        matches!(self, Self::PcmWave | Self::RawPcm)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmFormat {
    pub sample_rate_hz: u32,
    pub channels: u16,
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum AudioError {
    #[error("sample rate must be in 8000..=96000 Hz")]
    SampleRate,
    #[error("channel count must be one or two")]
    Channels,
    #[error("PCM payload is not frame-aligned")]
    Alignment,
    #[error("WAV is truncated or has an invalid signature")]
    InvalidWave,
    #[error("WAV must contain little-endian signed PCM16")]
    InvalidFormat,
    #[error("WAV size fields are inconsistent")]
    InvalidSize,
    #[error("audio size exceeds the WAV representation")]
    TooLarge,
}

impl PcmFormat {
    pub fn validate(self) -> Result<(), AudioError> {
        if !(8_000..=96_000).contains(&self.sample_rate_hz) {
            return Err(AudioError::SampleRate);
        }
        if !(1..=2).contains(&self.channels) {
            return Err(AudioError::Channels);
        }
        Ok(())
    }

    pub fn validate_pcm(self, pcm: &[u8]) -> Result<(), AudioError> {
        self.validate()?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(usize::from(self.channels) * 2) {
            return Err(AudioError::Alignment);
        }
        Ok(())
    }
}

pub fn pcm16_wave(format: PcmFormat, pcm: &[u8]) -> Result<Vec<u8>, AudioError> {
    format.validate_pcm(pcm)?;
    let data_len = u32::try_from(pcm.len()).map_err(|_| AudioError::TooLarge)?;
    let riff_len = data_len.checked_add(36).ok_or(AudioError::TooLarge)?;
    let byte_rate = format
        .sample_rate_hz
        .checked_mul(u32::from(format.channels) * 2)
        .ok_or(AudioError::TooLarge)?;
    let block_align = format.channels * 2;

    let mut wave = Vec::with_capacity(44 + pcm.len());
    wave.extend_from_slice(b"RIFF");
    wave.extend_from_slice(&riff_len.to_le_bytes());
    wave.extend_from_slice(b"WAVEfmt ");
    wave.extend_from_slice(&16_u32.to_le_bytes());
    wave.extend_from_slice(&1_u16.to_le_bytes());
    wave.extend_from_slice(&format.channels.to_le_bytes());
    wave.extend_from_slice(&format.sample_rate_hz.to_le_bytes());
    wave.extend_from_slice(&byte_rate.to_le_bytes());
    wave.extend_from_slice(&block_align.to_le_bytes());
    wave.extend_from_slice(&16_u16.to_le_bytes());
    wave.extend_from_slice(b"data");
    wave.extend_from_slice(&data_len.to_le_bytes());
    wave.extend_from_slice(pcm);
    Ok(wave)
}

pub fn validate_pcm16_wave(wave: &[u8]) -> Result<PcmFormat, AudioError> {
    if wave.len() < 12 || &wave[0..4] != b"RIFF" || &wave[8..12] != b"WAVE" {
        return Err(AudioError::InvalidWave);
    }
    let riff_len = read_u32(wave, 4)? as usize;
    if riff_len.checked_add(8) != Some(wave.len()) {
        return Err(AudioError::InvalidSize);
    }

    let mut offset = 12_usize;
    let mut format = None;
    let mut data = None;
    while offset < wave.len() {
        let header_end = offset.checked_add(8).ok_or(AudioError::InvalidSize)?;
        if header_end > wave.len() {
            return Err(AudioError::InvalidSize);
        }
        let chunk_id = &wave[offset..offset + 4];
        let chunk_len = read_u32(wave, offset + 4)? as usize;
        let chunk_end = header_end
            .checked_add(chunk_len)
            .ok_or(AudioError::InvalidSize)?;
        if chunk_end > wave.len() {
            return Err(AudioError::InvalidSize);
        }
        if chunk_id == b"fmt " {
            if format.is_some() || chunk_len < 16 {
                return Err(AudioError::InvalidFormat);
            }
            let encoding = read_u16(wave, header_end)?;
            let channels = read_u16(wave, header_end + 2)?;
            let sample_rate_hz = read_u32(wave, header_end + 4)?;
            let byte_rate = read_u32(wave, header_end + 8)?;
            let block_align = read_u16(wave, header_end + 12)?;
            let bits = read_u16(wave, header_end + 14)?;
            let expected_align = channels.checked_mul(2).ok_or(AudioError::InvalidFormat)?;
            let expected_rate = sample_rate_hz
                .checked_mul(u32::from(expected_align))
                .ok_or(AudioError::InvalidFormat)?;
            if encoding != 1
                || bits != 16
                || block_align != expected_align
                || byte_rate != expected_rate
            {
                return Err(AudioError::InvalidFormat);
            }
            let parsed = PcmFormat {
                sample_rate_hz,
                channels,
            };
            parsed.validate()?;
            format = Some(parsed);
        } else if chunk_id == b"data" {
            if data.is_some() {
                return Err(AudioError::InvalidFormat);
            }
            data = Some(&wave[header_end..chunk_end]);
        }
        offset = chunk_end
            .checked_add(chunk_len % 2)
            .ok_or(AudioError::InvalidSize)?;
        if offset > wave.len() {
            return Err(AudioError::InvalidSize);
        }
    }
    let format = format.ok_or(AudioError::InvalidFormat)?;
    format.validate_pcm(data.ok_or(AudioError::InvalidWave)?)?;
    Ok(format)
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, AudioError> {
    bytes
        .get(offset..offset + 2)
        .and_then(|value| value.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or(AudioError::InvalidWave)
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, AudioError> {
    bytes
        .get(offset..offset + 4)
        .and_then(|value| value.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(AudioError::InvalidWave)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_round_trip() {
        let format = PcmFormat {
            sample_rate_hz: 24_000,
            channels: 1,
        };
        let wave = pcm16_wave(format, &[0, 0, 1, 0]).unwrap();
        assert_eq!(validate_pcm16_wave(&wave), Ok(format));
    }

    #[test]
    fn accepts_bounded_unknown_riff_chunks() {
        let format = PcmFormat {
            sample_rate_hz: 24_000,
            channels: 1,
        };
        let wave = pcm16_wave(format, &[0, 0, 1, 0]).unwrap();
        let mut extended = Vec::new();
        extended.extend_from_slice(&wave[..36]);
        extended.extend_from_slice(b"JUNK");
        extended.extend_from_slice(&2_u32.to_le_bytes());
        extended.extend_from_slice(&[0, 0]);
        extended.extend_from_slice(&wave[36..]);
        let riff_len = (extended.len() as u32) - 8;
        extended[4..8].copy_from_slice(&riff_len.to_le_bytes());
        assert_eq!(validate_pcm16_wave(&extended), Ok(format));
    }

    #[test]
    fn registered_encoded_formats_support_both_delivery_modes() {
        for (name, expected) in [
            (MP3_FORMAT, RegisteredAudioFormat::Mp3),
            (OGG_OPUS_FORMAT, RegisteredAudioFormat::OggOpus),
            (AAC_FORMAT, RegisteredAudioFormat::Aac),
            (FLAC_FORMAT, RegisteredAudioFormat::Flac),
        ] {
            let format = RegisteredAudioFormat::parse(name);
            assert_eq!(format, Some(expected));
            assert!(expected.supports_complete());
            assert!(expected.supports_incremental());
            assert!(!expected.requires_sample_metadata());
        }
    }
}
