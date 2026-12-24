//! Puts encoded frames and a song in an mp4.
use crate::ffmpeg::TempFile;
use std::ffi::{CString, c_char, c_double, c_int};
use std::path::PathBuf;

unsafe extern "C" {
    fn lipslap_write_mp4(
        path: *const c_char,
        h264: *const u8,
        sizes: *const c_int,
        frames: c_int,
        fps: c_int,
        width: c_int,
        height: c_int,
        song: *const c_char,
        max_seconds: c_double,
    ) -> c_int;
}

/// Encoded frames, one after the other.
#[derive(Default)]
pub struct Stream {
    h264: Vec<u8>,
    /// Bytes of each frame. Negative if it doesn't need the ones before it.
    sizes: Vec<c_int>,
}

impl Stream {
    /// Every encoder starts with a full picture, so the first frame of a stream has to come from a new one.
    pub fn push(&mut self, frame: &[u8]) {
        let size = frame.len() as c_int;
        self.sizes.push(if self.sizes.is_empty() { -size } else { size });
        self.h264.extend_from_slice(frame);
    }

    pub fn append(&mut self, mut other: Self) {
        self.h264.append(&mut other.h264);
        self.sizes.append(&mut other.sizes);
    }

    pub fn frames(&self) -> usize {
        self.sizes.len()
    }

    /// Without a song it plays once. With one, it repeats until the song ends or gets to `max_seconds`.
    pub async fn into_mp4(self, fps: u32, width: usize, height: usize, song: Option<PathBuf>, max_seconds: u32) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(self.frames() > 0, "a video needs at least one frame");
        let output = TempFile::new("mp4", &[]).await?;
        let path = CString::new(output.path())?;
        let song = song.map(|song| CString::new(song.into_os_string().into_encoded_bytes())).transpose()?;
        let error = tokio::task::spawn_blocking(move || {
            // safety: the pointers live until the end of this closure, and `sizes` adds up to `h264`
            unsafe {
                lipslap_write_mp4(
                    path.as_ptr(),
                    self.h264.as_ptr(),
                    self.sizes.as_ptr(),
                    self.frames() as c_int,
                    fps as c_int,
                    width as c_int,
                    height as c_int,
                    song.as_ref().map_or(std::ptr::null(), |song| song.as_ptr()),
                    max_seconds as c_double,
                )
            }
        })
        .await?;
        anyhow::ensure!(error == 0, "failed to write the mp4 (ffmpeg error {error})");
        Ok(tokio::fs::read(output.path()).await?)
    }
}
