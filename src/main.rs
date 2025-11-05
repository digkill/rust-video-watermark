use actix_multipart::Multipart;
use actix_web::{get, post, web, App, HttpRequest, HttpResponse, HttpServer, Responder, http::header};
use anyhow::{Context, Result};
use futures_util::TryStreamExt as _;
use serde::Deserialize;
use serde_aux::field_attributes::deserialize_bool_from_anything;
use serde_aux::prelude::deserialize_number_from_string;
use std::{collections::HashMap, env, io::Write, path::PathBuf, process::Stdio};
use tempfile::NamedTempFile;
use tokio::{fs, process::Command};
use tracing::{error, info};
use uuid::Uuid;
use dotenvy;

#[derive(Deserialize)]
struct QueryCommon {
    /// Стартовая позиция, если move_corners=false
    #[serde(default = "default_position")]
    position: String,
    /// Отступ от краёв (px). Принимает и строки: margin="24"
    #[serde(default = "default_margin", deserialize_with = "deserialize_number_from_string")]
    margin: u32,
    /// Тикток-режим: прыжки по углам (принимает true/false, "true"/"false", 1/0)
    #[serde(default, deserialize_with = "deserialize_bool_from_anything")]
    move_corners: bool,
    /// Сколько секунд держаться в каждом углу. Принимает и строки.
    #[serde(default = "default_hop_sec", deserialize_with = "deserialize_number_from_string")]
    hop_sec: f32,
    /// Амплитуда «дрейфа» в пикселях (0 = нет)
    #[serde(default = "default_wander_px", deserialize_with = "deserialize_number_from_string")]
    wander_px: f32,
    /// Частота «дрейфа» в Гц
    #[serde(default = "default_wander_hz", deserialize_with = "deserialize_number_from_string")]
    wander_hz: f32,
}

#[derive(Deserialize)]
struct QueryImage {
    #[serde(flatten)]
    common: QueryCommon,
    /// Масштаб логотипа как доля ширины видео (0.05..1.0). Принимает и строки.
    #[serde(default = "default_scale", deserialize_with = "deserialize_number_from_string")]
    scale: f32,
    /// Прозрачность логотипа (0..1). Принимает и строки.
    #[serde(default = "default_opacity", deserialize_with = "deserialize_number_from_string")]
    opacity: f32,
}

#[derive(Deserialize)]
struct QueryText {
    #[serde(flatten)]
    common: QueryCommon,
    text: String,
    /// Размер шрифта. Принимает и строки.
    #[serde(default = "default_fontsize", deserialize_with = "deserialize_number_from_string")]
    fontsize: u32,
    #[serde(default = "default_fontcolor")]
    fontcolor: String, // "white@0.75", "red@0.5" и т.п.
    /// Абсолютный путь к .ttf/.otf
    #[serde(default)]
    fontfile: Option<String>,
}

fn default_position() -> String { "bottom-right".into() }
fn default_margin() -> u32 { 24 }
fn default_scale() -> f32 { 0.25 }
fn default_opacity() -> f32 { 0.7 }
fn default_fontsize() -> u32 { 36 }
fn default_fontcolor() -> String { "white@0.75".into() }
fn default_hop_sec() -> f32 { 2.0 }
fn default_wander_px() -> f32 { 0.0 }
fn default_wander_hz() -> f32 { 0.25 }

#[get("/health")]
async fn health() -> impl Responder {
    HttpResponse::Ok().body("OK")
}

/// Пытаемся извлечь multipart. Если заголовок отсутствует или не multipart — вернём понятную 400.
fn extract_multipart_or_400<'a>(
    req: &'a HttpRequest,
    payload: web::Payload,
) -> actix_web::Result<Multipart> {
    let ct = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !ct.to_ascii_lowercase().starts_with("multipart/form-data") {
        let msg = "Expected 'Content-Type: multipart/form-data' with fields:\n\
 - video: файл видео\n\
 - image: файл логотипа (для /watermark/image)\n\
 или\n\
 - video (для /watermark/text)\n\n\
 Примеры curl:\n\
 # ЛОГО\n\
 curl -X POST 'http://localhost:8087/watermark/image?scale=0.25&opacity=0.8&margin=160&move_corners=1&hop_sec=2' \\\n\
 -F 'video=@/path/in.mp4' -F 'image=@/path/logo.png'\n\n\
 # ТЕКСТ\n\
 curl -X POST 'http://localhost:8087/watermark/text?text=HELLO&fontsize=48&fontcolor=white@0.9&margin=200&move_corners=1&hop_sec=1.5' \\\n\
 -F 'video=@/path/in.mp4'";
        return Err(actix_web::error::ErrorBadRequest(msg));
    }
    Ok(Multipart::new(req.headers(), payload))
}

