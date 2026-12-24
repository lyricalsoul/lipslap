use async_trait::async_trait;
use lipslap::{Animation, Clip, Cover, Draw, GenerateData, Registry, Template, imaging, toolbox};
use skia_safe::Color;
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

const W: i32 = 400;
const H: i32 = 320;

/// Red background, cover at (300, 100). `data` has the cover and audio URLs.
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

/// Serves the fixtures. Add `?anything` to a name to get a URL that isn't cached yet.
static FIXTURES: LazyLock<Fixtures> = LazyLock::new(|| {
    use std::io::{Read, Write};
    let dir = std::env::temp_dir().join(format!("lipslap-video-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    unsafe { std::env::set_var("CACHE_DIR", dir.join("cache")) };
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    // a second of blue, then a second of green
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

/// Returns the file name.
async fn poster(cover: Option<&str>, audio: Option<&str>, note: &str) -> String {
    let data = serde_json::json!({ "cover": cover.map(url), "audio": audio.map(url), "note": note });
    imaging::create_directories().await.unwrap();
    let registry = Registry::new().register("poster", Poster);
    let data = GenerateData { id: None, theme: "poster".into(), overlays: vec![], still: false, data };
    let outcome = lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap();
    format!("{}.{}", outcome.id, outcome.extension)
}

fn file(name: &str) -> String {
    imaging::generation_cache_dir().join(name).to_str().unwrap().to_owned()
}

/// Type and duration of each stream.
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
            // after -i, because it can't seek inside a picture
            .args(["-v", "error", "-i", &file(name), "-ss", &seconds.to_string(), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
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
        // the cover reaches its tilted sides but not the rounded corners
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

    // different profile, same album: new video, no second download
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

/// Two seconds: a blue square on the left, then on the right. `data` can break it halfway.
struct Slider;

#[async_trait]
impl Template for Slider {
    fn width(&self) -> i32 {
        W
    }
    fn height(&self) -> i32 {
        H
    }
    async fn animation(&self, _client: &reqwest::Client, meta: &GenerateData) -> anyhow::Result<Option<Animation>> {
        let breaks = meta.data["breaks"].as_bool().unwrap_or(false);
        let audio_url = meta.data["audio"].as_str().map(str::to_owned);
        let square = toolbox::Piece::new(skia_safe::Rect::from_xywh(0.0, 0.0, 100.0, 100.0), |canvas| {
            canvas.clear(Color::BLUE);
        })
        .unwrap();
        let draw = move |canvas: &skia_safe::Canvas, t: f32| {
            assert!(!breaks || t < 0.5, "broken on purpose");
            canvas.clear(Color::RED);
            // not restored, and it can't leak into the next frame
            canvas.translate((if t < 0.5 { 50.0 } else { 250.0 }, 100.0));
            square.draw(canvas);
        };
        Ok(Some(Animation { seconds: 2.0, audio_url, draw: Box::new(draw) }))
    }
}

async fn slider(data: serde_json::Value, still: bool, overlays: Vec<lipslap::OverlaySpec>) -> String {
    imaging::create_directories().await.unwrap();
    let registry = Registry::new().register("slider", Slider);
    let data = GenerateData { id: None, theme: "slider".into(), overlays, still, data };
    let outcome = lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap();
    format!("{}.{}", outcome.id, outcome.extension)
}

const LEFT: (i32, i32) = (100, 150);
const RIGHT: (i32, i32) = (300, 150);

#[tokio::test]
async fn an_animation_moves_and_loops_for_as_long_as_the_song() {
    let _ = &*FIXTURES;
    let silent = slider(serde_json::json!({}), false, vec![]).await;
    assert_streams(&silent, &[("video", 2.0)]);
    let with_song = slider(serde_json::json!({ "audio": url("short.m4a?i") }), false, vec![]).await;
    assert_streams(&with_song, &[("video", 5.0), ("audio", 5.0)]);
    for (seconds, blue, red) in [(0.0, LEFT, RIGHT), (0.9, LEFT, RIGHT), (1.1, RIGHT, LEFT), (2.1, LEFT, RIGHT), (3.1, RIGHT, LEFT)] {
        let frame = Frame::at(&with_song, seconds);
        frame.assert(blue, BLUE);
        frame.assert(red, RED);
    }
    assert_eq!(slider(serde_json::json!({}), false, vec![]).await, silent);
}

#[tokio::test]
async fn an_animation_can_be_a_picture_of_its_first_moment() {
    let _ = &*FIXTURES;
    let still = slider(serde_json::json!({ "note": "still" }), true, vec![]).await;
    let overlay = slider(serde_json::json!({ "note": "still" }), false, vec!["anything".into()]).await;
    let broken = slider(serde_json::json!({ "breaks": true }), false, vec![]).await;
    for name in [still, overlay, broken] {
        assert!(name.ends_with(".jpg"), "{name}");
        let frame = Frame::at(&name, 0.0);
        frame.assert(LEFT, BLUE);
        frame.assert(RIGHT, RED);
    }
}

#[tokio::test]
async fn still_also_stops_clips() {
    imaging::create_directories().await.unwrap();
    let registry = Registry::new().register("poster", Poster);
    let data = serde_json::json!({ "cover": url("cover.mp4?j") });
    let data = GenerateData { id: None, theme: "poster".into(), overlays: vec![], still: true, data };
    let outcome = lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap();
    assert_eq!(outcome.extension, "jpg");
}
