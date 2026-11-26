//! Общий протокол между Rust-сервером и Rust/WASM-плеером.
//!
//! Сервер сначала отправляет текстовое WebSocket-сообщение с JSON-конфигурацией,
//! затем бинарные сообщения фиксированного формата:
//!
//! | смещение | размер | поле |
//! |----------|--------|------|
//! | 0        | 1      | kind: 1 = видео, 2 = аудио |
//! | 1        | 8      | timestamp_us, little endian |
//! | 9        | 4      | duration_us, little endian |
//! | 13       | 2      | flags (зарезервировано) |
//! | 15       | 4      | seq, little endian |
//! | 19       | ..     | полезная нагрузка |

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 2;
pub const HEADER_LEN: usize = 19;

pub const KIND_VIDEO: u8 = 1;
pub const KIND_AUDIO: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamConfig {
    pub version: u32,
    /// Ширина закодированного видеокадра.
    pub width: u32,
    /// Высота закодированного видеокадра.
    pub height: u32,
    /// FPS, с которым сервер присваивает видеометки времени.
    pub fps: u32,
    /// Частота дискретизации PCM-аудио.
    pub sample_rate: u32,
    /// Количество каналов PCM-аудио.
    pub channels: u16,
    /// Формат видеополезной нагрузки. Сейчас поддерживается только `jpeg`.
    pub video_format: String,
    /// Формат аудиополезной нагрузки. Сейчас поддерживается только `s16le`.
    pub audio_format: String,
}

impl StreamConfig {
    pub fn new(width: u32, height: u32, fps: u32, sample_rate: u32, channels: u16) -> Self {
        Self {
            version: VERSION,
            width,
            height,
            fps: fps.max(1),
            sample_rate: sample_rate.max(1),
            channels: channels.max(1),
            video_format: "jpeg".to_owned(),
            audio_format: "s16le".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMeta {
    pub kind: u8,
    pub timestamp_us: u64,
    pub duration_us: u32,
    pub flags: u16,
    pub seq: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub meta: FrameMeta,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    TooShort,
    UnknownKind(u8),
}

/// Собирает бинарное сообщение протокола.
pub fn encode_frame(
    kind: u8,
    timestamp_us: u64,
    duration_us: u32,
    flags: u16,
    seq: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(kind);
    out.extend_from_slice(&timestamp_us.to_le_bytes());
    out.extend_from_slice(&duration_us.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Разбирает бинарное сообщение протокола.
pub fn parse_frame(bytes: &[u8]) -> Result<Frame<'_>, ProtocolError> {
    if bytes.len() < HEADER_LEN {
        return Err(ProtocolError::TooShort);
    }
    let kind = bytes[0];
    if kind != KIND_VIDEO && kind != KIND_AUDIO {
        return Err(ProtocolError::UnknownKind(kind));
    }
    let timestamp_us = u64::from_le_bytes(bytes[1..9].try_into().unwrap());
    let duration_us = u32::from_le_bytes(bytes[9..13].try_into().unwrap());
    let flags = u16::from_le_bytes(bytes[13..15].try_into().unwrap());
    let seq = u32::from_le_bytes(bytes[15..19].try_into().unwrap());

    Ok(Frame {
        meta: FrameMeta {
            kind,
            timestamp_us,
            duration_us,
            flags,
            seq,
        },
        payload: &bytes[HEADER_LEN..],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let payload = [1u8, 2, 3, 4, 5];
        let bytes = encode_frame(KIND_VIDEO, 1_234_567, 33_333, 0, 42, &payload);
        let frame = parse_frame(&bytes).unwrap();

        assert_eq!(frame.meta.kind, KIND_VIDEO);
        assert_eq!(frame.meta.timestamp_us, 1_234_567);
        assert_eq!(frame.meta.duration_us, 33_333);
        assert_eq!(frame.meta.flags, 0);
        assert_eq!(frame.meta.seq, 42);
        assert_eq!(frame.payload, &payload);
    }

    #[test]
    fn rejects_short_and_unknown() {
        assert_eq!(parse_frame(&[0u8; 5]), Err(ProtocolError::TooShort));
        let bytes = encode_frame(9, 0, 0, 0, 0, &[]);
        assert_eq!(parse_frame(&bytes), Err(ProtocolError::UnknownKind(9)));
    }

    #[test]
    fn config_describes_jpeg_and_pcm() {
        let config = StreamConfig::new(1280, 720, 30, 48_000, 2);
        assert_eq!(config.video_format, "jpeg");
        assert_eq!(config.audio_format, "s16le");
        assert_eq!(config.version, VERSION);
        assert_eq!(config.fps, 30);
    }
}
