mod image;
#[cfg(target_os = "linux")]
mod jpeg;
mod mp4;
mod video;
mod x264;

pub use image::OutputFormat;

use crate::imaging::{generation_cache_dir, write_atomic};
use crate::template::{Animation, Draw, GenerateData, Registry};
use skia_safe::Canvas;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the same request gets the same image, so asking in a loop doesn't redraw it every time.
/// Short, because an image drawn while a download was failing would stick around for as long.
const IMAGE_REUSE: Duration = Duration::from_secs(10 * 60);

pub struct GenerateOutcome {
    pub id: String,
    pub time_ms: u128,
    pub extension: &'static str,
}

pub async fn generate(
    registry: &Registry,
    client: &reqwest::Client,
    mut data: GenerateData,
) -> anyhow::Result<GenerateOutcome> {
    let start = Instant::now();
    let template = registry
        .get(&data.theme)
        .ok_or_else(|| anyhow::anyhow!("Invalid theme"))?;
    let clip = if data.still {
        None
    } else {
        template.clip(&data).await.unwrap_or_else(|e| {
            eprintln!("no video for {}: {e}", data.theme);
            None
        })
    };

    let own_id = data.id.is_some();
    let id = data.id.take().unwrap_or_else(|| request_id(&data));
    // this becomes a file name, don't let it escape the results folder
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        anyhow::bail!("Invalid id");
    }
    let path = |extension: &str| generation_cache_dir().join(format!("{id}.{extension}"));
    // a custom id can have new data, and we don't know yet if this theme is animated
    let known = clip.is_some() || (!own_id && !data.still);
    if known && crate::imaging::touch(&path(video::EXTENSION)).await {
        return Ok(GenerateOutcome { id, time_ms: start.elapsed().as_millis(), extension: video::EXTENSION });
    }
    let format = template.output_format();
    if clip.is_none() && !own_id && crate::imaging::is_newer_than(&path(format.extension()), IMAGE_REUSE).await {
        return Ok(GenerateOutcome { id, time_ms: start.elapsed().as_millis(), extension: format.extension() });
    }

    let animation = template.animation(client, &data).await?;
    let (width, height) = (template.width(), template.height());
    let overlays = std::mem::take(&mut data.overlays);
    let moves = !data.still && overlays.is_empty();

    let mut animated = None;
    let draw: Draw = match animation {
        Some(Animation { seconds, audio_url, draw }) => {
            let draw = Arc::new(Mutex::new(draw));
            if moves {
                match video::animate(client, seconds, audio_url.as_deref(), draw.clone(), width, height).await {
                    Ok(video) => animated = Some(video),
                    Err(e) => eprintln!("no video for {id}, using the image: {e}"),
                }
            }
            // the first moment can still work if a later one panicked
            Box::new(move |canvas: &Canvas| draw.lock().unwrap_or_else(PoisonError::into_inner)(canvas, 0.0))
        }
        None => template.draw(client, &data).await?,
    };
    if let Some(video) = animated {
        return save(id, video, video::EXTENSION, start).await;
    }

    let (image, pixels) = image::render_image(width, height, format, clip.is_some(), move |canvas| {
        draw(canvas);
        crate::overlay::apply_overlays(canvas, width, height, &overlays);
    })
    .await?;

    let mut result = (image, format.extension());
    if let (Some(clip), Some(pixels)) = (&clip, pixels) {
        match video::render(client, clip, width as usize, height as usize, pixels).await {
            Ok(video) => result = (video, video::EXTENSION),
            Err(e) => eprintln!("no video for {id}, using the image: {e}"),
        }
    }
    save(id, result.0, result.1, start).await
}

async fn save(id: String, bytes: Vec<u8>, extension: &'static str, start: Instant) -> anyhow::Result<GenerateOutcome> {
    let time_ms = start.elapsed().as_millis();
    crate::logging::debug("generator.generate", &format!("generated {id}.{extension} in {time_ms}ms"));
    write_atomic(&generation_cache_dir().join(format!("{id}.{extension}")), &bytes).await?;
    Ok(GenerateOutcome { id, time_ms, extension })
}

/// Same request, same id, so we can reuse the result. Changes on restart because the themes may have changed.
fn request_id(data: &GenerateData) -> String {
    use sha1::{Digest, Sha1};
    static SALT: LazyLock<String> = LazyLock::new(random_id);

    let request = format!("{}|{}|{:?}|{}|{}", *SALT, data.theme, data.overlays, data.still, data.data);
    hex::encode(Sha1::digest(request))
}

pub(crate) fn random_id() -> String {
    use std::hash::{BuildHasher, RandomState};

    // RandomState is seeded by the OS, which saves us a rand dependency
    let random = || RandomState::new().hash_one(0);
    format!("{:016x}{:016x}", random(), random())
}
