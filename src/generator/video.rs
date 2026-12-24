//! Makes videos: themes that move, or a picture with a moving cover, a song or both.
//! For covers, we only touch the pixels around them and tell x264 the rest didn't change.
use super::x264::Encoder;
use crate::ffmpeg::{self, TempFile};
use crate::imaging::{cached_file, fetch, once, save_file};
use crate::logging::timed_async;
use crate::template::{Clip, Cover, DrawAt};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

const SCOPE: &str = "generator.video";
pub const EXTENSION: &str = "mp4";
const FPS: u32 = 24;
/// For videos where nothing moves.
const STILL_FPS: u32 = 5;
const MAX_SECONDS: u32 = 30;
/// x264's quality, lower is better.
const QUALITY: u32 = 18;
/// Looks the same as 18 when everything moves, and the file is 40% of the size.
const ANIMATION_QUALITY: u32 = 26;
/// Someone is waiting for this and we already have the still image.
const LIMIT: Duration = Duration::from_secs(10);
/// Can be longer than `LIMIT`, it keeps going in the background for the next request.
const PREPARE_LIMIT: Duration = Duration::from_secs(60);

/// `pixels` is the picture in RGBA.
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

/// Draws and encodes a loop of a theme that moves.
pub async fn animate(
    client: &reqwest::Client,
    seconds: f32,
    song: Option<&str>,
    draw: Arc<Mutex<DrawAt>>,
    width: i32,
    height: i32,
) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(seconds > 0.0 && seconds <= MAX_SECONDS as f32, "an animation can't last {seconds} seconds");
    let frames = ((seconds * FPS as f32).round() as usize).max(1);
    tokio::time::timeout(LIMIT, async {
        let song = async { prepare(client, song?, "m4a", String::new()).await };
        let (stream, song) = tokio::join!(
            timed_async(SCOPE, "draw and encode frames", encode_animation(draw, frames, width, height)),
            timed_async(SCOPE, "prepare song", song)
        );
        timed_async(SCOPE, "write mp4", finish(stream?, frames, FPS, song.as_deref())).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("the video took too long"))?
}

/// One thread draws while another encodes.
async fn encode_animation(draw: Arc<Mutex<DrawAt>>, frames: usize, width: i32, height: i32) -> anyhow::Result<Vec<u8>> {
    let permit = encoder_permit().await?;
    let (w, h) = (width as usize, height as usize);
    let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(2);
    // blocking threads can't be cancelled, so the drawing stops when this is dropped with the request
    let waiting = Arc::new(());
    let watch = Arc::downgrade(&waiting);

    let drawing = tokio::task::spawn_blocking(move || {
        let mut draw = draw.lock().map_err(|_| anyhow::anyhow!("the theme failed to draw"))?;
        let mut surface = super::image::draw_surface(width, height, |_| {})?;
        for i in 0..frames {
            if watch.strong_count() == 0 {
                break;
            }
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::TRANSPARENT);
            let saved = canvas.save();
            draw(canvas, i as f32 / frames as f32);
            canvas.restore_to_count(saved);
            // only fails if the encoder stopped, and its error is the one that matters
            if sender.blocking_send(to_i420(&super::image::read_pixels(&mut surface)?, w, h)?).is_err() {
                break;
            }
        }
        anyhow::Ok(())
    });
    let encoding = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut encoder = Encoder::new(w, h, FPS, ANIMATION_QUALITY)?;
        let mut stream = Vec::new();
        while let Some(frame) = receiver.blocking_recv() {
            stream.extend_from_slice(encoder.encode(&frame, None)?);
        }
        anyhow::Ok(stream)
    });
    let (drawn, stream) = tokio::join!(drawing, encoding);
    drop(waiting);
    let stream = stream??;
    drawn??;
    Ok(stream)
}

/// Each encode keeps a core busy, and the bot runs on the same machine.
async fn encoder_permit() -> anyhow::Result<OwnedSemaphorePermit> {
    static ENCODERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));
    Ok(ENCODERS.clone().acquire_owned().await?)
}

/// The area around the cover, aligned to x264's 16x16 blocks.
#[derive(Clone, Copy)]
struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    /// Size of the scaled cover. A bit bigger than asked, so the mask hides its edges.
    side: usize,
    /// Size of the box around the tilted cover, and its position inside the region.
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

    /// Scales and tilts the cover ahead of time, so each render only reads a small video.
    fn filter(&self, cover: &Cover) -> String {
        let Self { width, height, side, tilted, offset: (x, y), .. } = self;
        let angle = cover.degrees.to_radians();
        format!(
            "fps={FPS},scale={side}:{side}:force_original_aspect_ratio=increase,crop={side}:{side},format=gbrp,\
             rotate={angle}:ow={tilted}:oh={tilted},pad={width}:{height}:{x}:{y},\
             scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"
        )
    }

    /// Alpha mask of the cover, with the tilt and rounded corners.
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

