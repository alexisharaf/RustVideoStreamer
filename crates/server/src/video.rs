//! Захват камеры (nokhwa) → RGB24 → JPEG (mozjpeg) → WebSocket.
//!
//! Внешний ffmpeg больше не нужен: каждый кадр кодируется в JPEG внутри процесса,
//! а браузер декодирует его через createImageBitmap → VideoFrame → canvas.

use anyhow::{anyhow, Context, Result};
use mozjpeg::{ColorSpace, Compress};
use nokhwa::{
    pixel_format::RgbFormat,
    utils::{
        CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
    },
    Camera,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, oneshot};
use videostreamer_protocol::{encode_frame, StreamConfig, KIND_VIDEO};

/// Форматы, которые мы готовы принять от камеры перед перекодированием в JPEG.
const SUPPORTED_FORMATS: &[FrameFormat] = &[
    FrameFormat::MJPEG,
    FrameFormat::YUYV,
    FrameFormat::NV12,
    FrameFormat::RAWRGB,
    FrameFormat::RAWBGR,
    FrameFormat::GRAY,
];

/// Печать реально поддерживаемых камерой форматов (`--list-formats`).
pub fn list_formats(camera: CameraIndex) -> Result<()> {
    let request = RequestedFormat::with_formats(RequestedFormatType::None, SUPPORTED_FORMATS);
    let mut cam = Camera::new(camera.clone(), request)
        .context("не удалось открыть камеру для запроса форматов")?;
    let mut formats = cam
        .compatible_camera_formats()
        .context("не удалось получить список форматов камеры")?;
    formats.sort_by(|a, b| {
        a.resolution()
            .cmp(&b.resolution())
            .then(a.frame_rate().cmp(&b.frame_rate()))
    });
    formats.dedup();
    println!("Форматы камеры {}:", camera.as_string());
    for format in formats {
        println!(
            "  {}x{}@{} {}",
            format.resolution().width(),
            format.resolution().height(),
            format.frame_rate(),
            format.format()
        );
    }
    Ok(())
}

/// Пробуем несколько стратегий выбора формата: `Closest` в nokhwa ищет FPS только
/// для запрошенного разрешения, поэтому на камерах с другим разрешением он не работает.
fn open_camera(camera: &CameraIndex, args: &VideoArgs) -> Result<Camera> {
    let target_mjpeg =
        CameraFormat::new_from(args.width, args.height, FrameFormat::MJPEG, args.fps);
    let variants = [
        RequestedFormat::with_formats(RequestedFormatType::Closest(target_mjpeg), SUPPORTED_FORMATS),
        RequestedFormat::with_formats(
            RequestedFormatType::HighestResolution(Resolution::new(args.width, args.height)),
            SUPPORTED_FORMATS,
        ),
        RequestedFormat::with_formats(
            RequestedFormatType::HighestFrameRate(args.fps),
            SUPPORTED_FORMATS,
        ),
        RequestedFormat::with_formats(
            RequestedFormatType::AbsoluteHighestResolution,
            SUPPORTED_FORMATS,
        ),
        RequestedFormat::with_formats(
            RequestedFormatType::AbsoluteHighestFrameRate,
            SUPPORTED_FORMATS,
        ),
        RequestedFormat::with_formats(RequestedFormatType::None, SUPPORTED_FORMATS),
    ];

    let mut errors = Vec::new();
    for request in variants {
        match Camera::new(camera.clone(), request.clone()) {
            Ok(cam) => return Ok(cam),
            Err(err) => errors.push(format!("{request}: {err}")),
        }
    }
    Err(anyhow!(
        "не удалось открыть камеру {}:\n  {}",
        camera.as_string(),
        errors.join("\n  ")
    ))
}

/// FPS из списка поддерживаемых форматов; fallback — запрошенное значение.
fn compatible_fps(camera: &mut Camera, fallback: u32) -> u32 {
    let resolution = camera.resolution();
    let fps = camera
        .compatible_camera_formats()
        .ok()
        .and_then(|formats| {
            formats
                .into_iter()
                .filter(|format| format.resolution() == resolution)
                .map(|format| format.frame_rate())
                .filter(|fps| *fps > 0)
                .max()
        })
        .unwrap_or(fallback);
    fps.max(1).min(120)
}

