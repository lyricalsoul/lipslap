<img src=".github/icon.png" alt="lipslap icon" width="64" align="left" hspace="16">

<h3>lipslap</h3>
<p>2D image generation service<br>compatible with <a href="https://github.com/musicorum-app/ditto">ditto</a>.</p>
<br clear="left">

---
<br clear="left">

lipslap provides the following enhancements compared to the original ditto service:
- Improved performance by leveraging Rust and direct bindings to Skia
- Blazing fast **video generation** with ffmpeg and x264
- Enhanced caching and cleanup mechanisms for improved reliability
- Improved test viewer for quick development and debugging

A hello world looks like this:
```rust
struct HelloWorldTemplate;

#[async_trait]
impl Template for HelloWorldTemplate {
    fn width(&self) -> i32 {
        800
    }

    fn height(&self) -> i32 {
        400
    }

    async fn draw(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<lipslap::Draw> {
        Ok(Box::new(move |canvas| {
            canvas.draw_color(color("#1e1b4b"), skia_safe::BlendMode::Src);
            let font = lipslap::fonts::fallback(48.0);
            canvas.draw_str("Hello, world!", (60.0, 220.0), &font, &paint(color("#f5f5f5")));
        }))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let registry = Registry::new().register("hello_world", HelloWorldTemplate);
    lipslap::serve(registry, ServeOptions::from_env()).await
}

```