/// Downloads and converts a cover or song, or finds it in the cache. None if it's broken.
async fn prepare(client: &reqwest::Client, url: &str, extension: &'static str, filter: String) -> Option<PathBuf> {
    let name = format!("{}.{extension}", hex::encode(Sha1::digest(format!("{url}|{filter}"))));
    if let Some(path) = cached_file(&name).await {
        return Some(path);
    }
    let (client, source, target) = (client.clone(), url.to_owned(), name.clone());
    // spawned so the work isn't lost if we hit the time limit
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
        // scaling a cover uses every core, so do one at a time. songs are just copied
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

/// Encodes one loop of the cover, or a still video without one. Returns the stream and its frame count.
async fn encode_loop(
    moving: Option<(Cover, Region, PathBuf)>,
    fps: u32,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
) -> anyhow::Result<(Vec<u8>, usize)> {
    let permit = encoder_permit().await?;

    let Some((cover, region, file)) = moving else {
        return tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let picture = to_i420(&pixels, width, height)?;
            let unchanged = vec![1; width.div_ceil(16) * height.div_ceil(16)];
            let mut encoder = Encoder::new(width, height, fps, QUALITY)?;
            let mut stream = encoder.encode(&picture, None)?.to_vec();
            let frames = (fps * MAX_SECONDS) as usize;
            for _ in 1..frames {
                stream.extend_from_slice(encoder.encode(&picture, Some(&unchanged))?);
            }
            Ok((stream, frames))
        })
        .await?;
    };

    // encode while ffmpeg is still decoding. if the request is dropped the channel closes and this stops
    let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(8);
    let encode = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut picture = to_i420(&pixels, width, height)?;
        let mask = Mask::new(region.mask(&cover)?, &region);
        let under = region.copy_from(&picture, width, height);
        let unchanged = region.unchanged_outside(width, height);
        let mut encoder = Encoder::new(width, height, fps, QUALITY)?;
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

/// Loops the video for as long as the song and writes the mp4. Without a song it plays once.
async fn finish(stream: Vec<u8>, frames: usize, fps: u32, song: Option<&Path>) -> anyhow::Result<Vec<u8>> {
    let output = TempFile::new(EXTENSION, &[]).await?;
    // -shortest doesn't work here, it lets a few extra seconds of video through
    let seconds = match song {
        Some(song) => ffmpeg::duration(song).await?.min(MAX_SECONDS as f32),
        None => frames as f32 / fps as f32,
    };
    let (rate, length) = (fps.to_string(), seconds.to_string());
    // raw h264 has no timestamps, and ffmpeg drops the song without them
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

/// RGBA to I420, BT.709 limited range. Width and height must be even.
fn to_i420(rgba: &[u8], width: usize, height: usize) -> anyhow::Result<Vec<u8>> {
    use yuv::{BufferStoreMut::Borrowed, YuvConversionMode, YuvPlanarImageMut, YuvRange, YuvStandardMatrix};
    anyhow::ensure!(width.is_multiple_of(2) && height.is_multiple_of(2), "cannot encode a {width}x{height} video");
    let mut out = vec![0; width * height * 3 / 2];
    let (y, uv) = out.split_at_mut(width * height);
    let (u, v) = uv.split_at_mut(width * height / 4);
    let mut planes = YuvPlanarImageMut {
        y_plane: Borrowed(y),
        y_stride: width as u32,
        u_plane: Borrowed(u),
        u_stride: width as u32 / 2,
        v_plane: Borrowed(v),
        v_stride: width as u32 / 2,
        width: width as u32,
        height: height as u32,
    };
    let (range, matrix) = (YuvRange::Limited, YuvStandardMatrix::Bt709);
    yuv::rgba_to_yuv420(&mut planes, rgba, width as u32 * 4, range, matrix, YuvConversionMode::Balanced)?;
    Ok(out)
}

impl Region {
    /// Row by row, where the region sits in the full picture and in its own buffer, for all three planes.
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

    /// x264's block map, 1 means unchanged.
    fn unchanged_outside(&self, width: usize, height: usize) -> Vec<u8> {
        let (columns, rows) = (width.div_ceil(16), height.div_ceil(16));
        let inside = |block: usize, start: usize, size: usize| (start / 16..(start + size).div_ceil(16)).contains(&block);
        (0..rows * columns)
            .map(|i| !(inside(i % columns, self.x, self.width) && inside(i / columns, self.y, self.height)) as u8)
            .collect()
    }
}

/// Alpha for the Y, U and V planes.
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

    /// Draws `over` on top of `under`, writing into `over`.
    fn blend(&self, over: &mut [u8], under: &[u8]) {
        for ((over, under), mask) in over.iter_mut().zip(under).zip(&self.0) {
            let mask = *mask as u32;
            *over = ((*over as u32 * mask + *under as u32 * (255 - mask) + 127) / 255) as u8;
        }
    }
}
