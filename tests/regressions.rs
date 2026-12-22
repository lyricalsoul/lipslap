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

// one shared folder: the cache location comes from the process environment.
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
    let data = GenerateData { id: id.map(Into::into), theme: "blank".into(), overlays: vec![], data: serde_json::Value::Null };
    Ok(lipslap::generator::generate(&registry, &reqwest::Client::new(), data).await?.id)
}

#[tokio::test]
async fn ids_cannot_escape_the_results_folder() {
    let dir = setup().await;
    assert!(generate(Some("../../escaped")).await.is_err());
    assert!(!dir.join("escaped.jpg").exists());
    assert_eq!(generate(Some("abc-123_X")).await.unwrap(), "abc-123_X");
}

#[tokio::test]
async fn generated_ids_are_not_a_repeated_timestamp() {
    setup().await;
    let id = generate(None).await.unwrap();
    assert_eq!(id.len(), 32, "{id}");
    assert_ne!(id[..16], id[16..]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_image_is_never_read_half_written() {
    setup().await;
    let full = vec![7u8; 8_000_000];
    imaging::save_image("race", 1, 1, &full).await.unwrap();
    // two requests for the same new card both download and save it while a third reads it.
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
