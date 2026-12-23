use async_trait::async_trait;
use lipslap::{Clip, Cover, Draw, GenerateData, Registry, Template, imaging, toolbox};
use skia_safe::Color;
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

const W: i32 = 400;
const H: i32 = 320;

/// Red, with the cover at (300, 100). `data` holds the cover and audio URLs, plus anything that changes the request.
struct Poster;

#[async_trait]
impl Template for Poster {
    fn width(&self) -> i32 {
        W
    }
    fn height(&self) -> i32 {
        H
    }
    async fn draw(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Draw> {
        Ok(Box::new(|canvas| {
            canvas.clear(Color::RED);
            canvas.draw_rect(skia_safe::Rect::from_xywh(20.0, 200.0, 100.0, 60.0), &toolbox::paint(Color::WHITE));
        }))
    }
    async fn clip(&self, meta: &GenerateData) -> anyhow::Result<Option<Clip>> {
        let url = |name| meta.data[name].as_str().map(str::to_owned);
        let (cover, audio_url) = (url("cover"), url("audio"));
        if cover.is_none() && audio_url.is_none() {
            return Ok(None);
        }
        let cover = cover.map(|url| Cover { url, center: (300.0, 100.0), size: 100.0, radius: 25.0, degrees: -6.0 });
        Ok(Some(Clip { cover, audio_url }))
    }
}

struct Fixtures {
    url: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

fn ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Serves `<name>` or `<name>?anything`, so each test can use its own, uncached URL.
static FIXTURES: LazyLock<Fixtures> = LazyLock::new(|| {
    use std::io::{Read, Write};
    let dir = std::env::temp_dir().join(format!("lipslap-video-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    unsafe { std::env::set_var("CACHE_DIR", dir.join("cache")) };
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    // one second of blue, then one of green.
    ffmpeg(&[
        "-f", "lavfi", "-i", "color=blue:s=200x200:r=30:d=1", "-f", "lavfi", "-i", "color=lime:s=200x200:r=30:d=1",
        "-filter_complex", "concat,scale=out_color_matrix=bt709,format=yuv420p", "-colorspace", "bt709", &path("cover.mp4"),
    ]);
    ffmpeg(&["-f", "lavfi", "-i", "sine=d=5", "-c:a", "aac", &path("short.m4a")]);
    ffmpeg(&["-f", "lavfi", "-i", "sine=d=40", "-c:a", "aac", &path("long.m4a")]);
    std::fs::write(dir.join("broken"), "this is not media").unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits: Arc<Mutex<HashMap<String, usize>>> = Default::default();
    let counter = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, dir, counter) = (stream.unwrap(), dir.clone(), counter.clone());
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                let target = request.split(' ').nth(1).unwrap()[1..].to_owned();
                *counter.lock().unwrap().entry(target.clone()).or_default() += 1;
                if target.contains("slow") {
                    std::thread::sleep(std::time::Duration::from_secs(11));
                }
                let body = std::fs::read(dir.join(target.split('?').next().unwrap()));
                let status = if body.is_ok() { "200 OK" } else { "404 No" };
                let body = body.unwrap_or_default();
                let head = format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(&[head.as_bytes(), &body].concat());
            });
        }
    });
    Fixtures { url, hits }
});

fn url(name: &str) -> String {
    format!("{}/{name}", FIXTURES.url)
}

/// Generates the poster and returns the name of the file.
async fn poster(cover: Option<&str>, audio: Option<&str>, note: &str) -> String {
    let data = serde_json::json!({ "cover": cover.map(url), "audio": audio.map(url), "note": note });
    imaging::create_directories().await.unwrap();
    let registry = Registry::new().register("poster", Poster);
    let data = GenerateData { id: None, theme: "poster".into(), overlays: vec![], data };
    let outcome = lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap();
    format!("{}.{}", outcome.id, outcome.extension)
}

fn file(name: &str) -> String {
    imaging::generation_cache_dir().join(name).to_str().unwrap().to_owned()
}

/// Each stream's type and length in seconds.
fn streams(name: &str) -> Vec<(String, f32)> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "csv=p=0", &file(name)])
        .output()
        .unwrap();
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines().map(|l| l.split_once(',').unwrap()).map(|(kind, s)| (kind.into(), s.parse().unwrap())).collect()
}

fn assert_streams(name: &str, expected: &[(&str, f32)]) {
    let found = streams(name);
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for ((kind, seconds), (want_kind, want)) in found.iter().zip(expected) {
        assert!(kind == want_kind && (seconds - want).abs() < 0.15, "{found:?}, expected {expected:?}");
    }
}

struct Frame(Vec<u8>);

impl Frame {
    fn at(name: &str, seconds: f32) -> Self {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-ss", &seconds.to_string(), "-i", &file(name), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        assert_eq!(out.stdout.len(), (W * H * 3) as usize, "{}", String::from_utf8_lossy(&out.stderr));
        Self(out.stdout)
    }

