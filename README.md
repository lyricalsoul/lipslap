<img src=".github/icon.png" alt="lipslap icon" width="64" align="left">

<h1>lipslap</h1>
<p>2D image generation service compatible with <a href="https://github.com/musicorum-app/ditto">ditto</a>. Used in production by <a href="https://github.com/lyricalsoul/opengirae">giraê</a>.</p>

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

You can easily test your templates using the built-in test viewer.
![prev1](.github/prev1.png)
The test viewer shows you total generation time and how long each step took.
![prev2](.github/prev2.png)