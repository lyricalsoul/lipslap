use sha1::{Digest, Sha1};
use skia_safe::{
    surfaces, AlphaType, ColorType, EncodedImageFormat, ISize, ImageInfo, Rect, SamplingOptions,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};
use tokio::fs;
use tokio::sync::{OnceCell, Semaphore};

const MAX_DOWNLOAD_BYTES: usize = 50 << 20;
/// Decoding takes 4 bytes per pixel, so this is about 256 MB. A small file can unpack to far more.
const MAX_PIXELS: i64 = 64_000_000;

pub fn cache_dir() -> PathBuf {
    std::env::var("CACHE_DIR")
        .unwrap_or_else(|_| ".cache/ditto".into())
        .into()
}

pub fn generation_cache_dir() -> PathBuf {
    std::env::var("EXPORT_DIR")
        .unwrap_or_else(|_| format!("{}/generated", cache_dir().display()))
        .into()
}

pub async fn create_directories() -> std::io::Result<()> {
    fs::create_dir_all(cache_dir()).await?;
    fs::create_dir_all(generation_cache_dir()).await?;
    Ok(())
}

pub fn hashed_image_url(id: &str, x: u32, y: u32) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{id}?size={x}x{y}"));
    hex::encode(hasher.finalize())
}

pub fn is_image_cached(id: &str, x: u32, y: u32) -> bool {
    cache_dir()
        .join(format!("{}.jpg", hashed_image_url(id, x, y)))
        .is_file()
}

pub async fn get_image_from_disk(id: &str, x: u32, y: u32) -> Option<Vec<u8>> {
    fs::read(cache_dir().join(format!("{}.jpg", hashed_image_url(id, x, y))))
        .await
        .ok()
}

pub async fn save_image(id: &str, x: u32, y: u32, image: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(cache_dir()).await?;
    write_atomic(&cache_dir().join(format!("{}.jpg", hashed_image_url(id, x, y))), image).await
}

/// Writes to a temporary name first, so nobody can read a half-written file.
async fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", crate::generator::random_id()));
    fs::write(&tmp, bytes).await?;
    fs::rename(&tmp, path).await
}

pub fn resize_cover_jpeg(bytes: &[u8], x: u32, y: u32, high_quality: bool) -> Option<Vec<u8>> {
    let image =
        skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(bytes), None)?;

    if image.width() as i64 * image.height() as i64 > MAX_PIXELS {
        return None;
    }

    let (src_w, src_h) = (image.width() as f32, image.height() as f32);
    let (dst_w, dst_h) = (x as f32, y as f32);

    let scale = (src_w / dst_w).min(src_h / dst_h);
    let (crop_w, crop_h) = (dst_w * scale, dst_h * scale);
    let (crop_x, crop_y) = ((src_w - crop_w) / 2.0, (src_h - crop_h) / 2.0);
    let src_rect = Rect::from_xywh(crop_x, crop_y, crop_w, crop_h);
    let dst_rect = Rect::from_xywh(0.0, 0.0, dst_w, dst_h);

    let info = ImageInfo::new(
        ISize::new(x as i32, y as i32),
        ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );
    let mut surface = surfaces::raster(&info, None, None)?;
    let canvas = surface.canvas();

    let sampling = if high_quality {
        SamplingOptions::from(skia_safe::CubicResampler::mitchell())
    } else {
        SamplingOptions::default()
    };
    canvas.draw_image_rect_with_sampling_options(
        &image,
        Some((&src_rect, skia_safe::canvas::SrcRectConstraint::Strict)),
        dst_rect,
        sampling,
        &skia_safe::Paint::default(),
    );

    let snapshot = surface.image_snapshot();
    
    let format = if image.alpha_type() == AlphaType::Opaque {
        EncodedImageFormat::JPEG
    } else {
        EncodedImageFormat::PNG
    };
    let quality = if format == EncodedImageFormat::JPEG { 90 } else { 100 };
    let data = skia_safe::encode::image(None, &snapshot, format, quality)?;
    Some(data.as_bytes().to_vec())
}

fn is_mp4(url: &str, content_type: Option<&str>) -> bool {
    content_type.is_some_and(|ct| ct.starts_with("video/"))
        || url.split(['?', '#']).next().unwrap_or(url).to_lowercase().ends_with(".mp4")
}

