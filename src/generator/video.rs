//! Turning a picture into a video: a cover that moves over it, a song, or both.
//! Only the small region around the cover is touched for each frame; everything else is marked as unchanged.
use super::x264::Encoder;
use crate::ffmpeg::{self, TempFile};
use crate::imaging::{cached_file, fetch, once, save_file};
use crate::logging::timed_async;
use crate::template::{Clip, Cover};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

const SCOPE: &str = "generator.video";
pub const EXTENSION: &str = "mp4";
const FPS: u32 = 24;
/// When only the song plays there is nothing to see moving, but players still expect frames.
const STILL_FPS: u32 = 5;
const MAX_SECONDS: u32 = 30;
/// Whoever asked is waiting, and the still image is ready.
const LIMIT: Duration = Duration::from_secs(10);
/// Preparing a cover or song may take longer: it goes on in the background, for the next request.
const PREPARE_LIMIT: Duration = Duration::from_secs(60);

/// `pixels` are the picture's, in RGBA.
pub async fn render(client: &reqwest::Client, clip: &Clip, width: usize, height: usize, pixels: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    tokio::time::timeout(LIMIT, async {
        let region = clip.cover.as_ref().map(|cover| Region::around(cover, width, height)).transpose()?;
        let cover = async {
            let (cover, region) = clip.cover.as_ref().zip(region.as_ref())?;
            prepare(client, &cover.url, "clip.mp4", region.filter(cover)).await
        };
        let song = async { prepare(client, clip.audio_url.as_deref()?, "m4a", String::new()).await };
        let (cover, song) = tokio::join!(
            timed_async(SCOPE, "prepare cover", cover),
            timed_async(SCOPE, "prepare song", song)
        );
        anyhow::ensure!(cover.is_some() || song.is_some(), "neither the cover nor the song could be used");

        let moving = clip.cover.clone().zip(region).zip(cover).map(|((c, r), file)| (c, r, file));
        let fps = if moving.is_some() { FPS } else { STILL_FPS };
        let encoding = encode_loop(moving, fps, width, height, pixels);
        let (stream, frames) = timed_async(SCOPE, "encode frames", encoding).await?;
        timed_async(SCOPE, "write mp4", finish(stream, frames, fps, song.as_deref())).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("the video took too long"))?
}

/// The part of the picture the cover may touch, aligned to the encoder's 16x16 blocks.
#[derive(Clone, Copy)]
struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    /// Side of the scaled cover, a little larger than asked so that its own edge stays under the mask.
    side: usize,
    /// Side of the square that holds it once tilted, and where that starts inside the region.
    tilted: usize,
    offset: (usize, usize),
}

impl Region {
    fn around(cover: &Cover, width: usize, height: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(cover.size >= 1.0 && cover.size <= 4096.0, "invalid cover size");
        let side = cover.size.ceil() as usize + 4;
        let (sin, cos) = cover.degrees.to_radians().sin_cos();
        let tilted = (((sin.abs() + cos.abs()) * side as f32).ceil() as usize).next_multiple_of(2);
        let start = |center: f32| (center - tilted as f32 / 2.0).round();
        let (left, top) = (start(cover.center.0), start(cover.center.1));
        anyhow::ensure!(
            left >= 0.0 && top >= 0.0 && left as usize + tilted <= width && top as usize + tilted <= height,
            "the cover does not fit in the picture"
        );
        let (left, top) = (left as usize, top as usize);
        let (x, y) = (left / 16 * 16, top / 16 * 16);
        Ok(Self {
            x,
            y,
            width: (left + tilted).next_multiple_of(16).min(width) - x,
            height: (top + tilted).next_multiple_of(16).min(height) - y,
            side,
            tilted,
            offset: (left - x, top - y),
        })
    }

    /// Scales and tilts the source once, so that rendering only has to read a small video.
    fn filter(&self, cover: &Cover) -> String {
        let Self { width, height, side, tilted, offset: (x, y), .. } = self;
        let angle = cover.degrees.to_radians();
        format!(
            "fps={FPS},scale={side}:{side}:force_original_aspect_ratio=increase,crop={side}:{side},format=gbrp,\
             rotate={angle}:ow={tilted}:oh={tilted},pad={width}:{height}:{x}:{y},\
             scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"
        )
    }

    /// How much of each pixel the cover fills, from 0 to 255: a tilted square with rounded corners.
    fn mask(&self, cover: &Cover) -> anyhow::Result<Vec<u8>> {
        let half = cover.size / 2.0;
        let mut surface = super::image::draw_surface(self.width as i32, self.height as i32, |canvas| {
            canvas.translate((cover.center.0 - self.x as f32, cover.center.1 - self.y as f32));
            canvas.rotate(cover.degrees, None);
            let white = crate::toolbox::paint(skia_safe::Color::WHITE);
            crate::toolbox::draw_rounded_rect(canvas, -half, -half, cover.size, cover.size, cover.radius, &white);
        })?;
        Ok(super::image::read_pixels(&mut surface)?.chunks_exact(4).map(|pixel| pixel[3]).collect())
    }
}

