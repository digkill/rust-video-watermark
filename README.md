# rust-video-watermark

REST-сервис на Rust (Actix) для водяных знаков в видео через ffmpeg.

## Запуск локально

```bash
cargo run --release

cargo run --release
По умолчанию поднимется на http://localhost:8080

Нужен ffmpeg в PATH.

Docker

docker build -t rust-video-watermark .
docker run --rm -p 8080:8080 rust-video-watermark

Эндпоинты
1) POST /watermark/image

Query:

position: top-left | top-right | bottom-left | bottom-right | center (default bottom-right)

margin: пиксели (default 24)

scale: 0.05..1.0 (default 0.25) — относительный масштаб к ширине видео

opacity: 0..1 (default 0.7)

Multipart form-data:

video: файл видео

image: файл изображения (png/jpg с альфой приветствуется)

Пример cURL:

curl -X POST "http://localhost:8080/watermark/image?position=bottom-right&margin=24&scale=0.25&opacity=0.7" \
  -F "video=@input.mp4" \
  -F "image=@logo.png" \
  --output out_image.mp4


2) POST /watermark/text

Query:

text: обязательный

position, margin — как выше

fontsize (default 36)

fontcolor (default white@0.75) — формат ffmpeg, можно red@0.5

fontfile — абсолютный путь к .ttf/.otf (опционально)

Multipart form-data:

video: файл видео

Пример cURL:

curl -X POST "http://localhost:8080/watermark/text?text=MediaRise&position=top-left&margin=32&fontsize=48&fontcolor=white@0.7" \
  -F "video=@input.mp4" \
  --output out_text.mp4


Заметки

Результат всегда mp4 (H.264, AAC copy), ускоренный -movflags +faststart.

Если исходный аудио кодек не совместим с copy, можно убрать -c:a copy и перекодировать: -c:a aac -b:a 192k.

Для больших видео подумайте о стриминговой загрузке в S3/MinIO и фоновой обработке с уведомлением.


---

# ⚙️ Пояснения по позиционированию

- `top-left`: `x=margin`, `y=margin`
- `top-right`: `x=W-w-margin`, `y=margin`
- `bottom-left`: `x=margin`, `y=H-h-margin`
- `bottom-right` (по умолчанию): `x=W-w-margin`, `y=H-h-margin`
- `center`: `x=(W-w)/2`, `y=(H-h)/2`

---

# 💡 Производительность и улучшения (по желанию)

- Включить аппаратное ускорение (NVENC/VAAPI/QSV), заменив `-c:v libx264` на профиль под вашу GPU.
- Сделать очередь задач (RabbitMQ/Redis) и асинхронный workflow с вебхуком о готовности.
- Поддержать прозрачность поверх переменного кадра (наложение внутри `filter_complex` уже умеет).
- Добавить эндпоинт с сохранением на диск/S3 и отдачей ссылки.
- Вынести конфиг позиций в enum и валидировать query (через `serde_valid`/`validator`).

---

хочешь — могу сразу добавить сохранение в **S3/MinIO** с пресайнд-ссылкой на скачивание или включить **аппаратный кодек под NVIDIA** (NVENC) для ускорения.

http://localhost:8087/watermark/text?text=TG: @veo_telegram_bot&fontsize=48&fontcolor=white@07&margin50&move_corners=1&hop_sec=1.5