    #[track_caller]
    fn assert(&self, (x, y): (i32, i32), want: [u8; 3]) {
        let got = &self.0[((y * W + x) * 3) as usize..][..3];
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 14), "({x}, {y}) is {got:?}, expected {want:?}");
    }
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const GREEN: [u8; 3] = [0, 255, 0];
const WHITE: [u8; 3] = [255, 255, 255];

#[tokio::test]
async fn the_cover_moves_and_loops_for_as_long_as_the_song() {
    let name = poster(Some("cover.mp4?a"), Some("short.m4a?a"), "").await;
    assert_streams(&name, &[("video", 5.0), ("audio", 5.0)]);
    for (seconds, color) in [(0.5, BLUE), (1.5, GREEN), (2.5, BLUE), (3.5, GREEN)] {
        let frame = Frame::at(&name, seconds);
        frame.assert((300, 100), color);
        // the tilted square's sides are covered, its rounded corners are not.
        for inside in [(254, 105), (346, 95), (296, 54), (304, 146)] {
            frame.assert(inside, color);
        }
        for outside in [(251, 60), (339, 51), (261, 149), (349, 140), (230, 100), (10, 10)] {
            frame.assert(outside, RED);
        }
        frame.assert((70, 230), WHITE);
    }
}

#[tokio::test]
async fn a_long_song_stops_at_thirty_seconds() {
    assert_streams(&poster(Some("cover.mp4?b"), Some("long.m4a?b"), "").await, &[("video", 30.0), ("audio", 30.0)]);
}

#[tokio::test]
async fn without_a_song_it_is_one_silent_loop() {
    assert_streams(&poster(Some("cover.mp4?c"), None, "").await, &[("video", 2.0)]);
}

#[tokio::test]
async fn a_song_alone_plays_over_the_still_picture() {
    let name = poster(None, Some("short.m4a?d"), "").await;
    assert_streams(&name, &[("video", 5.0), ("audio", 5.0)]);
    Frame::at(&name, 3.0).assert((300, 100), RED);
}

#[tokio::test]
async fn a_dead_song_leaves_the_silent_video() {
    assert_streams(&poster(Some("cover.mp4?e"), Some("missing"), "").await, &[("video", 2.0)]);
    assert_streams(&poster(Some("cover.mp4?e"), Some("broken"), "").await, &[("video", 2.0)]);
}

#[tokio::test]
async fn a_dead_cover_leaves_the_song_or_the_still_picture() {
    assert_streams(&poster(Some("broken"), Some("short.m4a?f"), "").await, &[("video", 5.0), ("audio", 5.0)]);
    for (cover, audio) in [(Some("broken"), None), (Some("missing"), Some("missing")), (None, None)] {
        let name = poster(cover, audio, "").await;
        assert!(name.ends_with(".jpg") && std::fs::metadata(file(&name)).unwrap().len() > 0, "{name}");
    }
}

#[tokio::test]
async fn the_same_request_is_only_rendered_once() {
    let first = poster(Some("cover.mp4?g"), None, "").await;
    let modified = std::fs::metadata(file(&first)).unwrap().len();
    std::fs::write(file(&first), "already there").unwrap();
    assert_eq!(poster(Some("cover.mp4?g"), None, "").await, first);
    assert_eq!(std::fs::read(file(&first)).unwrap(), b"already there", "it was rendered again ({modified} bytes)");

    // another profile with the same album: a new video, but the cover is not downloaded again.
    assert_ne!(poster(Some("cover.mp4?g"), None, "changed").await, first);
    assert_eq!(FIXTURES.hits.lock().unwrap()["cover.mp4?g"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn several_at_once_all_finish() {
    static DONE: AtomicUsize = AtomicUsize::new(0);
    let all: Vec<_> = (0..6)
        .map(|i| {
            tokio::spawn(async move {
                let name = poster(Some("cover.mp4?h"), Some("short.m4a?h"), &i.to_string()).await;
                DONE.fetch_add(name.ends_with(".mp4") as usize, Ordering::SeqCst);
            })
        })
        .collect();
    for one in all {
        one.await.unwrap();
    }
    assert_eq!(DONE.load(Ordering::SeqCst), 6);
    assert_eq!(FIXTURES.hits.lock().unwrap()["cover.mp4?h"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_cover_is_ready_for_the_next_request() {
    let start = std::time::Instant::now();
    assert!(poster(Some("cover.mp4?slow"), None, "").await.ends_with(".jpg"));
    assert!(start.elapsed().as_secs_f32() < 10.9);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert!(poster(Some("cover.mp4?slow"), None, "").await.ends_with(".mp4"));
    assert_eq!(FIXTURES.hits.lock().unwrap()["cover.mp4?slow"], 1);
}
