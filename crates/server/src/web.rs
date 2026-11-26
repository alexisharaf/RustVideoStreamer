//! Встроенный HTTP-сервер: раздаёт Rust/WASM-плеер и транслирует медиа через WebSocket.

use anyhow::Result;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::broadcast;
use videostreamer_protocol::StreamConfig;

#[derive(Clone)]
pub struct AppState {
    pub hub: broadcast::Sender<Arc<[u8]>>,
    pub config_json: Arc<String>,
    pub web_dir: Arc<PathBuf>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/player.js", get(player_js))
        .route("/player_bg.wasm", get(player_wasm))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

async fn index(State(state): State<AppState>) -> Response {
    match read_asset(&state.web_dir, "index.html", "text/html; charset=utf-8").await {
        Ok(response) => response,
        Err(_) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))],
            "<h1>videostreamer</h1><p>Положите web/index.html в каталог --web-dir.</p>",
        )
            .into_response(),
    }
}

async fn player_js(State(state): State<AppState>) -> Response {
    read_asset(
        &state.web_dir,
        "player.js",
        "application/javascript; charset=utf-8",
    )
    .await
    .unwrap_or_else(|_| missing_asset("player.js — сначала соберите wasm-плеер"))
}

async fn player_wasm(State(state): State<AppState>) -> Response {
    read_asset(
        &state.web_dir,
        "player_bg.wasm",
        "application/wasm",
    )
    .await
    .unwrap_or_else(|_| missing_asset("player_bg.wasm — сначала соберите wasm-плеер"))
}

async fn read_asset(dir: &PathBuf, name: &str, content_type: &'static str) -> Result<Response> {
    let bytes = tokio::fs::read(dir.join(name)).await?;
    Ok((
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        bytes,
    )
        .into_response())
}

fn missing_asset(message: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"))],
        format!("Отсутствует {message}"),
    )
        .into_response()
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    let config = Message::Text(state.config_json.as_str().into());
    if socket.send(config).await.is_err() {
        return;
    }

    let mut rx = state.hub.subscribe();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(data) => {
                        if socket.send(Message::Binary(data.to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        eprintln!("[ws] клиент отстаёт, пропущено кадров: {n}");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(_)) => {}
                    _ => break,
                }
            }
        }
    }
}

pub fn config_json(config: &StreamConfig) -> Result<String> {
    Ok(serde_json::to_string(config)?)
}
