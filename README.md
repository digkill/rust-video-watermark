# rust-video-watermark

REST‑сервис на Rust (Actix Web) для автоматического добавления водяных знаков в видео через FFmpeg. Поддерживаются изображения и текстовые подписи (в том числе с анимацией), управление параметрами позиционирования и базовая очередь обработки.

## Требования окружения

### Зависимости
- Rust (stable) и Cargo.
- FFmpeg (включая ffprobe) в `PATH`. На Windows скачайте сборку с [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) и пропишите в `PATH`. На Linux: `sudo apt install ffmpeg`.
- Опционально: NVIDIA GPU для аппаратного ускорения (NVENC и др.).

## Установка и запуск

### Локально
```bash
# Клонирование репозитория (пример)
git clone <repo-url>
cd rust-video-watermark

# Сборка
cargo build --release

# Запуск
cargo run --release
```

Сервис по умолчанию слушает `http://0.0.0.0:8087`.
Проверка здоровья: `curl http://localhost:8087/health` (ожидаемый ответ — `OK`).
Логи выполнения FFmpeg: `RUST_LOG=info cargo run`.

### Docker
```bash
# Сборка
docker build -t rust-video-watermark .

# Запуск
docker run --rm -p 8087:8087 rust-video-watermark
```

Убедитесь, что в образе установлен FFmpeg (пример в `Dockerfile`: `RUN apt-get update && apt-get install -y ffmpeg`).

## Переменные окружения
- `HOST=0.0.0.0`, `PORT=8087` — адрес и порт HTTP-сервера.
- `FFMPEG_PATH=/path/to/ffmpeg`, `FFPROBE_PATH=/path/to/ffprobe` — явные пути к бинарям, если они не в `PATH`.
- `FFMPEG_THREADS=4` — число потоков FFmpeg.
- `.env` поддерживается через `dotenvy`.

## API

Все запросы — `POST multipart/form-data`.
Максимальный размер файла по умолчанию: 2 GB.
Выходной формат: MP4 (H.264, AAC, CRF 23, preset `veryfast`, опция `+faststart`).

### POST `/watermark/image`
Накладывает изображение (PNG/JPG с альфой) на видео.

**Query-параметры (общие):**
- `position`: `top-left` | `top-right` | `bottom-left` | `bottom-right` | `center` (по умолчанию `bottom-right`).
- `margin`: отступ от краёв в пикселях (по умолчанию `24`, можно передавать строкой `"50"`).
- `move_corners`: переключение «TikTok-анимации» по углам (`true`/`false`/`1`, по умолчанию `false`).
- `hop_sec`: интервал переключения позиции в секундах (по умолчанию `2.0`, минимум `0.1`).
- `wander_px`: амплитуда случайного дрожания в пикселях (по умолчанию `0.0`).
- `wander_hz`: частота дрожания в герцах (по умолчанию `0.25`).

**Query-параметры (изображение):**
- `scale`: масштаб логотипа относительно ширины экрана (`0.05`–`1.0`, по умолчанию `0.25`, сохраняет aspect ratio).
- `opacity`: прозрачность (`0`–`1`, по умолчанию `0.7`).

**Form-data:**
- `video`: входное видео (MP4/MKV/AVI и т.п.).
- `image`: файл с изображением (PNG/JPG).

**Пример cURL**
```bash
curl -X POST "http://localhost:8087/watermark/image?position=bottom-right&margin=24&scale=0.25&opacity=0.7&move_corners=1&hop_sec=2&wander_px=5&wander_hz=0.3" \
  -F "video=@input.mp4" \
  -F "image=@logo.png" \
  --output out_image.mp4
```

### POST `/watermark/text`
Накладывает текстовую подпись (в том числе бегущую/скачущую).

**Query-параметры:**
- Все общие параметры из `/watermark/image`.
- `text`: текст подписи (экранируйте для FFmpeg символы `:`, `'`, `\` → `\:`, `\'`, `\\`).
- `fontsize`: размер шрифта в pt (по умолчанию `36`).
- `fontcolor`: цвет в формате FFmpeg (по умолчанию `white@0.75`, поддерживаются `red@0.5`, `0xRRGGBBAA` и т.п.).
- `fontfile`: путь к шрифту `.ttf/.otf` (опционально; рекомендуется задавать явно).

**Form-data:**
- `video`: входное видео.

**Примеры cURL**
```bash
curl -X POST "http://localhost:8087/watermark/text?text=MediaRise&position=top-left&margin=32&fontsize=48&fontcolor=white@0.7&move_corners=1&hop_sec=1.5&wander_px=0" \
  -F "video=@input.mp4" \
  --output out_text.mp4
```

```bash
# Пример с пробелом и символом @
curl -X POST "http://localhost:8087/watermark/text?text=TG:%20@veo_telegram_bot&fontsize=48&fontcolor=white@0.7&margin=50&move_corners=1&hop_sec=1.5" \
  -F "video=@input.mp4" \
  --output out_telegram.mp4
```

Подсказка: в query-строке используйте `%20` для пробелов; управляйте экранированием самостоятельно.

## Позиционирование и анимация

Статичные позиции (`move_corners=false`):
- `top-left`: `x = margin`, `y = margin`.
- `top-right`: `x = W - w - margin`, `y = margin`.
- `bottom-left`: `x = margin`, `y = H - h - margin`.
- `bottom-right` (по умолчанию): `x = W - w - margin`, `y = H - h - margin`.
- `center`: `x = (W - w) / 2`, `y = (H - h) / 2`.

Анимация (`move_corners=true`): объект последовательно перемещается между `bottom-right → top-right → top-left → bottom-left` с шагом `hop_sec`.

Параметры блуждания (`wander_px > 0`): добавляют псевдослучайное смещение до `wander_px` пикселей по осям X/Y с частотой `wander_hz`.

Под капотом используются выражения FFmpeg (`eval=frame`) и шаблоны размещения.

## Кодеки и производительность

- Кодирование по умолчанию: `H.264 (libx264, veryfast, CRF 23)` + `AAC (192k)` + `faststart`.
- Для NVENC раскомментируйте в `run_ffmpeg`:
  ```rust
  args.push("-c:v".to_string());
  args.push("h264_nvenc".to_string()); // для NVIDIA
  args.push("-preset".to_string());
  args.push("p4".to_string());         // пример значения "fast"
  ```
- Для систем с NVIDIA убедитесь в наличии драйверов/CUDA. Можно выставить `FFMPEG_THREADS=0`, чтобы FFmpeg делегировал планирование GPU.

## Дальнейшее развитие

- Очередь задач — интеграция с Redis/RabbitMQ + worker (actix-rt) + webhook/email.
- Хранение в S3/MinIO через `aws-sdk-s3` и генерация pre-signed URL:
  - query-параметр `s3_bucket=my-bucket` (пример).
  - После выгрузки возвращать JSON `{ "download_url": "https://..." }`.
- Расширенная валидация query-параметров (`validator`).
- Анализ keyframe-структуры для умных вставок FFmpeg.
- Enum для входных параметров (serde) ради типобезопасности.

## Полезные заметки

- Логи FFmpeg: включайте `RUST_LOG=debug`. На Windows экранируйте `\` → `/`.
- При больших файлах используйте у `curl` `--max-time 600` или проксируйте через NGINX.
- Для `fontfile` укажите доступный шрифт (например, Arial/DejaVu), иначе FFmpeg возьмёт системный дефолт.

## Лицензия

MIT. Приветствуются PR и обратная связь!