/// Сохраняет multipart части во временные файлы и возвращает пути по именам полей (`video`, `image`, …)
async fn save_multipart(mut mp: Multipart) -> actix_web::Result<HashMap<String, PathBuf>> {
    let mut files = HashMap::new();
    while let Some(field) = mp.try_next().await.map_err(actix_web::error::ErrorBadRequest)? {
        let dispo = field.content_disposition().cloned();
        let name = dispo
            .as_ref()
            .and_then(|d| d.get_name())
            .unwrap_or("file")
            .to_string();
        let mut tmp = NamedTempFile::new().map_err(actix_web::error::ErrorInternalServerError)?;
        let mut field_stream = field;
        while let Some(chunk) = field_stream
            .try_next()
            .await
            .map_err(actix_web::error::ErrorBadRequest)?
        {
            tmp.write_all(&chunk)
                .map_err(actix_web::error::ErrorInternalServerError)?;
        }
        tmp.flush().map_err(actix_web::error::ErrorInternalServerError)?;
        let (_file, final_path) = tmp
            .keep()
            .map_err(actix_web::error::ErrorInternalServerError)?;
        files.insert(name, final_path);
    }
    Ok(files)
}

fn overlay_xy(position: &str, margin: u32) -> (String, String) {
    let m = margin.to_string();
    match position {
        "top-left" => (m.clone(), m),
        "top-right" => (format!("W-w-{}", m), m),
        "bottom-left" => (m.clone(), format!("H-h-{}", m)),
        "center" => (format!("(W-w)/2"), format!("(H-h)/2")),
        _ => (format!("W-w-{}", m), format!("H-h-{}", m)), // bottom-right
    }
}

/// Порядок: br -> tr -> tl -> bl -> повтор
fn overlay_xy_corners_expr(margin: u32, hop_sec: f32) -> (String, String) {
    let m = margin.to_string();
    let hop = hop_sec.max(0.1);
    let phase = format!("mod(floor(t/{:.6}),4)", hop);
    let x = format!(
        "if(eq({p},0),W-w-{m},if(eq({p},1),W-w-{m},{m}))",
        p = phase,
        m = &m
    );
    let y = format!(
        "if(eq({p},0),H-h-{m},if(eq({p},1),{m},if(eq({p},2),{m},H-h-{m})))",
        p = phase,
        m = &m
    );
    (x, y)
}

/// Синусоидальный «дрейф»: +/- wander_px в обеих осях
fn apply_wander(x: String, y: String, wander_px: f32, wander_hz: f32) -> (String, String) {
    if wander_px <= 0.0 {
        return (x, y);
    }
    let omega = 6.28318530718 * wander_hz.max(0.01); // 2*pi*f
    let dx = format!("{:.6}*sin({:.6}*t)", wander_px, omega);
    let dy = format!("{:.6}*cos({:.6}*t)", wander_px, omega);
    (format!("({})+({})", x, dx), format!("({})+({})", y, dy))
}

fn escape_path_for_ffmpeg(p: &str) -> String {
    // Заменяем \ на / для совместимости с FFmpeg на Windows (избегаем escape-последовательностей вроде \U)
    // Затем экранируем ' внутри, если нужно
    let normalized = p.replace('\\', "/");
    format!("'{}'", normalized.replace('\'', "\\'"))
}

