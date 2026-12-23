//! Image loading, with a disk cache.
mod cache;
mod download;
mod resize;

pub use cache::{
    cache_dir, clear_cache, create_directories, generation_cache_dir, get_image_from_disk, hashed_image_url,
    is_image_cached, save_image,
};
pub(crate) use cache::{cached_file, is_newer_than, save_file, touch, write_atomic};
pub use download::download_image;
pub(crate) use download::{fetch, once};
pub use resize::{average_luminance, resize_cover_jpeg};

use tokio::fs;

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
        once(hashed_image_url(url, x, y), download_image(client, url, x, y, high_quality)).await?
    };

    skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(&bytes), None)
        .ok_or_else(|| anyhow::anyhow!("failed to decode image {url}"))
}

pub async fn load_image_from_assets(path: &str, x: u32, y: u32) -> anyhow::Result<skia_safe::Image> {
    // don't cache assets on disk: the cache survives deploys, so we'd keep drawing the old art
    let source = fs::read(format!("./assets/images/{path}")).await?;
    let bytes = resize_cover_jpeg(&source, x, y, true)
        .ok_or_else(|| anyhow::anyhow!("failed to decode/resize asset {path}"))?;

    skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(&bytes), None)
        // decode now so we don't do it on every draw
        .and_then(|image| image.make_raster_image(None, skia_safe::image::CachingHint::Disallow))
        .ok_or_else(|| anyhow::anyhow!("failed to decode asset {path}"))
}