async fn extract_first_frame(video: &[u8]) -> anyhow::Result<Vec<u8>> {
    let tmp_path = std::env::temp_dir().join(format!("lipslap-frame-{}.mp4", crate::generator::random_id()));
    fs::write(&tmp_path, video).await?;

    let result = tokio::process::Command::new("ffmpeg")
        .args(["-i", tmp_path.to_str().unwrap(), "-frames:v", "1", "-f", "image2", "-vcodec", "png", "pipe:1"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let result = tokio::time::timeout(Duration::from_secs(10), result).await;
    let _ = fs::remove_file(&tmp_path).await;

    let output = result.map_err(|_| anyhow::anyhow!("ffmpeg timed out"))?.map_err(|e| anyhow::anyhow!("failed to spawn ffmpeg: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("ffmpeg exited {}: {stderr}", output.status);
        anyhow::bail!("ffmpeg failed to extract first frame ({})", output.status);
    }
    Ok(output.stdout)
}

pub async fn download_image(
    client: &reqwest::Client,
    url: &str,
    x: u32,
    y: u32,
    high_quality: bool,
) -> anyhow::Result<Vec<u8>> {
    let mut response = client.get(url).send().await;
    // one quick retry, or a single hiccup would lose the whole image. Not after a timeout: the caller is out of time too.
    if response.as_ref().map_or_else(|e| !e.is_timeout(), |r| r.status().is_server_error()) {
        response = client.get(url).send().await;
    }
    let mut response = response?;
    if !response.status().is_success() {
        anyhow::bail!("failed to download image {url} (status {})", response.status());
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_DOWNLOAD_BYTES {
            anyhow::bail!("image {url} is too large");
        }
        bytes.extend_from_slice(&chunk);
    }

    let bytes = if is_mp4(url, content_type.as_deref()) {
        extract_first_frame(&bytes).await?
    } else {
        bytes
    };

    // decoding and scaling takes tens of milliseconds, too long to hold up the async runtime. One per cpu, since more only compete.
    static RESIZES: LazyLock<Semaphore> =
        LazyLock::new(|| Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get())));
    let _permit = RESIZES.acquire().await?;
    let resized = tokio::task::spawn_blocking(move || resize_cover_jpeg(&bytes, x, y, high_quality))
        .await?
        .ok_or_else(|| anyhow::anyhow!("failed to decode/resize image {url}"))?;
    save_image(url, x, y, &resized).await?;
    Ok(resized)
}

type Download = Arc<OnceCell<Result<Vec<u8>, String>>>;

/// Like `download_image`, but simultaneous calls for the same image share one download and its result.
async fn download_image_once(
    client: &reqwest::Client,
    url: &str,
    x: u32,
    y: u32,
    high_quality: bool,
) -> anyhow::Result<Vec<u8>> {
    static RUNNING: LazyLock<Mutex<HashMap<String, Download>>> = LazyLock::new(Default::default);

    let key = hashed_image_url(url, x, y);
    let download = RUNNING.lock().unwrap().entry(key.clone()).or_default().clone();
    // if the request doing the download is dropped, one of those waiting takes over.
    let result = download
        .get_or_init(|| async {
            download_image(client, url, x, y, high_quality).await.map_err(|e| e.to_string())
        })
        .await
        .clone();

    // forgotten once done: the disk cache has the image now, and a failure deserves a new try.
    let mut running = RUNNING.lock().unwrap();
    if running.get(&key).is_some_and(|current| Arc::ptr_eq(current, &download)) {
        running.remove(&key);
    }
    result.map_err(anyhow::Error::msg)
}

pub async fn load_image(
    client: &reqwest::Client,
    url: &str,
    x: u32,
    y: u32,
    high_quality: bool,
) -> anyhow::Result<skia_safe::Image> {
    let bytes = if let Some(cached) = get_image_from_disk(url, x, y).await {
        cached
    } else {
        download_image_once(client, url, x, y, high_quality).await?
    };

    skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(&bytes), None)
        .ok_or_else(|| anyhow::anyhow!("failed to decode image {url}"))
}

pub async fn load_image_from_assets(path: &str, x: u32, y: u32) -> anyhow::Result<skia_safe::Image> {
    // not cached on disk: that cache outlives a deploy, so a new version would keep drawing the old art.
    let source = fs::read(format!("./assets/images/{path}")).await?;
    let bytes = resize_cover_jpeg(&source, x, y, true)
        .ok_or_else(|| anyhow::anyhow!("failed to decode/resize asset {path}"))?;

    skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(&bytes), None)
        // decoded once here, not again on every draw.
        .and_then(|image| image.make_raster_image(None, skia_safe::image::CachingHint::Disallow))
        .ok_or_else(|| anyhow::anyhow!("failed to decode asset {path}"))
}

pub fn average_luminance(image: &skia_safe::Image, x: i32, y: i32, w: i32, h: i32) -> Option<f32> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let info = ImageInfo::new(ISize::new(w, h), ColorType::RGBA8888, AlphaType::Unpremul, None);
    let row_bytes = w as usize * 4;
    let mut pixels = vec![0u8; row_bytes * h as usize];
    if !image.read_pixels(&info, &mut pixels, row_bytes, (x, y), skia_safe::image::CachingHint::Disallow) {
        return None;
    }
    let mut total = 0f64;
    let count = (w * h) as f64;
    for px in pixels.chunks_exact(4) {
        total += px[0] as f64 * 0.299 + px[1] as f64 * 0.587 + px[2] as f64 * 0.114;
    }
    Some((total / count) as f32)
}

pub async fn clear_cache() -> std::io::Result<()> {
    remove_older_than(&cache_dir(), 2.0).await?;
    remove_older_than(&generation_cache_dir(), 1.0).await?;
    Ok(())
}

async fn remove_older_than(dir: &PathBuf, max_age_days: f64) -> std::io::Result<()> {
    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        // it may be gone already, which must not stop the rest of the cleanup.
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if metadata.is_dir() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::now());
        let age_days = modified
            .elapsed()
            .unwrap_or_default()
            .as_secs_f64()
            / 60.0
            / 60.0
            / 24.0;
        if age_days > max_age_days {
            let _ = fs::remove_file(entry.path()).await;
        }
    }
    Ok(())
}
