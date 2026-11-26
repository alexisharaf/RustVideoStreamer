//! Rust/WASM-плеер: WebSocket → JPEG → VideoFrame → canvas + WebAudio PCM.

use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use serde_json::{from_str, from_value, Value};
use std::{cell::RefCell, rc::Rc};
use videostreamer_protocol::{parse_frame, StreamConfig, KIND_AUDIO, KIND_VIDEO};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    AudioBufferSourceNode, AudioContext, AudioContextState, CanvasRenderingContext2d, GainNode,
    HtmlButtonElement, HtmlCanvasElement, HtmlElement, MessageEvent, WebSocket,
};

type SharedPlayer = Rc<RefCell<Option<Player>>>;

struct Player {
    audio: Rc<RefCell<Option<AudioPlayer>>>,
    /// Порядок отрисовки: асинхронное декодирование JPEG может завершаться не по порядку.
    rendered_seq: Rc<RefCell<u32>>,
    /// Ограничиваем очередь декодирования, чтобы не копить устаревшие кадры.
    pending: Rc<RefCell<u32>>,
}

struct AudioPlayer {
    ctx: AudioContext,
    gain: GainNode,
    next_time: f64,
    sample_rate: u32,
    channels: u16,
    muted: Rc<RefCell<bool>>,
}

impl AudioPlayer {
    fn new(
        ctx: AudioContext,
        config: &StreamConfig,
        muted: Rc<RefCell<bool>>,
    ) -> Result<Self, JsValue> {
        let gain = ctx.create_gain()?;
        gain.connect_with_audio_node(&ctx.destination())?;
        let player = Self {
            ctx,
            gain,
            next_time: 0.0,
            sample_rate: config.sample_rate,
            channels: config.channels,
            muted,
        };
        player.apply_muted();
        Ok(player)
    }

    fn apply_muted(&self) {
        let value = if *self.muted.borrow() { 0.0 } else { 1.0 };
        self.gain.gain().set_value(value);
    }

    fn set_muted(&self, muted: bool) {
        *self.muted.borrow_mut() = muted;
        self.apply_muted();
    }

    fn feed(&mut self, pcm: &[u8]) {
        // Пока контекст suspended, current_time не идёт. Не копим очередь,
        // иначе после нажатия «Включить звук» вывалится весь буфер разом.
        if self.ctx.state() != AudioContextState::Running {
            return;
        }

        let samples_total = pcm.len() / 2;
        let frames = samples_total / self.channels as usize;
        if frames == 0 {
            return;
        }

        let mut samples = Vec::with_capacity(samples_total);
        for pair in pcm.chunks_exact(2) {
            let value = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
            samples.push(value);
        }

        let buffer = match self.ctx.create_buffer(
            self.channels as u32,
            frames as u32,
            self.sample_rate as f32,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                log(&format!("create_buffer: {:?}", err));
                return;
            }
        };

        for channel in 0..self.channels as usize {
            let mut data = vec![0f32; frames];
            for (i, sample) in data.iter_mut().enumerate() {
                *sample = samples[i * self.channels as usize + channel];
            }
            if let Err(err) = buffer.copy_to_channel(&data, channel as i32) {
                log(&format!("copy_to_channel: {:?}", err));
                return;
            }
        }

        let source: AudioBufferSourceNode = match self.ctx.create_buffer_source() {
            Ok(source) => source,
            Err(err) => {
                log(&format!("create_buffer_source: {:?}", err));
                return;
            }
        };
        source.set_buffer(Some(&buffer));
        // Источники идут через GainNode, кнопка «Включить звук» управляет им.
        if let Err(err) = source.connect_with_audio_node(&self.gain) {
            log(&format!("audio connect: {:?}", err));
            return;
        }

        let now = self.ctx.current_time() as f64;
        if self.next_time < now {
            self.next_time = now + 0.02;
        }
        if let Err(err) = source.start_with_when(self.next_time) {
            log(&format!("audio start: {:?}", err));
            return;
        }
        self.next_time += frames as f64 / self.sample_rate as f64;
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    let window = match web_sys::window() {
        Some(window) => window,
        None => return,
    };
    let document = match window.document() {
        Some(document) => document,
        None => return,
    };

    let canvas: HtmlCanvasElement = match document.get_element_by_id("video") {
        Some(el) => el.unchecked_into(),
        None => return,
    };
    let ctx: CanvasRenderingContext2d = match canvas
        .get_context("2d")
        .ok()
        .flatten()
        .map(|c| c.unchecked_into())
    {
        Some(ctx) => ctx,
        None => return,
    };
    let connect_button: HtmlButtonElement = document
        .get_element_by_id("connect")
        .expect("#connect")
        .unchecked_into();
    let audio_button: HtmlButtonElement = document
        .get_element_by_id("audio")
        .expect("#audio")
        .unchecked_into();
    let status: HtmlElement = document
        .get_element_by_id("status")
        .expect("#status")
        .unchecked_into();

