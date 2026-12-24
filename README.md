<img src=".github/icon.png" alt="lipslap icon" width="64" align="left">

<h1>lipslap</h1>
<p>2D image generation service compatible with <a href="https://github.com/musicorum-app/ditto">ditto</a>. Used in production by <a href="https://github.com/lyricalsoul/opengirae">giraê</a>.</p>

<br clear="left">


What it adds to the original ditto:
- Rust and direct bindings to Skia, instead of Node
- Video themes, encoded with ffmpeg and x264
- Animated themes, which also work as still pictures
- Names and bios with emoji, stacked accents or invisible characters don't break the layout
- Downloads and results are cached on disk and cleaned up every hour
- A test viewer that shows how long each step took

Hello world:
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

More in [`examples`](examples). Run one with `cargo run --example animation`.

## Setup

You need [ffmpeg](https://ffmpeg.org) in your `PATH`, and the headers of its libraries and x264. On Linux, also libjpeg-turbo.

```sh
# macOS
brew install ffmpeg x264 pkg-config
# Debian and Ubuntu
apt install ffmpeg pkg-config clang libclang-dev libavformat-dev libx264-dev libturbojpeg0-dev
```

Put your fonts (`.ttf` or `.otf`) anywhere inside `./assets/fonts`. The file name becomes the family name: `Montserrat-ExtraBold.ttf` is `Montserrat Extra Bold`. If a font doesn't have a letter, lipslap looks in your other fonts, then in the system's.

## Themes

A theme is a `Template`. Load what you need in an async function and return a closure that draws it with [skia-safe](https://github.com/rust-skia/rust-skia).

| Implement | To get |
|---|---|
| `draw` | A picture |
| `draw` and `clip` | A picture with a looping square video on top, a song, or both |
| `animation` | A video where everything can move, with or without a song |

`output_format` picks between JPEG, PNG and WebP for pictures. Videos are always MP4, 24 frames per second and up to 30 seconds. If a video fails or takes more than 10 seconds, you get the picture instead.

### Animations

The closure gets the canvas and a moment of the loop, from 0 to 1. It runs once per frame. Anything that keeps its shape can be drawn into a `Piece` first, and then each frame only moves it:

```rust
async fn animation(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Option<Animation>> {
    let ball = Piece::new(Rect::new(-40.0, -40.0, 40.0, 40.0), |canvas| {
        canvas.draw_circle((0.0, 0.0), 36.0, &paint(color("#f2449a")));
    })
    .ok_or_else(|| anyhow::anyhow!("no memory for the ball"))?;

    Ok(Some(Animation {
        seconds: 3.0,
        audio_url: None,
        draw: Box::new(move |canvas, t| {
            canvas.clear(color("#ffffff"));
            let (sin, cos) = (t * std::f32::consts::TAU).sin_cos();
            canvas.translate((300.0 + cos * 180.0, 200.0 + sin * 110.0));
            ball.draw(canvas);
        }),
    }))
}
```

Make 0 and 1 look the same, or the loop jumps. Width and height have to be even.

### Helpers

- `imaging::load_image` downloads an image, crops it to the size you ask for and caches it. For MP4s it uses the first frame.
- `toolbox` has colors, rounded rectangles, duotone, grids and text that shrinks to fit. `is_blank` finds names that look empty. `isolate` stops right-to-left text from reversing the text around it.
- `overlay!` registers something to draw on top of any theme, like a watermark. Requests ask for it by name.
- `timed!` adds a step to the trace in the test viewer.

## Testing

`preview!` adds a theme to the test viewer at `/testing`, in debug builds:

```rust
lipslap::preview!("hello_world", "Hello", serde_json::json!({}));
```

![prev1](.github/prev1.png)
The viewer shows the total time and the time of each step. If the theme makes videos, a button switches to the still picture. The page reloads when the server restarts, so you can leave it open with `cargo watch`.
![prev2](.github/prev2.png)

## API

```sh
curl localhost:4444/generate -H 'content-type: application/json' \
  -d '{"theme": "hello_world", "data": {}}'
```
```json
{ "error": false, "file": "3f1c….jpg", "url": "http://localhost:4444/results/3f1c….jpg", "time": 12 }
```

| Field | |
|---|---|
| `theme` | Name used in `register` |
| `data` | Whatever the theme reads from `meta.data` |
| `overlays` | Optional. Names, or `{ "name": "...", "data": ... }` |
| `still` | Optional. `true` asks for a picture even if the theme makes videos. Animations with overlays are always pictures |
| `id` | Optional file name. Without it, the same request reuses its picture for 10 minutes, and its video for as long as it's cached |

`GET /results/<file>` returns the file, `GET /metadata` lists the themes and `GET /status` says if the server is up.

## Settings

`ServeOptions::from_env` and the cache read these:

| Variable | Default | |
|---|---|---|
| `PORT` | `4444` | |
| `SERVER_URL` | `http://localhost:$PORT` | Start of the URLs in responses |
| `API_KEY` | none | If set, `/generate` needs it in the `x-api-key` header |
| `INSTANCE_NAME` | `Kepler` | Shown in `/metadata` |
| `CACHE_DIR` | `.cache/ditto` | Downloads. Images are deleted after 2 days, songs and moving covers after 2 days without use |
| `EXPORT_DIR` | `$CACHE_DIR/generated` | Results. Deleted after 1 day |
| `NODE_ENV` | none | `production` turns off debug logs |
