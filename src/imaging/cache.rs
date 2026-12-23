use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::fs;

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

/// Path of a cached file. Also marks it as used, so the cleanup keeps it.
pub(crate) async fn cached_file(name: &str) -> Option<PathBuf> {
    let path = cache_dir().join(name);
    touch(&path).await.then_some(path)
}

pub(crate) async fn save_file(name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    fs::create_dir_all(cache_dir()).await?;
    let path = cache_dir().join(name);
    write_atomic(&path, bytes).await?;
    Ok(path)
}

/// Bumps the file's modified time. Returns false if it doesn't exist.
pub(crate) async fn touch(path: &Path) -> bool {
    let Ok(file) = fs::File::options().append(true).open(path).await else {
        return false;
    };
    let _ = file.into_std().await.set_modified(SystemTime::now());
    true
}

/// Returns false if the file doesn't exist.
pub(crate) async fn is_newer_than(path: &Path, age: Duration) -> bool {
    let modified = fs::metadata(path).await.and_then(|m| m.modified());
    modified.is_ok_and(|time| time.elapsed().unwrap_or_default() < age)
}

/// Writes to a temp file and renames it, so nobody reads half a file.
pub(crate) async fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", crate::generator::random_id()));
    fs::write(&tmp, bytes).await?;
    fs::rename(&tmp, path).await
}

pub async fn clear_cache() -> std::io::Result<()> {
    remove_older_than(&cache_dir(), 2.0).await?;
    remove_older_than(&generation_cache_dir(), 1.0).await?;
    Ok(())
}

async fn remove_older_than(dir: &PathBuf, max_age_days: f64) -> std::io::Result<()> {
    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        // someone else may have deleted it already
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