/// Получает ширину и высоту медиафайла (видео или изображения) с помощью ffprobe
async fn get_media_wh(path: &str) -> Result<(u32, u32)> {
    let ffprobe = env::var("FFPROBE_PATH").unwrap_or_else(|_| "ffprobe".into());
    let output = Command::new(ffprobe)
        .args([
            "-v",
            "quiet",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            path,
        ])
        .output()
        .await
        .context("failed to run ffprobe")?;
    if !output.status.success() {
        anyhow::bail!(
            "ffprobe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let parts: Vec<&str> = stdout.split(',').collect();
    if parts.len() != 2 {
        anyhow::bail!("unexpected ffprobe output: {}", stdout);
    }
    let w: u32 = parts[0]
        .parse()
        .context("invalid width")?;
    let h: u32 = parts[1]
        .parse()
        .context("invalid height")?;
    Ok((w, h))
}

/// Запускает ffmpeg, возвращает путь к выходному файлу.
async fn run_ffmpeg(args: Vec<String>, output_ext: &str) -> Result<PathBuf> {
    let output_path = std::env::temp_dir().join(format!("out-{}.{}", Uuid::new_v4(), output_ext));
    let output_path_str = output_path.to_string_lossy().to_string();
    let mut full_args = Vec::new();
    full_args.push("-fflags".into());
    full_args.push("+genpts".into());
    full_args.extend(args);
    full_args.push("-y".into());
    full_args.push(output_path_str.clone());
    let ffmpeg = env::var("FFMPEG_PATH").unwrap_or_else(|_| "ffmpeg".into());
    info!("Running ffmpeg: {} {}", ffmpeg, full_args.join(" "));
    let child = Command::new(ffmpeg)
        .arg("-nostdin")
        .args(&full_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn ffmpeg")?;
    let output = child
        .wait_with_output()
        .await
        .context("failed to wait ffmpeg")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        error!("ffmpeg failed, stderr: {}", stderr);
        error!("args: {}", full_args.join(" "));
        anyhow::bail!(
            "ffmpeg exited with status: {:?}, stderr: {}",
            output.status.code(),
            stderr
        );
    }
    Ok(output_path)
}

// =============== IMAGE WATERMARK (через movie=) ===============
#[post("/watermark/image")]
async fn watermark_image(
    req: HttpRequest,
    query: web::Query<QueryImage>,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    let q = query.into_inner();
    let mp = extract_multipart_or_400(&req, payload)?;
    let files = save_multipart(mp).await?;
    let in_video = files.get("video").ok_or_else(|| err400("Missing 'video' form field"))?;
    let in_image = files.get("image").ok_or_else(|| err400("Missing 'image' form field"))?;
    let in_video_s = in_video.to_string_lossy().to_string();
    let in_image_s = in_image.to_string_lossy().to_string();

    // Получаем размеры
    let video_wh = get_media_wh(&in_video_s)
        .await
        .map_err(err500)?;
    let (video_w, _video_h) = video_wh;
    if video_w == 0 {
        return Err(err400("Invalid video: no video stream or zero width"));
    }
    let image_wh = get_media_wh(&in_image_s)
        .await
        .map_err(err500)?;
    let (image_w, image_h) = image_wh;
    if image_w == 0 || image_h == 0 {
        return Err(err400("Invalid image: zero dimensions"));
    }

    // Вычисляем фиксированный размер логотипа
    let scale = q.scale.clamp(0.05, 1.0);
    let target_w = ((video_w as f32 * scale) as u32).max(1).min(video_w);
    let sf = target_w as f32 / image_w as f32;
    let target_h = ((image_h as f32 * sf) as u32).max(1);

    // Базовые x/y
    let (mut x_expr, mut y_expr) = if q.common.move_corners {
        overlay_xy_corners_expr(q.common.margin, q.common.hop_sec)
    } else {
        overlay_xy(&q.common.position, q.common.margin)
    };
    // Дрейф
    let (xw, yw) = apply_wander(x_expr, y_expr, q.common.wander_px, q.common.wander_hz);
    x_expr = xw;
    y_expr = yw;

    // Динамические выражения — в одинарных кавычках
    let x_quoted = format!("'{}'", x_expr);
    let y_quoted = format!("'{}'", y_expr);

    let opacity = q.opacity.clamp(0.0, 1.0);

    // movie=… (с нормализацией пути)
    let movie_path = escape_path_for_ffmpeg(&in_image_s);

    // movie -> scale (fixed) -> rgba -> полупрозрачность -> overlay (eval=frame!)
    let filter = format!(
        "movie={movie_path}[wmraw]; \
        [wmraw]scale={target_w}:{target_h},format=rgba,colorchannelmixer=aa={opacity}[wm]; \
        [0:v][wm]overlay=x={x}:y={y}:format=auto:eval=frame[v]",
        movie_path = movie_path,
        target_w = target_w,
        target_h = target_h,
        opacity = opacity,
        x = x_quoted,
        y = y_quoted
    );

    let mut args = vec![
        "-i".to_string(),
        in_video_s,
        "-filter_complex".to_string(),
        filter,
        "-map".to_string(),
        "[v]".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-profile:v".to_string(),
        "high".to_string(),
        "-level".to_string(),
        "4.1".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-crf".to_string(),
        "23".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "192k".to_string(),
        "-shortest".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-map_metadata".to_string(),
        "-1".to_string(),
        "-map_chapters".to_string(),
        "-1".to_string(),
    ];
    if let Ok(threads) = env::var("FFMPEG_THREADS") {
        args.push("-threads".into());
        args.push(threads);
    }

    let out = run_ffmpeg(args, "mp4")
        .await
        .map_err(err500)?;
    let filename = format!("watermarked-{}.mp4", Uuid::new_v4());
    let data = fs::read(&out)
        .await
        .map_err(err500)?;
    let _ = fs::remove_file(out).await;
    Ok(HttpResponse::Ok()
        .insert_header((header::CONTENT_TYPE, "video/mp4"))
        .insert_header((
            header::CONTENT_DISPOSITION,
            format!(r#"attachment; filename="{filename}""#),
        ))
        .body(data))
}

// =============== TEXT WATERMARK (drawtext) ===============
#[post("/watermark/text")]
async fn watermark_text(
    req: HttpRequest,
    query: web::Query<QueryText>,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    let q = query.into_inner();
    let mp = extract_multipart_or_400(&req, payload)?;
    let files = save_multipart(mp).await?;
    let in_video = files.get("video").ok_or_else(|| err400("Missing 'video' form field"))?;
    let in_video_s = in_video.to_string_lossy().to_string();

    let (mut x_expr, mut y_expr) = if q.common.move_corners {
        overlay_xy_corners_expr(q.common.margin, q.common.hop_sec)
    } else {
        overlay_xy(&q.common.position, q.common.margin)
    };
    // Дрейф
    let (xw, yw) = apply_wander(x_expr, y_expr, q.common.wander_px, q.common.wander_hz);
    x_expr = xw;
    y_expr = yw;

    // Для drawtext заменяем w/h на text_w/text_h
    x_expr = x_expr.replace("w", "text_w");
    y_expr = y_expr.replace("h", "text_h");

    // drawtext принимает выражения в одинарных кавычках
    let x_quoted = format!("'{}'", x_expr);
    let y_quoted = format!("'{}'", y_expr);

    let mut draw = format!(
        "text='{}':fontsize={}:fontcolor={}:x={}:y={}:fix_bounds=true",
        escape_drawtext_text(&q.text),
        q.fontsize,
        q.fontcolor,
        x_quoted,
        y_quoted
    );
    if let Some(font) = &q.fontfile {
        let font_esc = escape_path_for_ffmpeg(&font).trim_matches('\'').to_string(); // Убираем внешние ' для вставки в fontfile='...'
        draw = format!("fontfile='{}':{}", font_esc, draw);
    }
    let filter = format!("[0:v]drawtext={}[v]", draw);

    let mut args = vec![
        "-i".to_string(),
        in_video_s,
        "-filter_complex".to_string(),
        filter,
        "-map".to_string(),
        "[v]".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-profile:v".to_string(),
        "high".to_string(),
        "-level".to_string(),
        "4.1".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-crf".to_string(),
        "23".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "192k".to_string(),
        "-shortest".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-map_metadata".to_string(),
        "-1".to_string(),
        "-map_chapters".to_string(),
        "-1".to_string(),
    ];
    if let Ok(threads) = env::var("FFMPEG_THREADS") {
        args.push("-threads".into());
        args.push(threads);
    }

    let out = run_ffmpeg(args, "mp4")
        .await
        .map_err(err500)?;
    let filename = format!("watermarked-text-{}.mp4", Uuid::new_v4());
    let data = fs::read(&out)
        .await
        .map_err(err500)?;
    let _ = fs::remove_file(out).await;
    Ok(HttpResponse::Ok()
        .insert_header((header::CONTENT_TYPE, "video/mp4"))
        .insert_header((
            header::CONTENT_DISPOSITION,
            format!(r#"attachment; filename="{filename}""#),
        ))
        .body(data))
}

/// Экранирование текста для drawtext
fn escape_drawtext_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            ':' => out.push_str("\\:"),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            _ => out.push(ch),
        }
    }
    out
}

fn err400(msg: &'static str) -> actix_web::Error {
    actix_web::error::ErrorBadRequest(msg)
}

fn err500<E: std::fmt::Display>(e: E) -> actix_web::Error {
    error!("{}", e);
    actix_web::error::ErrorInternalServerError(format!("{}", e))
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let host = env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let port = env::var("PORT").unwrap_or_else(|_| "8087".into());
    let addr = format!("{}:{}", host, port);
    info!("Starting server at http://{}", addr);
    HttpServer::new(|| {
        App::new()
            // поднять лимит тела для больших аплоадов
            .app_data(web::PayloadConfig::default().limit(2_000_000_000))
            // 2 GB
            .service(health)
            .service(watermark_image)
            .service(watermark_text)
    })
        .bind(addr)?
        .run()
        .await
}