    let ctx2d = Rc::new(RefCell::new(Some(ctx)));
    let size = Rc::new(RefCell::new((1280u32, 720u32)));
    let player: SharedPlayer = Rc::new(RefCell::new(None));
    // Звук выключен по умолчанию: кнопка реально включает/выключает GainNode.
    let muted = Rc::new(RefCell::new(true));
    // Контекст создаём сразу, но при необходимости resume() по кнопке.
    let audio_ctx: Rc<RefCell<Option<AudioContext>>> =
        Rc::new(RefCell::new(AudioContext::new().ok()));

    let muted_click = muted.clone();
    let audio_ctx_click = audio_ctx.clone();
    let audio_player_click = player.clone();
    let audio_button_click = audio_button.clone();
    let audio_status = status.clone();
    let audio_click = Closure::wrap(Box::new(move |_: web_sys::Event| {
        let now_muted = {
            let mut guard = muted_click.borrow_mut();
            *guard = !*guard;
            *guard
        };
        if let Some(ctx) = audio_ctx_click.borrow().as_ref() {
            if ctx.state() == AudioContextState::Suspended {
                let _ = ctx.resume();
            }
        }
        if let Some(current) = audio_player_click.borrow().as_ref() {
            if let Some(audio) = current.audio.borrow().as_ref() {
                audio.set_muted(now_muted);
            }
        }
        audio_button_click.set_text_content(Some(if now_muted {
            "Включить звук"
        } else {
            "Выключить звук"
        }));
        set_status(&audio_status, if now_muted { "звук выключен" } else { "звук включён" });
    }) as Box<dyn FnMut(web_sys::Event)>);
    audio_button.set_onclick(Some(audio_click.as_ref().unchecked_ref()));
    audio_click.forget();

    let active_ws: Rc<RefCell<Option<WebSocket>>> = Rc::new(RefCell::new(None));
    let connection_id = Rc::new(RefCell::new(0u32));

    let connect_click = {
        let player = player.clone();
        let ctx2d = ctx2d.clone();
        let size = size.clone();
        let status = status.clone();
        let audio_ctx = audio_ctx.clone();
        let button_click = connect_button.clone();
        let ws_click = active_ws.clone();
        let id_click = connection_id.clone();
        Closure::wrap(Box::new(move |_: web_sys::Event| {
            // Второй клик отключает активное соединение.
            let existing = ws_click.borrow_mut().take();
            if let Some(ws) = existing {
                let _ = ws.close();
                player.replace(None);
                button_click.set_text_content(Some("Подключиться"));
                set_status(&status, "отключено");
                let next_id = id_click.borrow().wrapping_add(1);
                *id_click.borrow_mut() = next_id;
                return;
            }

            let host = match window.location().host() {
                Ok(host) => host,
                Err(err) => {
                    set_status(&status, &format!("ошибка адреса: {:?}", err));
                    return;
                }
            };
            let scheme = if window.location().protocol().unwrap_or_default() == "https:" {
                "wss"
            } else {
                "ws"
            };
            let url = format!("{scheme}://{host}/ws");
            let ws = match WebSocket::new(&url) {
                Ok(ws) => ws,
                Err(err) => {
                    set_status(&status, &format!("не удалось открыть WebSocket: {:?}", err));
                    return;
                }
            };
            ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
            set_status(&status, "подключение…");

            let id = {
                let mut guard = id_click.borrow_mut();
                *guard = guard.wrapping_add(1);
                *guard
            };
            ws_click.borrow_mut().replace(ws.clone());
            button_click.set_text_content(Some("Отключиться"));

            let on_open_status = status.clone();
            let on_open = Closure::wrap(Box::new(move |_: web_sys::Event| {
                set_status(&on_open_status, "подключено");
            }) as Box<dyn FnMut(web_sys::Event)>);
            ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
            on_open.forget();

            let on_close_status = status.clone();
            let on_close_ws = ws_click.clone();
            let on_close_button = button_click.clone();
            let on_close_ids = id_click.clone();
            let on_close = Closure::wrap(Box::new(move |_: web_sys::Event| {
                // Устаревший close не должен сбросить новое соединение.
                if *on_close_ids.borrow() != id {
                    return;
                }
                *on_close_ws.borrow_mut() = None;
                on_close_button.set_text_content(Some("Подключиться"));
                set_status(&on_close_status, "соединение закрыто");
            }) as Box<dyn FnMut(web_sys::Event)>);
            ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
            on_close.forget();

            let on_error_status = status.clone();
            let on_error = Closure::wrap(Box::new(move |_: web_sys::Event| {
                set_status(&on_error_status, "ошибка WebSocket");
            }) as Box<dyn FnMut(web_sys::Event)>);
            ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));
            on_error.forget();

            let on_message = make_message_handler(
                player.clone(),
                ctx2d.clone(),
                size.clone(),
                canvas.clone(),
                audio_ctx.clone(),
                muted.clone(),
                status.clone(),
            );
            ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            on_message.forget();
        }) as Box<dyn FnMut(web_sys::Event)>)
    };
    connect_button.set_onclick(Some(connect_click.as_ref().unchecked_ref()));
    connect_click.forget();

    set_status(&status, "готово. Нажмите «Подключиться»");
}

