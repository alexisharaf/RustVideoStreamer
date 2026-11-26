//! Захват микрофона (cpal) → PCM s16le → WebSocket.

use anyhow::{anyhow, Context, Result};
use cpal::{
    traits::{DeviceTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc, Arc,
};
use tokio::sync::broadcast;
use videostreamer_protocol::{encode_frame, KIND_AUDIO};

use crate::devices;

#[derive(Clone, Debug)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

/// Выбранный микрофон и его формат захвата.
pub struct AudioSource {
    pub device: cpal::Device,
    pub format: AudioFormat,
}

struct AudioChunk {
    timestamp_us: u64,
    pcm: Vec<u8>,
}

pub fn select(selector: Option<&str>) -> Result<AudioSource> {
    let device = devices::resolve_audio_device(selector)?;
    let config = device
        .default_input_config()
        .context("не удалось получить настройки микрофона")?;
    Ok(AudioSource {
        device,
        format: AudioFormat {
            sample_rate: config.sample_rate(),
            channels: config.channels().max(1) as u16,
            sample_format: config.sample_format(),
        },
    })
}

pub fn run(source: AudioSource, tx: broadcast::Sender<Arc<[u8]>>) -> Result<()> {
    let AudioSource { device, format } = source;
    let config = StreamConfig {
        channels: format.channels as u16,
        sample_rate: format.sample_rate,
        buffer_size: cpal::BufferSize::Default,
    };

    let (send, recv) = mpsc::channel::<AudioChunk>();
    let frame_count = Arc::new(AtomicU64::new(0));

    let stream = match format.sample_format {
        SampleFormat::I8 => build_stream::<i8>(&device, &config, &send, &frame_count, &format)?,
        SampleFormat::I16 => build_stream::<i16>(&device, &config, &send, &frame_count, &format)?,
        SampleFormat::I32 => build_stream::<i32>(&device, &config, &send, &frame_count, &format)?,
        SampleFormat::U8 => build_stream::<u8>(&device, &config, &send, &frame_count, &format)?,
        SampleFormat::F32 => build_stream::<f32>(&device, &config, &send, &frame_count, &format)?,
        other => return Err(anyhow!("неподдерживаемый формат микрофона: {other}")),
    };
    stream
        .play()
        .context("не удалось запустить поток микрофона")?;

    println!(
        "[audio] микрофон {} Гц, {} канал(ов), {:?} → s16le",
        format.sample_rate, format.channels, format.sample_format
    );

    let mut seq = 0u32;
    while let Ok(chunk) = recv.recv() {
        let frames = (chunk.pcm.len() / 2 / format.channels as usize) as u64;
        let duration_us = (frames * 1_000_000 / format.sample_rate as u64).max(1) as u32;
        let msg = encode_frame(
            KIND_AUDIO,
            chunk.timestamp_us,
            duration_us,
            0,
            seq,
            &chunk.pcm,
        );
        seq = seq.wrapping_add(1);
        // broadcast::send возвращает Err, когда нет ни одного подписчика.
        // Не прекращаем захват: клиент может подключиться позже.
        let _ = tx.send(Arc::from(msg));
    }

    drop(stream);
    Ok(())
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    send: &mpsc::Sender<AudioChunk>,
    frame_count: &Arc<AtomicU64>,
    format: &AudioFormat,
) -> Result<Stream>
where
    T: Sample + SizedSample,
    i16: FromSample<T>,
{
    let send = send.clone();
    let frame_count = Arc::clone(frame_count);
    let rate = format.sample_rate as u64;
    let channels = format.channels as usize;

    let stream = device
        .build_input_stream(
            *config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                // data — интерливированный поток: len = samples * channels.
                let first = frame_count.fetch_add((data.len() / channels) as u64, Ordering::Relaxed);
                let timestamp_us = first * 1_000_000 / rate;
                let mut pcm = Vec::with_capacity(data.len() * 2);
                for sample in data {
                    let value: i16 = FromSample::from_sample_(*sample);
                    pcm.extend_from_slice(&value.to_le_bytes());
                }
                if pcm.len() >= channels * 2 {
                    let _ = send.send(AudioChunk { timestamp_us, pcm });
                }
            },
            |err| eprintln!("[audio] ошибка захвата: {err}"),
            None,
        )
        .context("не удалось создать поток микрофона")?;
    Ok(stream)
}
