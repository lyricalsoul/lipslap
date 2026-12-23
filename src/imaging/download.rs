use super::cache::{hashed_image_url, save_image};
use super::resize::resize_cover_jpeg;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{OnceCell, Semaphore};

const MAX_DOWNLOAD_BYTES: usize = 50 << 20;
fn is_mp4(url: &str, content_type: Option<&str>) -> bool {
    content_type.is_some_and(|ct| ct.starts_with("video/"))
        || url.split(['?', '#']).next().unwrap_or(url).to_lowercase().ends_with(".mp4")
}

async fn extract_first_frame(video: &[u8]) -> anyhow::Result<Vec<u8>> {
    // a file, not a pipe: an mp4 may keep its index at the end.
    let tmp = crate::ffmpeg::TempFile::new("mp4", video).await?;
    let args = ["-i", tmp.path(), "-frames:v", "1", "-f", "image2", "-vcodec", "png", "pipe:1"];
    crate::ffmpeg::run(&args, Vec::new(), Duration::from_secs(10)).await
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
pub(super) async fn download_image_once(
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