fn make_message_handler(
    player: SharedPlayer,
    ctx2d: Rc<RefCell<Option<CanvasRenderingContext2d>>>,
    size: Rc<RefCell<(u32, u32)>>,
    canvas: HtmlCanvasElement,
    audio_ctx: Rc<RefCell<Option<AudioContext>>>,
    muted: Rc<RefCell<bool>>,
    status: HtmlElement,
) -> Closure<dyn FnMut(MessageEvent)> {
    Closure::wrap(Box::new(move |event: MessageEvent| {
        let data = event.data();

        if let Some(text) = data.as_string() {
            let value: Value = match from_str(&text) {
                Ok(value) => value,
                Err(err) => {
                    set_status(&status, &format!("неверная конфигурация: {err}"));
                    return;
                }
            };
            if let Some(error) = value.get("error").and_then(Value::as_str) {
                set_status(&status, &format!("ошибка камеры: {error}"));
                return;
            }
            let config: StreamConfig = match from_value(value) {
                Ok(config) => config,
                Err(err) => {
                    set_status(&status, &format!("неверная конфигурация: {err}"));
                    return;
                }
            };
            if config.version != videostreamer_protocol::VERSION {
                set_status(
                    &status,
                    &format!(
                        "несовместимая версия протокола: {} (ожидается {})",
                        config.version,
                        videostreamer_protocol::VERSION
                    ),
                );
                return;
            }
            if config.video_format != "jpeg" {
                set_status(&status, &format!("неизвестный формат видео: {}", config.video_format));
                return;
            }

            canvas.set_width(config.width);
            canvas.set_height(config.height);
            *size.borrow_mut() = (config.width, config.height);

            let audio = Rc::new(RefCell::new(
                match audio_ctx.borrow().as_ref() {
                    Some(ctx) => match AudioPlayer::new(ctx.clone(), &config, muted.clone()) {
                        Ok(player) => Some(player),
                        Err(err) => {
                            log(&format!("AudioPlayer: {}", js_error(&err)));
                            None
                        }
                    },
                    None => None,
                },
            ));
            player.replace(Some(Player {
                audio,
                rendered_seq: Rc::new(RefCell::new(0)),
                pending: Rc::new(RefCell::new(0)),
            }));
            set_status(&status, "поток запущен");
            return;
        }

        let buffer = match data.dyn_into::<js_sys::ArrayBuffer>() {
            Ok(buffer) => buffer,
            Err(_) => return,
        };
        let bytes = Uint8Array::new(&buffer).to_vec();
        let frame = match parse_frame(&bytes) {
            Ok(frame) => frame,
            Err(err) => {
                log(&format!("неверный кадр: {err:?}"));
                return;
            }
        };

        let (audio, rendered_seq, pending) = {
            let guard = player.borrow();
            let player = match guard.as_ref() {
                Some(player) => player,
                None => return,
            };
            (
                player.audio.clone(),
                player.rendered_seq.clone(),
                player.pending.clone(),
            )
        };

        match frame.meta.kind {
            KIND_VIDEO => {
                let seq = frame.meta.seq;
                let payload = frame.payload.to_vec();
                let timestamp_us = frame.meta.timestamp_us;

                if seq < *rendered_seq.borrow() {
                    return;
                }
                {
                    let mut pending_count = pending.borrow_mut();
                    if *pending_count >= 2 {
                        return;
                    }
                    *pending_count += 1;
                }

                let ctx2d = ctx2d.clone();
                let size = size.clone();
                let status = status.clone();
                spawn_local(async move {
                    let result = render_jpeg(
                        payload,
                        seq,
                        timestamp_us,
                        ctx2d,
                        size,
                        rendered_seq,
                        status,
                    )
                    .await;
                    let mut pending_count = pending.borrow_mut();
                    *pending_count = pending_count.saturating_sub(1);
                    drop(pending_count);
                    if let Err(err) = result {
                        log(&format!("jpeg render: {}", js_error(&err)));
                    }
                });
            }
            KIND_AUDIO => {
                if let Some(audio) = audio.borrow_mut().as_mut() {
                    audio.feed(frame.payload);
                }
            }
            _ => {}
        }
    }) as Box<dyn FnMut(MessageEvent)>)
}

