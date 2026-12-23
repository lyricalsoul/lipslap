mod image;
#[cfg(target_os = "linux")]
mod jpeg;
mod video;
mod x264;

pub use image::OutputFormat;

use crate::imaging::{generation_cache_dir, write_atomic};
use crate::template::{GenerateData, Registry};
use std::sync::LazyLock;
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
    let clip = template.clip(&data).await.unwrap_or_else(|e| {
        eprintln!("no video for {}: {e}", data.theme);
        None
    });

    let own_id = data.id.is_some();
    let id = data.id.take().unwrap_or_else(|| request_id(&data));
    // this becomes a file name, don't let it escape the results folder
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        anyhow::bail!("Invalid id");
    }
    let path = |extension: &str| generation_cache_dir().join(format!("{id}.{extension}"));
    if clip.is_some() && crate::imaging::touch(&path(video::EXTENSION)).await {
        return Ok(GenerateOutcome { id, time_ms: start.elapsed().as_millis(), extension: video::EXTENSION });
    }
    let format = template.output_format();
    if clip.is_none() && !own_id && crate::imaging::is_newer_than(&path(format.extension()), IMAGE_REUSE).await {
        return Ok(GenerateOutcome { id, time_ms: start.elapsed().as_millis(), extension: format.extension() });
    }

    let draw = template.draw(client, &data).await?;
    let (width, height) = (template.width(), template.height());
    let overlays = std::mem::take(&mut data.overlays);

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
    let (bytes, extension) = result;
    let elapsed = start.elapsed().as_millis();
    crate::logging::debug("generator.generate", &format!("generated {} for {id} in {elapsed}ms", data.theme));
    write_atomic(&path(extension), &bytes).await?;

    Ok(GenerateOutcome {
        id,
        time_ms: elapsed,
        extension,
    })
}

/// Same request, same id, so we can reuse the result. Changes on restart because the themes may have changed.
fn request_id(data: &GenerateData) -> String {
    use sha1::{Digest, Sha1};
    static SALT: LazyLock<String> = LazyLock::new(random_id);

    let request = format!("{}|{}|{:?}|{}", *SALT, data.theme, data.overlays, data.data);
    hex::encode(Sha1::digest(request))
}

pub(crate) fn random_id() -> String {
    use std::hash::{BuildHasher, RandomState};

    // RandomState is seeded by the OS, which saves us a rand dependency
    let random = || RandomState::new().hash_one(0);
    format!("{:016x}{:016x}", random(), random())
}
