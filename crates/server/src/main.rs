mod audio;
mod devices;
mod video;
mod web;

use anyhow::Result;
use clap::Parser;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::broadcast;
use videostreamer_protocol::StreamConfig;

#[derive(Parser, Debug)]
#[command(name = "videostreamer", about = ".Webcam + microphone → browser (Rust/WASM)")]
struct Args {
    #[arg(long, default_value = "0.0.0.0")]
    host: String,
    #[arg(long, default_value_t = 8080)]
    port: u16,
    /// Камера: номер из --list-devices или подстрока имени (по умолчанию 0).
    #[arg(long, visible_alias = "camera-index", default_value = "0")]
    camera: String,
    /// Микрофон: номер из --list-devices или подстрока имени (по умолчанию системный).
    #[arg(long)]
    audio_device: Option<String>,
    /// Вывести список камер и микрофонов и выйти.
    #[arg(long)]
    list_devices: bool,
    /// Показать поддерживаемые форматы выбранной камеры (номер или имя).
    #[arg(long, value_name = "CAMERA")]
    list_formats: Option<String>,
    #[arg(long, default_value_t = 1280)]
    width: u32,
    #[arg(long, default_value_t = 720)]
    height: u32,
    #[arg(long, default_value_t = 30)]
    fps: u32,
    #[arg(long, default_value_t = 80)]
    jpeg_quality: u8,
    #[arg(long)]
    web_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if args.list_devices {
        devices::print_all()?;
        return Ok(());
    }
    if let Some(selector) = args.list_formats.as_deref() {
        let camera = devices::resolve_camera(selector)?;
        video::list_formats(camera)?;
        return Ok(());
    }
    if args.fps == 0 {
        anyhow::bail!("--fps должен быть больше нуля");
    }

    let audio_source = match audio::select(args.audio_device.as_deref()) {
        Ok(source) => Some(source),
        Err(err) => {
            eprintln!("[audio] микрофон недоступен, будет только видео: {err}");
            None
        }
    };

    let (video_tx, _) = broadcast::channel::<Arc<[u8]>>(64);
    let (audio_tx, _) = broadcast::channel::<Arc<[u8]>>(64);
    let (ready_tx, ready_rx) =
        tokio::sync::oneshot::channel::<Result<StreamConfig, String>>();

    let sample_rate = audio_source
        .as_ref()
        .map(|source| source.format.sample_rate)
        .unwrap_or(48_000);
    let channels = audio_source
        .as_ref()
        .map(|source| source.format.channels)
        .unwrap_or(1);

    let camera = devices::resolve_camera(&args.camera)?;
    println!("[video] выбранная камера: {}", camera.as_string());
    let video_args = video::VideoArgs {
        camera,
        width: args.width,
        height: args.height,
        fps: args.fps,
        jpeg_quality: args.jpeg_quality,
    };
    let video_tx2 = video_tx.clone();
    let video_task = tokio::task::spawn_blocking(move || {
        if let Err(err) = video::run(video_args, video_tx2, ready_tx, sample_rate, channels) {
            eprintln!("[video] остановка: {err:#}");
        }
    });

    let ready = ready_rx
        .await
        .map_err(|_| anyhow::anyhow!("video stream did not become ready"))?;
    let config_json = match ready {
        Ok(config) => Arc::new(web::config_json(&config)?),
        Err(err) => {
            eprintln!("[video] {err}");
            Arc::new(serde_json::json!({ "error": err }).to_string())
        }
    };

    if let Some(source) = audio_source {
        let audio_tx2 = audio_tx.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(err) = audio::run(source, audio_tx2) {
                eprintln!("[audio] остановка: {err:#}");
            }
        });
    }

    let web_dir = match args.web_dir {
        Some(dir) => dir,
        None => std::env::current_dir()?.join("web"),
    };
    if !web_dir.exists() {
        eprintln!(
            "[web] каталог {} не найден: следует собрать wasm-плеер",
            web_dir.display()
        );
    }

    let state = web::AppState {
        hub: video_tx,
        audio_hub: audio_tx.clone(),
        config_json,
        web_dir: Arc::new(web_dir),
    };

    // Обычный плеер получает видео и звук из одного hub'а. Аудиограф подписывается
    // на audio_hub напрямую, чтобы не передавать лишние видеокадры.
    let multiplexed = state.clone();
    tokio::spawn(async move {
        let mut rx = audio_tx.subscribe();
        while let Ok(msg) = rx.recv().await {
            let _ = multiplexed.hub.send(msg);
        }
    });

    let addr: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("[web] откройте http://{}", addr);
    axum::serve(listener, web::router(state)).await?;

    video_task.abort();
    Ok(())
}
