use crate::generator::OutputFormat;
use crate::overlay::OverlaySpec;
use async_trait::async_trait;
use serde::Deserialize;
use skia_safe::Canvas;
use std::collections::HashMap;

/// The body of a `/generate` request.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateData {
    #[serde(default)]
    pub id: Option<String>,
    pub theme: String,

    #[serde(default)]
    pub overlays: Vec<OverlaySpec>,

    /// Asks for a picture even if the theme would make a video.
    #[serde(default)]
    pub still: bool,
    pub data: serde_json::Value,
}

/// Draws the theme. Boxed because it runs on the blocking pool.
pub type Draw = Box<dyn FnOnce(&Canvas) + Send>;

/// Draws the theme at a moment of its loop, from 0 to 1.
pub type DrawAt = Box<dyn FnMut(&Canvas, f32) + Send>;

/// A theme that moves. The still picture is the moment 0.
pub struct Animation {
    /// Length of one loop. The limit is 30.
    pub seconds: f32,
    /// Plays over the animation, which repeats until the song ends.
    pub audio_url: Option<String>,
    /// Runs once per frame. Use `toolbox::Piece` for what keeps its shape.
    /// 0 and 1 have to look the same, or the loop jumps.
    pub draw: DrawAt,
}

/// Turns the picture into a video, with a moving cover, a song or both.
/// Draw the still cover in `draw` anyway: if the video fails or takes too long, we send the picture.
#[derive(Debug, Clone)]
pub struct Clip {
    pub cover: Option<Cover>,
    pub audio_url: Option<String>,
}

/// A square video that loops on top of the picture.
#[derive(Debug, Clone)]
pub struct Cover {
    pub url: String,
    pub center: (f32, f32),
    pub size: f32,
    /// Corner radius.
    pub radius: f32,
    /// Clockwise.
    pub degrees: f32,
}

/// A theme. Implement `draw` for a picture, or `animation` for one that moves.
#[async_trait]
pub trait Template: Send + Sync {
    fn width(&self) -> i32;
    fn height(&self) -> i32;

    /// JPEG at quality 96 by default.
    fn output_format(&self) -> OutputFormat {
        OutputFormat::default()
    }

    /// Loads whatever the theme needs and returns the closure that draws it.
    /// The request's payload is in `meta.data`.
    async fn draw(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Draw> {
        anyhow::bail!("this theme doesn't draw anything")
    }

    /// Like `draw`, but for themes that move. Requests with `still` or overlays only get the first moment.
    async fn animation(&self, _client: &reqwest::Client, _meta: &GenerateData) -> anyhow::Result<Option<Animation>> {
        Ok(None)
    }

    /// Return a clip to get a video for this request.
    async fn clip(&self, _meta: &GenerateData) -> anyhow::Result<Option<Clip>> {
        Ok(None)
    }
}

/// The themes a server offers.
#[derive(Default)]
pub struct Registry {
    templates: HashMap<String, Box<dyn Template>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn register(mut self, name: impl Into<String>, template: impl Template + 'static) -> Self {
        self.templates.insert(name.into(), Box::new(template));
        self
    }

    pub fn theme_names(&self) -> Vec<&str> {
        self.templates.keys().map(String::as_str).collect()
    }

    pub fn get(&self, name: &str) -> Option<&dyn Template> {
        self.templates.get(name).map(AsRef::as_ref)
    }
}