/// Downloads a cover or a song and brings it into the shape we need, once. None if it cannot be used.
async fn prepare(client: &reqwest::Client, url: &str, extension: &'static str, filter: String) -> Option<PathBuf> {
    let name = format!("{}.{extension}", hex::encode(Sha1::digest(format!("{url}|{filter}"))));
    if let Some(path) = cached_file(&name).await {
        return Some(path);
    }
    let (client, source, target) = (client.clone(), url.to_owned(), name.clone());
    // in its own task, so that running out of time does not throw the work away.
    let work = tokio::spawn(once(name.clone(), async move {
        if cached_file(&target).await.is_some() {
            return Ok(Vec::new());
        }
        let input = TempFile::new("media", &fetch(&client, &source).await?.0).await?;
        let output = TempFile::new("mp4", &[]).await?;
        let seconds = MAX_SECONDS.to_string();
        let mut args = vec!["-i", input.path(), "-t", &seconds];
        if filter.is_empty() {
            args.extend(["-map", "0:a:0", "-c", "copy"]);
        } else {
            args.extend(["-map", "0:v:0", "-vf", &filter, "-c:v", "libx264", "-preset", "superfast", "-crf", "14"]);
        }
        args.push(output.path());
        // shrinking a cover uses every processor it can get, so one at a time. Songs are only copied.
        static COVERS: Semaphore = Semaphore::const_new(1);
        let _permit = if filter.is_empty() { None } else { Some(COVERS.acquire().await?) };
        ffmpeg::run(&args, Vec::new(), PREPARE_LIMIT).await?;
        save_file(&target, &tokio::fs::read(output.path()).await?).await?;
        Ok(Vec::new())
    }));
    match work.await.map_err(anyhow::Error::from).and_then(|done| done) {
        Ok(_) => cached_file(&name).await,
        Err(e) => {
            eprintln!("cannot use {url}: {e}");
            None
        }
    }
}

/// Encodes the picture with the cover's frames in it, or on its own. Returns the stream and its number of frames.
async fn encode_loop(
    moving: Option<(Cover, Region, PathBuf)>,
    fps: u32,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
) -> anyhow::Result<(Vec<u8>, usize)> {
    // each one keeps a processor busy, which the bot needs too.
    static ENCODERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));
    let permit = ENCODERS.clone().acquire_owned().await?;

    let Some((cover, region, file)) = moving else {
        return tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let picture = to_i420(&pixels, width, height);
            let unchanged = vec![1; width.div_ceil(16) * height.div_ceil(16)];
            let mut encoder = Encoder::new(width, height, fps)?;
            let mut stream = encoder.encode(&picture, None)?.to_vec();
            let frames = (fps * MAX_SECONDS) as usize;
            for _ in 1..frames {
                stream.extend_from_slice(encoder.encode(&picture, Some(&unchanged))?);
            }
            Ok((stream, frames))
        })
        .await?;
    };

    // frames arrive while the earlier ones are encoded. If this request is dropped the channel closes, which ends the encoding.
    let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(8);
    let encode = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut picture = to_i420(&pixels, width, height);
        let mask = Mask::new(region.mask(&cover)?, &region);
        let under = region.copy_from(&picture, width, height);
        let unchanged = region.unchanged_outside(width, height);
        let mut encoder = Encoder::new(width, height, fps)?;
        let (mut stream, mut frames) = (Vec::new(), 0);
        while let Some(mut frame) = receiver.blocking_recv() {
            mask.blend(&mut frame, &under);
            region.copy_to(&mut picture, &frame, width, height);
            stream.extend_from_slice(encoder.encode(&picture, (frames > 0).then_some(&unchanged))?);
            frames += 1;
        }
        anyhow::Ok((stream, frames))
    });
    let read = ffmpeg::read_frames(&file, region.width * region.height * 3 / 2, sender).await;
    let encoded = encode.await??;
    read?;
    anyhow::ensure!(encoded.1 > 0, "the cover has no frames");
    Ok(encoded)
}