#[derive(Clone, Debug)]
pub struct VideoArgs {
    pub camera: CameraIndex,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Качество JPEG, 1–100.
    pub jpeg_quality: u8,
}

pub fn run(
    args: VideoArgs,
    tx: broadcast::Sender<Arc<[u8]>>,
    ready: oneshot::Sender<Result<StreamConfig, String>>,
    audio_sample_rate: u32,
    audio_channels: u16,
) -> Result<()> {
    let mut ready = Some(ready);
    let result = run_inner(
        args.clone(),
        tx,
        &mut ready,
        audio_sample_rate,
        audio_channels,
    );
    // Даже если камера недоступна, HTTP-сервер должен подняться и показать ошибку в браузере.
    if let Some(ready) = ready.take() {
        match &result {
            Ok(()) => {}
            Err(err) => {
                let _ = ready.send(Err(format!("{err:#}")));
            }
        }
    }
    result
}

fn run_inner(
    args: VideoArgs,
    tx: broadcast::Sender<Arc<[u8]>>,
    ready: &mut Option<oneshot::Sender<Result<StreamConfig, String>>>,
    audio_sample_rate: u32,
    audio_channels: u16,
) -> Result<()> {
    let mut camera = open_camera(&args.camera, &args)?;
    camera
        .open_stream()
        .context("не удалось открыть поток камеры")?;

    let resolution = camera.resolution();
    let width = resolution.width();
    let height = resolution.height();
    if width == 0 || height == 0 {
        return Err(anyhow!("камера вернула нулевое разрешение"));
    }
    // На Windows camera_format().frame_rate() содержит знаменатель MF_MT_FRAME_RATE (обычно 1),
    // поэтому реальный FPS берём из списка поддерживаемых форматов.
    let fps = compatible_fps(&mut camera, args.fps);
    let quality = args.jpeg_quality.clamp(1, 100);

    let config = StreamConfig::new(width, height, fps, audio_sample_rate, audio_channels);
    if let Some(ready) = ready.take() {
        let _ = ready.send(Ok(config));
    }

    println!(
        "[video] камера {width}x{height}@{fps}, MJPEG via mozjpeg, качество JPEG {quality}"
    );

    let frame_duration = 1_000_000u32 / fps;
    let interval = Duration::from_micros(1_000_000 / fps as u64);
    let mut next = Instant::now();
    let mut seq = 0u32;

    loop {
        let buffer = match camera.frame() {
            Ok(buffer) => buffer,
            Err(err) => {
                eprintln!("[video] ошибка захвата кадра: {err}");
                break;
            }
        };
        let frame = match buffer.decode_image::<RgbFormat>() {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("[video] ошибка декодирования кадра: {err}");
                continue;
            }
        };
        let jpeg = match encode_jpeg(frame.as_raw(), width as usize, height as usize, quality) {
            Ok(jpeg) => jpeg,
            Err(err) => {
                eprintln!("[video] ошибка кодирования JPEG: {err:#}");
                continue;
            }
        };

        let msg = encode_frame(
            KIND_VIDEO,
            seq as u64 * frame_duration as u64,
            frame_duration,
            0,
            seq,
            &jpeg,
        );
        seq = seq.wrapping_add(1);
        // Нет подписчиков — это нормально (браузер ещё не подключился).
        let _ = tx.send(Arc::from(msg));

        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }

    Ok(())
}

fn encode_jpeg(rgb: &[u8], width: usize, height: usize, quality: u8) -> Result<Vec<u8>> {
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| anyhow!("слишком большой кадр"))?;
    if rgb.len() != expected {
        return Err(anyhow!(
            "неверный размер RGB-кадра: {} байт, ожидалось {}",
            rgb.len(),
            expected
        ));
    }

    let mut compressor = Compress::new(ColorSpace::JCS_RGB);
    compressor.set_size(width, height);
    compressor.set_quality(quality as f32);
    let mut encoder = compressor
        .start_compress(Vec::new())
        .context("не удалось инициализировать JPEG-кодер")?;
    encoder
        .write_scanlines(rgb)
        .context("не удалось записать JPEG-строки")?;
    let jpeg = encoder.finish().context("не удалось завершить JPEG")?;
    Ok(jpeg)
}
