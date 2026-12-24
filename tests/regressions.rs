use async_trait::async_trait;
use lipslap::{Draw, GenerateData, Registry, Template, imaging, toolbox};
use std::sync::OnceLock;

struct Blank;

#[async_trait]
impl Template for Blank {
    fn width(&self) -> i32 {
        8
    }
    fn height(&self) -> i32 {
        8
    }
    async fn draw(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Draw> {
        Ok(Box::new(|_| {}))
    }
}

// CACHE_DIR is an env var, so all the tests share a folder
async fn setup() -> &'static std::path::Path {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("lipslap-test-{}", std::process::id()));
        unsafe { std::env::set_var("CACHE_DIR", dir.join("cache")) };
        dir
    });
    imaging::create_directories().await.unwrap();
    dir
}

async fn generate(id: Option<&str>) -> anyhow::Result<String> {
    let registry = Registry::new().register("blank", Blank);
    let data = GenerateData { id: id.map(Into::into), theme: "blank".into(), overlays: vec![], still: false, data: serde_json::Value::Null };
    Ok(lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await?.id)
}

#[tokio::test]
async fn ids_cannot_escape_the_results_folder() {
    let dir = setup().await;
    assert!(generate(Some("../../escaped")).await.is_err());
    assert!(!dir.join("escaped.jpg").exists());
    assert_eq!(generate(Some("abc-123_X")).await.unwrap(), "abc-123_X");
}

async fn generate_with(data: serde_json::Value) -> String {
    let registry = Registry::new().register("blank", Blank);
    let data = GenerateData { id: None, theme: "blank".into(), overlays: vec![], still: false, data };
    lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap().id
}

fn modified(id: &str) -> std::time::SystemTime {
    imaging::generation_cache_dir().join(format!("{id}.jpg")).metadata().unwrap().modified().unwrap()
}

#[tokio::test]
async fn the_same_request_reuses_the_image_for_ten_minutes() {
    setup().await;
    let id = generate_with(serde_json::json!({"bio": "one"})).await;
    let drawn = modified(&id);
    assert_eq!(generate_with(serde_json::json!({"bio": "one"})).await, id);
    assert_eq!(modified(&id), drawn, "it was drawn again");

    // someone who edits their profile has to see it right away
    assert_ne!(generate_with(serde_json::json!({"bio": "two"})).await, id);

    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60);
    std::fs::File::options()
        .append(true)
        .open(imaging::generation_cache_dir().join(format!("{id}.jpg")))
        .unwrap()
        .set_modified(old)
        .unwrap();
    generate_with(serde_json::json!({"bio": "one"})).await;
    assert!(modified(&id) > old, "it was never drawn again");
}

#[tokio::test]
async fn an_image_with_its_own_id_is_always_drawn() {
    setup().await;
    generate(Some("mine")).await.unwrap();
    let drawn = modified("mine");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    generate(Some("mine")).await.unwrap();
    assert!(modified("mine") > drawn);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_image_is_never_read_half_written() {
    setup().await;
    let full = vec![7u8; 8_000_000];
    imaging::save_image("race", 1, 1, &full).await.unwrap();
    // two requests download and save the same new card while a third one reads it
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let full = full.clone();
            tokio::spawn(async move {
                for _ in 0..60 {
                    imaging::save_image("race", 1, 1, &full).await.unwrap();
                }
            })
        })
        .collect();
    let mut reads = 0;
    while writers.iter().any(|w| !w.is_finished()) {
        let read = imaging::get_image_from_disk("race", 1, 1).await.unwrap();
        assert_eq!(read.len(), full.len(), "after {reads} good reads");
        reads += 1;
    }
    assert!(reads > 0);
}

#[test]
fn malformed_colors_do_not_panic() {
    assert_eq!(toolbox::color("#f0a"), toolbox::color("#ff00aa"));
    for bad in ["", "#", "#12", "#é1é1é", "red"] {
        toolbox::color(bad);
    }
}

// serves the responses in order, then keeps repeating the last. also counts requests
fn image_server(responses: Vec<Vec<u8>>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/{}.png", listener.local_addr().unwrap(), responses.len());
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = stream.write_all(&responses[n.min(responses.len() - 1)]);
        }
    });
    (url, hits)
}