/// Repeats the loop for as long as the song, or plays it once without one, and wraps it into an mp4.
async fn finish(stream: Vec<u8>, frames: usize, fps: u32, song: Option<&Path>) -> anyhow::Result<Vec<u8>> {
    let output = TempFile::new(EXTENSION, &[]).await?;
    // not left to -shortest: it lets through several seconds of video that were already waiting.
    let seconds = match song {
        Some(song) => ffmpeg::duration(song).await?.min(MAX_SECONDS as f32),
        None => frames as f32 / fps as f32,
    };
    let (rate, length) = (fps.to_string(), seconds.to_string());
    // the raw stream has no timestamps. Without them ffmpeg leaves the song out, and still reports success.
    let timestamps = format!("setts=pts=N:dts=N:duration=1:time_base=1/{fps}");
    let mut args = vec!["-r", &rate, "-f", "h264", "-i", "pipe:0"];
    let input = if let Some(song) = song {
        args.extend(["-i", song.to_str().unwrap_or_default(), "-map", "0:v", "-map", "1:a"]);
        stream.repeat(((fps as f32 * seconds).ceil() as usize).div_ceil(frames))
    } else {
        stream
    };
    args.extend(["-c", "copy", "-bsf:v", &timestamps, "-t", &length, "-movflags", "+faststart", output.path()]);
    ffmpeg::run(&args, input, LIMIT).await?;

    let video = tokio::fs::read(output.path()).await?;
    let has = |kind: &[u8]| video.windows(kind.len()).any(|bytes| bytes == kind);
    anyhow::ensure!(has(b"vide") && (song.is_none() || has(b"soun")), "the video came out without its picture or sound");
    Ok(video)
}

/// RGBA to the encoder's format: full size brightness, then two color planes at half size. BT.709, limited range.
fn to_i420(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let weigh = |p: &[i32; 3], [r, g, b]: [i32; 3], base: i32| ((r * p[0] + g * p[1] + b * p[2] + (base << 16) + (1 << 15)) >> 16) as u8;
    let mut out = Vec::with_capacity(width * height * 3 / 2);
    out.extend(rgba.chunks_exact(4).map(|p| weigh(&[p[0] as i32, p[1] as i32, p[2] as i32], [11966, 40254, 4064], 16)));
    for weights in [[-6596, -22188, 28784], [28784, -26145, -2639]] {
        for rows in rgba.chunks_exact(width * 8) {
            let (top, bottom) = rows.split_at(width * 4);
            out.extend(top.chunks_exact(8).zip(bottom.chunks_exact(8)).map(|(a, b)| {
                let average = std::array::from_fn(|i| (a[i] as i32 + a[i + 4] as i32 + b[i] as i32 + b[i + 4] as i32 + 2) / 4);
                weigh(&average, weights, 128)
            }));
        }
    }
    out
}

impl Region {
    /// For each of the three planes: where the region's rows are in the whole picture, and in the region itself.
    fn rows(&self, width: usize, height: usize) -> impl Iterator<Item = (std::ops::Range<usize>, std::ops::Range<usize>)> + use<> {
        let Self { x, y, width: w, height: h, .. } = *self;
        let (picture, region) = (width * height, w * h);
        [(0, 0, 1), (picture, region, 2), (picture * 5 / 4, region * 5 / 4, 2)].into_iter().flat_map(move |(from, to, scale)| {
            (0..h / scale).map(move |row| {
                let start = from + (y / scale + row) * (width / scale) + x / scale;
                let own = to + row * (w / scale);
                (start..start + w / scale, own..own + w / scale)
            })
        })
    }

    fn copy_from(&self, picture: &[u8], width: usize, height: usize) -> Vec<u8> {
        self.rows(width, height).flat_map(|(whole, _)| picture[whole].iter().copied()).collect()
    }

    fn copy_to(&self, picture: &mut [u8], part: &[u8], width: usize, height: usize) {
        for (whole, own) in self.rows(width, height) {
            picture[whole].copy_from_slice(&part[own]);
        }
    }

    /// The encoder's block map: 1 everywhere except in the region.
    fn unchanged_outside(&self, width: usize, height: usize) -> Vec<u8> {
        let (columns, rows) = (width.div_ceil(16), height.div_ceil(16));
        let inside = |block: usize, start: usize, size: usize| (start / 16..(start + size).div_ceil(16)).contains(&block);
        (0..rows * columns)
            .map(|i| !(inside(i % columns, self.x, self.width) && inside(i / columns, self.y, self.height)) as u8)
            .collect()
    }
}

/// A mask for all three planes.
struct Mask(Vec<u8>);

impl Mask {
    fn new(mut full: Vec<u8>, region: &Region) -> Self {
        let w = region.width;
        let half: Vec<u8> = (0..region.height / 2)
            .flat_map(|y| (0..w / 2).map(move |x| (2 * y * w + 2 * x, 2 * (y + 1) * w - w + 2 * x)))
            .map(|(a, b)| ((full[a] as u16 + full[a + 1] as u16 + full[b] as u16 + full[b + 1] as u16 + 2) / 4) as u8)
            .collect();
        full.extend_from_slice(&half);
        full.extend_from_slice(&half);
        Self(full)
    }

    /// Keeps `over` where the mask is full and `under` where it is empty.
    fn blend(&self, over: &mut [u8], under: &[u8]) {
        for ((over, under), mask) in over.iter_mut().zip(under).zip(&self.0) {
            let mask = *mask as u32;
            *over = ((*over as u32 * mask + *under as u32 * (255 - mask) + 127) / 255) as u8;
        }
    }
}
