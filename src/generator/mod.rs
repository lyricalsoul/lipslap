mod image;
#[cfg(target_os = "linux")]
mod jpeg;
mod video;
mod x264;

pub use image::OutputFormat;

use crate::imaging::{generation_cache_dir, write_atomic};
use crate::template::{GenerateData, Registry};
use std::sync::LazyLock;
use std::time::Instant;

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

    let id = data.id.take().unwrap_or_else(|| if clip.is_some() { request_id(&data) } else { random_id() });
    // the id becomes a file name, so it must not be able to point outside the results folder.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        anyhow::bail!("Invalid id");
    }
    let path = |extension: &str| generation_cache_dir().join(format!("{id}.{extension}"));
    if clip.is_some() && crate::imaging::touch(&path(video::EXTENSION)).await {
        return Ok(GenerateOutcome { id, time_ms: start.elapsed().as_millis(), extension: video::EXTENSION });
    }

    let draw = template.draw(client, &data).await?;
    let (width, height) = (template.width(), template.height());
    let format = template.output_format();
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

/// The same for the same request, so its video can be reused. Only until a restart, which may change how themes look.
fn request_id(data: &GenerateData) -> String {
    use sha1::{Digest, Sha1};
    static SALT: LazyLock<String> = LazyLock::new(random_id);

    let request = format!("{}|{}|{:?}|{}", *SALT, data.theme, data.overlays, data.data);
    hex::encode(Sha1::digest(request))
}

pub(crate) fn random_id() -> String {
    use std::hash::{BuildHasher, RandomState};

    // the standard library seeds every RandomState from the system's random source.
    let random = || RandomState::new().hash_one(0);
    format!("{:016x}{:016x}", random(), random())
}
