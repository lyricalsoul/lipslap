mod image;
#[cfg(target_os = "linux")]
mod jpeg;
mod x264;

pub use image::OutputFormat;

use crate::template::{GenerateData, Registry};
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
    let id = data.id.take().unwrap_or_else(random_id);
    // the id becomes a file name, so it must not be able to point outside the results folder.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        anyhow::bail!("Invalid id");
    }

    let template = registry
        .get(&data.theme)
        .ok_or_else(|| anyhow::anyhow!("Invalid theme"))?;

    let start = Instant::now();
    let draw = template.draw(client, &data).await?;
    let (width, height) = (template.width(), template.height());
    let format = template.output_format();
    let overlays = std::mem::take(&mut data.overlays);

    let bytes = image::render_image(width, height, format, move |canvas| {
        draw(canvas);
        crate::overlay::apply_overlays(canvas, width, height, &overlays);
    })
    .await?;
    let elapsed = start.elapsed().as_millis();
    crate::logging::debug("generator.generate", &format!("generated {} for {id} in {elapsed}ms", data.theme));

    let extension = format.extension();
    tokio::fs::write(
        crate::imaging::generation_cache_dir().join(format!("{id}.{extension}")),
        bytes,
    )
    .await?;

    Ok(GenerateOutcome {
        id,
        time_ms: elapsed,
        extension,
    })
}

pub(crate) fn random_id() -> String {
    use std::hash::{BuildHasher, RandomState};

    // the standard library seeds every RandomState from the system's random source.
    let random = || RandomState::new().hash_one(0);
    format!("{:016x}{:016x}", random(), random())
}
