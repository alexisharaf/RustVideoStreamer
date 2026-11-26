# videostreamer

Кроссплатформенный Rust-сервер, который захватывает видео с веб-камеры и звук с микрофона,
кодирует кадры в JPEG (~MJPEG) внутри процесса и отдаёт поток в браузер через встроенный
HTTP/WebSocket-сервер. Плеер в браузере написан на Rust → WASM и использует
`createImageBitmap` → `VideoFrame` → `canvas` + `WebAudio`.

Внешний `ffmpeg` не требуется.

```
Webcam (nokhwa) ──RGB24──▶ mozjpeg ──JPEG─────────────┐
Microphone (cpal) ─────────PCM s16le───────────────────┼─▶ WebSocket ─▶ WASM ─▶ canvas / AudioContext
                                                       │
Axum + Tokio HTTP-сервер: /, /player.js, /player_bg.wasm, /ws
```

## Требования

- Rust (edition 2021, тестировалось с 1.99).
- Windows: Build Tools for Visual Studio (или полная Visual Studio) с C++ workload.
- Linux: доступ к `/dev/video*` и микрофону (пользователь должен быть в группах `video`/`audio`).
  Для сборки понадобятся заголовки ALSA и V4L2, например:
  `sudo apt install pkg-config libasound2-dev libv4l-dev`.
- Браузер с `createImageBitmap` и WebAudio. `VideoFrame` используется, если доступен
  (Chrome/Edge 94+, Safari 16.4+); иначе кадр рисуется напрямую как `ImageBitmap`.

## Сборка

### Windows: подготовка окружения (если MSVC выбирается неверно)

Если сборка падает с `LNK1104: cannot open file 'msvcrt.lib'`, в PowerShell выполните:

```powershell
. .\scripts\msvc-env.ps1
```

Скрипт явно выбирает MSVC из Visual Studio 2022 и актуальный Windows SDK.
После этого команды сборки ниже работают в том же терминале.

### 1. Сервер

```bash
cargo build --release -p videostreamer-server
```

### 2. WASM-плеер

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130

cargo build --release -p player --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir web --out-name player \
  target/wasm32-unknown-unknown/release/player.wasm
```

После этого в `web/` должны появиться `player.js` и `player_bg.wasm` — их раздаёт сервер.
Готовые файлы из `release`-сборки уже лежат в `web/`, поэтому сервер можно запускать сразу.

## Выбор устройств

Сначала посмотрите, какие камеры и микрофоны видит система:

```bash
cargo run --release -p videostreamer-server -- --list-devices
```

Пример вывода:

```
Камеры:
  [0] Chicony USB2.0 Camera (index: 0)
Микрофоны (устройства ввода):
  [0] Microphone (Realtek(R) Audio) по умолчанию
```

Затем укажите номер из списка или подстроку имени:

```bash
--camera 0 --audio-device 0
--camera "Chicony" --audio-device "Realtek"
```

По умолчанию используется камера `0` и системный микрофон по умолчанию.

Если камера не открывается или выдаёт чёрное изображение, посмотрите её реальные форматы:

```bash
cargo run --release -p videostreamer-server -- --list-formats 1
```

Сервер пробует несколько стратегий выбора формата (ближайший MJPEG → нужное разрешение →
нужный FPS → максимальное разрешение → любой доступный). Разрешение и FPS в конфигурации —
фактические, выбранные камерой, а не обязательно запрошенные `--width`/`--height`/`--fps`.
Если камеру открыть не удалось, ошибка отображается в статусе браузера вместо чёрного экрана.

## Запуск

```bash
cargo run --release -p videostreamer-server -- \
  --host 0.0.0.0 \
  --port 8080 \
  --camera 0 \
  --audio-device 0 \
  --width 1280 \
  --height 720 \
  --fps 30 \
  --jpeg-quality 80
```

Откройте `http://localhost:8080`, нажмите **Подключиться**, затем **Включить звук**.
Кнопка подключения становится **Отключиться** и закрывает WebSocket по повторному нажатию.
Звук выключен по умолчанию: кнопка переключает `GainNode` и меняет надпись на
**Выключить звук**. Повторное нажатие снова заглушает поток.

Доступные флаги:

| Флаг | По умолчанию | Назначение |
|------|--------------|------------|
| `--host` | `0.0.0.0` | адрес прослушивания |
| `--port` | `8080` | порт HTTP/WebSocket |
| `--list-devices` | — | показать камеры и микрофоны, затем выйти |
| `--list-formats` | — | показать форматы выбранной камеры (`0` или имя), затем выйти |
| `--camera` (алиас `--camera-index`) | `0` | номер из `--list-devices` или подстрока имени камеры |
| `--audio-device` | системный по умолчанию | номер из `--list-devices` или подстрока имени микрофона |
| `--width`, `--height` | `1280`, `720` | желаемое разрешение (фактическое берётся от камеры) |
| `--fps` | `30` | частота кадров |
| `--jpeg-quality` | `80` | качество JPEG, 1–100 |
| `--web-dir` | `./web` | каталог с `index.html`, `player.js`, `player_bg.wasm` |

## Протокол

Сервер сначала шлёт текстовое WebSocket-сообщение с JSON-конфигурацией
(`version`, `width`, `height`, `fps`, `sample_rate`, `channels`, `video_format`, `audio_format`),
затем бинарные сообщения:

| Смещение | Размер | Поле |
|----------|--------|------|
| 0 | 1 | `kind`: 1 — видео, 2 — аудио |
| 1 | 8 | `timestamp_us` (little endian) |
| 9 | 4 | `duration_us` |
| 13 | 2 | `flags` (зарезервировано) |
| 15 | 4 | `seq` |
| 19 | … | JPEG (для видео) или PCM s16le (для аудио) |

Версия протокола — `2`. Клиент проверяет её и отказывается декодировать несовместимый поток.

## Ограничения

- Нет аутентификации: подключиться может любой, кто знает адрес.
- Поток широковещательный: все клиенты получают одинаковые кадры.
- MJPEG передаёт каждый кадр целиком: это проще и надёжнее H.264, но требует больше трафика
  (примерно 5–20 Мбит/с для 720p30 в зависимости от качества и содержимого).
- Аудио передаётся как PCM s16le (просто и надёжно, но требует больше трафика, чем AAC).
- Декодирование JPEG в браузере асинхронное; плеер ограничивает очередь и пропускает
  устаревшие кадры, чтобы не накапливать задержку.

## Устранение неполадок

- **`Unable to open camera`** — проверьте index камеры, права доступа и то, что камеру
  не занимает другая программа. На Linux: `ls /dev/video*`.
- **`LNK1104: cannot open file 'msvcrt.lib'`** — выполните `. .\scripts\msvc-env.ps1`
  в PowerShell и пересоберите. Если MSVC 2022 не установлен, поставьте C++ workload.
- **Чёрный canvas** — откройте консоль браузера: сервер должен отдавать `player.js`
  и `player_bg.wasm` без 404, а конфигурация должна содержать `video_format: jpeg`.
