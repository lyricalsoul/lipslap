//! A ball going around, as a 3 second loop. Add `"still":true` to the request to get a picture.
//!   curl -X POST localhost:4444/generate -H 'content-type: application/json' \
//!     -d '{"theme":"ball","data":{}}'
use async_trait::async_trait;
use lipslap::toolbox::{Piece, color, paint};
use lipslap::{Animation, GenerateData, Registry, ServeOptions, Template};
use skia_safe::Rect;

struct BallTemplate;

#[async_trait]
impl Template for BallTemplate {
    fn width(&self) -> i32 {
        600
    }

    fn height(&self) -> i32 {
        400
    }

    async fn animation(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Option<Animation>> {
        // drawn once, every frame only moves it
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
}

lipslap::preview!("ball", "Ball", serde_json::json!({}));

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let registry = Registry::new().register("ball", BallTemplate);
    lipslap::serve(registry, ServeOptions::from_env()).await
}