/// Декодирует JPEG браузером и рисует результат через VideoFrame (или напрямую ImageBitmap).
async fn render_jpeg(
    payload: Vec<u8>,
    seq: u32,
    timestamp_us: u64,
    ctx2d: Rc<RefCell<Option<CanvasRenderingContext2d>>>,
    size: Rc<RefCell<(u32, u32)>>,
    rendered_seq: Rc<RefCell<u32>>,
    status: HtmlElement,
) -> Result<(), JsValue> {
    if seq < *rendered_seq.borrow() {
        return Ok(());
    }

    let blob = make_blob(&payload)?;
    let promise = call_method(&js_sys::global(), "createImageBitmap", &[blob])?;
    if promise.is_undefined() || promise.is_null() {
        return Err(JsValue::from_str("createImageBitmap недоступен"));
    }
    let promise: Promise = promise.unchecked_into();
    let bitmap: JsValue = JsFuture::from(promise).await?;

    // VideoFrame не входит в web-sys, поэтому создаём его через Reflect.
    let mut video_frame = None;
    if let Ok(ctor) = Reflect::get(&js_sys::global(), &JsValue::from_str("VideoFrame")) {
        if !ctor.is_undefined() && !ctor.is_null() {
            let init = Object::new();
            set(&init, "timestamp", &JsValue::from_f64(timestamp_us as f64));
            match construct(&ctor, &[bitmap.clone(), init.into()]) {
                Ok(frame) => video_frame = Some(frame),
                Err(err) => log(&format!("VideoFrame: {}", js_error(&err))),
            }
        }
    }
    let drawable = video_frame.as_ref().unwrap_or(&bitmap);

    let draw_result = if let Some(ctx) = ctx2d.borrow().as_ref() {
        let (width, height) = *size.borrow();
        call_method(
            ctx,
            "drawImage",
            &[
                drawable.clone(),
                JsValue::from_f64(0.0),
                JsValue::from_f64(0.0),
                JsValue::from_f64(width as f64),
                JsValue::from_f64(height as f64),
            ],
        )
        .map(|_| ())
    } else {
        Ok(())
    };

    if let Some(frame) = video_frame.as_ref() {
        let _ = call_method(frame, "close", &[]);
    }
    let _ = call_method(&bitmap, "close", &[]);

    draw_result?;
    *rendered_seq.borrow_mut() = seq;
    set_status(&status, "кадр отрисован");
    Ok(())
}

fn make_blob(data: &[u8]) -> Result<JsValue, JsValue> {
    let ctor = global_ctor("Blob")?;
    let parts = Array::new();
    let bytes: JsValue = Uint8Array::from(data).into();
    parts.push(&bytes);
    let options = Object::new();
    set(&options, "type", &JsValue::from_str("image/jpeg"));
    construct(&ctor, &[parts.into(), options.into()])
}

fn global_ctor(name: &str) -> Result<JsValue, JsValue> {
    let ctor = Reflect::get(&js_sys::global(), &JsValue::from_str(name))?;
    if ctor.is_undefined() {
        Err(JsValue::from_str(&format!("{name} не поддерживается этим браузером")))
    } else {
        Ok(ctor)
    }
}

fn construct(ctor: &JsValue, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let array = Array::new();
    for arg in args {
        array.push(arg);
    }
    let function: &Function = ctor.unchecked_ref();
    Reflect::construct(function, &array)
}

fn call_method(target: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let function: Function = Reflect::get(target, &JsValue::from_str(name))?.unchecked_into();
    let array = Array::new();
    for arg in args {
        array.push(arg);
    }
    function.apply(target, &array)
}

fn set(target: &JsValue, key: &str, value: &JsValue) {
    let _ = Reflect::set(target, &JsValue::from_str(key), value);
}

fn js_error(err: &JsValue) -> String {
    err.as_string()
        .unwrap_or_else(|| format!("{:?}", err))
}

fn set_status(status: &HtmlElement, text: &str) {
    status.set_text_content(Some(text));
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn log(message: &str);
}