fn ok(body: &[u8]) -> Vec<u8> {
    [format!("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len()).as_bytes(), body].concat()
}

fn png(w: i32, h: i32) -> Vec<u8> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    surface.canvas().clear(skia_safe::Color::RED);
    skia_safe::encode::image(None, &surface.image_snapshot(), skia_safe::EncodedImageFormat::PNG, 100).unwrap().as_bytes().to_vec()
}

#[tokio::test]
async fn one_failed_download_is_retried() {
    setup().await;
    let (url, hits) = image_server(vec![b"HTTP/1.1 503 Busy\r\nconnection: close\r\ncontent-length: 0\r\n\r\n".to_vec(), ok(&png(8, 8))]);
    imaging::load_image(&reqwest::Client::new(), &url, 4, 4, true).await.unwrap();
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_missing_image_is_not_retried() {
    setup().await;
    let (url, hits) = image_server(vec![b"HTTP/1.1 404 No\r\nconnection: close\r\ncontent-length: 0\r\n\r\n".to_vec()]);
    assert!(imaging::load_image(&reqwest::Client::new(), &url, 5, 5, true).await.is_err());
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn oversized_downloads_are_refused() {
    setup().await;
    let mut body = png(8, 8);
    body.resize(60 << 20, 0);
    let (url, _) = image_server(vec![ok(&body)]);
    let error = imaging::load_image(&reqwest::Client::new(), &url, 6, 6, true).await.unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
}

#[test]
fn images_with_too_many_pixels_are_refused() {
    assert!(imaging::resize_cover_jpeg(&png(20_000, 4_000), 8, 8, true).is_none());
    assert!(imaging::resize_cover_jpeg(&png(4_000, 4_000), 8, 8, true).is_some());
}

#[test]
fn numbers_roll_over_to_the_next_unit() {
    for (n, text) in [(999.0, "999"), (1000.0, "1.0k"), (999_949.0, "999.9k"), (999_950.0, "1.0m"), (999_999_999.0, "1.0b")] {
        assert_eq!(toolbox::readable_number(n), text);
    }
}

#[test]
fn shrunk_text_stays_centered() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((900, 100)).unwrap();
    surface.canvas().clear(skia_safe::Color::WHITE);
    let style = toolbox::TextStyle { family: "Helvetica", size: 40.0 };
    toolbox::write_text_centralized_considering(surface.canvas(), &toolbox::paint(skia_safe::Color::BLACK), style, &"H".repeat(30), 300.0, 60.0, 300.0);
    let pixmap = surface.peek_pixels().unwrap();
    let inked: Vec<i32> = (0..900).filter(|&x| (0..100).any(|y| pixmap.get_color((x, y)) != skia_safe::Color::WHITE)).collect();
    let (left, right) = (inked[0] - 300, 600 - inked[inked.len() - 1]);
    assert!(left >= 0 && (left - right).abs() <= 6, "left gap {left}, right gap {right}");
}

/// Rows and columns with ink, for text written at (50, 200) with 300px of room.
fn inked(text: &str, size: f32) -> (Vec<i32>, Vec<i32>) {
    let mut surface = skia_safe::surfaces::raster_n32_premul((900, 400)).unwrap();
    surface.canvas().clear(skia_safe::Color::WHITE);
    let style = toolbox::TextStyle { family: "Helvetica", size };
    let black = toolbox::paint(skia_safe::Color::BLACK);
    toolbox::write_text_considering_width(surface.canvas(), &black, style, text, skia_safe::Point::new(50.0, 200.0), 300.0);
    let pixmap = surface.peek_pixels().unwrap();
    let ink = |x, y| pixmap.get_color((x, y)) != skia_safe::Color::WHITE;
    ((0..400).filter(|&y| (0..900).any(|x| ink(x, y))).collect(), (0..900).filter(|&x| (0..400).any(|y| ink(x, y))).collect())
}

#[test]
fn a_line_of_text_stays_one_line() {
    let expected = inked("um dois tres", 40.0);
    for separator in ["\n", "\t", "\u{85}", "\u{2028}", "\u{2029}"] {
        assert_eq!(inked(&["um", "dois", "tres"].join(separator), 40.0), expected, "{separator:?}");
    }
}

#[test]
fn characters_that_cannot_be_drawn_are_removed() {
    assert_eq!(inked("re\u{7}n\u{1b}a\u{7f}n\u{e000}\u{f0000}\u{fffd}\u{ffff}", 40.0), inked("renan", 40.0));
    assert!(inked("\u{301}\u{20dd}\u{200d}\u{fe0f}\u{20e3}", 40.0).0.is_empty(), "accents with no letter were drawn");
}

#[test]
fn text_that_is_too_long_is_cut_before_it_gets_unreadable() {
    let (rows, columns) = inked(&"W".repeat(128), 50.0);
    assert!(rows.len() >= 12, "only {}px tall", rows.len());
    assert!(columns[0] >= 49 && columns[columns.len() - 1] <= 351, "ends at {}", columns[columns.len() - 1]);
}

struct Photo;

#[async_trait]
impl Template for Photo {
    fn width(&self) -> i32 {
        333
    }
    fn height(&self) -> i32 {
        201
    }
    async fn draw(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Draw> {
        Ok(Box::new(|canvas| toolbox::draw_gradient_rectangle(canvas, 0.0, 0.0, 333.0, 201.0, "#ee0d92", 0.0)))
    }
}

#[tokio::test]
async fn saved_jpegs_match_what_was_drawn() {
    setup().await;
    let data = GenerateData { id: Some("photo".into()), theme: "photo".into(), overlays: vec![], still: false, data: serde_json::Value::Null };
    generate_photo(data).await;
    let bytes = std::fs::read(imaging::generation_cache_dir().join("photo.jpg")).unwrap();
    let image = skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(&bytes), None).unwrap();
    assert_eq!((image.width(), image.height()), (333, 201));
    let image = image.make_raster_image(None, skia_safe::image::CachingHint::Disallow).unwrap();
    let top = image.peek_pixels().unwrap().get_color((166, 1));
    for (got, want) in [(top.r(), 0xee), (top.g(), 0x0d), (top.b(), 0x92)] {
        assert!((got as i32 - want).abs() <= 4, "{top:?}");
    }
}

async fn generate_photo(data: GenerateData) {
    let registry = Registry::new().register("photo", Photo);
    lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await.unwrap();
}

// 8 requests for the same new image at once. returns how many worked and how many downloads it took
async fn load_together(response: Vec<u8>, size: u32) -> (usize, usize) {
    setup().await;
    let (url, hits) = image_server(vec![response]);
    let client = reqwest::Client::new();
    let loads: Vec<_> = (0..8)
        .map(|_| {
            let (client, url) = (client.clone(), url.clone());
            tokio::spawn(async move { imaging::load_image(&client, &url, size, size, true).await.is_ok() })
        })
        .collect();
    let mut loaded = 0;
    for load in loads {
        loaded += load.await.unwrap() as usize;
    }
    (loaded, hits.load(std::sync::atomic::Ordering::SeqCst))
}

#[tokio::test]
async fn simultaneous_requests_share_one_download() {
    assert_eq!(load_together(ok(&png(8, 8)), 9).await, (8, 1));
}

#[tokio::test]
async fn simultaneous_requests_share_one_failure() {
    let missing = b"HTTP/1.1 404 No\r\nconnection: close\r\ncontent-length: 0\r\n\r\n".to_vec();
    assert_eq!(load_together(missing, 10).await, (0, 1));
}

#[tokio::test]
async fn a_failure_is_not_remembered() {
    setup().await;
    let missing = b"HTTP/1.1 404 No\r\nconnection: close\r\ncontent-length: 0\r\n\r\n".to_vec();
    let (url, _) = image_server(vec![missing, ok(&png(8, 8))]);
    let client = reqwest::Client::new();
    assert!(imaging::load_image(&client, &url, 11, 11, true).await.is_err());
    assert!(imaging::load_image(&client, &url, 11, 11, true).await.is_ok());
}

#[test]
fn rows_mix_shapes_at_one_height_inside_the_area() {
    let area = skia_safe::Rect::from_xywh(100.0, 100.0, 1720.0, 880.0);
    for squares in 0..=10 {
        let ratios: Vec<f32> = (0..10).map(|i| if i < squares { 1.0 } else { 220.0 / 310.0 }).collect();
        let cells = lipslap::toolbox::row_layout(&ratios, area, 50.0);
        assert_eq!(cells.len(), 10);
        for (cell, ratio) in cells.iter().zip(&ratios) {
            assert!((cell.w / cell.h - ratio).abs() < 0.001 && (cell.h - cells[0].h).abs() < 0.001);
            assert!(cell.x >= 99.9 && cell.x + cell.w <= 1820.1 && cell.y >= 99.9 && cell.y + cell.h <= 980.1);
        }
        for pair in cells.windows(2).filter(|p| p[0].y == p[1].y) {
            assert!((pair[1].x - pair[0].x - pair[0].w - 50.0).abs() < 0.01);
        }
    }
    assert!(lipslap::toolbox::row_layout(&[], area, 50.0).is_empty());
}

#[test]
fn a_grid_of_ten_cards_stays_where_it_was() {
    let area = skia_safe::Rect::from_xywh(100.0, 100.0, 1720.0, 880.0);
    let cells = lipslap::toolbox::grid_layout(10, area, 220.0 / 310.0, 50.0);
    // five columns, limited by the height: (880 - 50) / 2
    assert!((cells[0].h - 415.0).abs() < 0.01 && (cells[0].y - 100.0).abs() < 0.01);
    assert!((cells[5].y - 565.0).abs() < 0.01 && (cells[4].x + cells[4].w + cells[0].x - 1920.0).abs() < 0.01);
}
