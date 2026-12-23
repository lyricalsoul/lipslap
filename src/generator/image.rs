//! Drawing a theme and encoding it as a still image.
use skia_safe::Canvas;

/// A theme's chosen output encoding and quality. Set via `Template::output_format`
#[derive(Clone, Copy)]
pub enum OutputFormat {
    Jpeg { quality: u8 },
    Png,
    Webp { quality: u8 },
}

impl Default for OutputFormat {
    fn default() -> Self {
        OutputFormat::Jpeg { quality: 96 }
    }
}

impl OutputFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            OutputFormat::Jpeg { .. } => "jpg",
            OutputFormat::Png => "png",
            OutputFormat::Webp { .. } => "webp",
        }
    }

    fn into_skia(self) -> (skia_safe::EncodedImageFormat, u32) {
        match self {
            OutputFormat::Jpeg { quality } => (skia_safe::EncodedImageFormat::JPEG, quality as u32),
            OutputFormat::Png => (skia_safe::EncodedImageFormat::PNG, 100),
            OutputFormat::Webp { quality } => (skia_safe::EncodedImageFormat::WEBP, quality as u32),
        }
    }
}

/// Returns the encoded image and, with `keep_pixels`, its RGBA pixels.
pub(super) async fn render_image(
    width: i32,
    height: i32,
    format: OutputFormat,
    keep_pixels: bool,
    draw: impl FnOnce(&Canvas) + Send + 'static,
) -> anyhow::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let trace_ctx = crate::logging::capture_trace_context();
    tokio::task::spawn_blocking(move || {
        crate::logging::with_trace_context(trace_ctx, || {
            let mut surface = draw_surface(width, height, draw)?;
            let pixels = keep_pixels.then(|| read_pixels(&mut surface)).transpose()?;
            Ok((encode(&mut surface, format)?, pixels))
        })
    })
    .await?
}

/// The surface's pixels without gaps between the rows.
pub(super) fn read_pixels(surface: &mut skia_safe::Surface) -> anyhow::Result<Vec<u8>> {
    let info = surface.image_info();
    let mut pixels = vec![0; info.compute_min_byte_size()];
    anyhow::ensure!(surface.read_pixels(&info, &mut pixels, info.min_row_bytes(), (0, 0)), "failed to read pixels");
    Ok(pixels)
}

pub(super) fn draw_surface(width: i32, height: i32, draw: impl FnOnce(&Canvas)) -> anyhow::Result<skia_safe::Surface> {
    let info = skia_safe::ImageInfo::new(
        skia_safe::ISize::new(width, height),
        skia_safe::ColorType::RGBA8888,
        skia_safe::AlphaType::Premul,
        None,
    );
    let mut surface = skia_safe::surfaces::raster(&info, None, None)
        .ok_or_else(|| anyhow::anyhow!("failed to allocate surface"))?;

    crate::logging::timed("generator.render_image", "draw", || draw(surface.canvas()));
    Ok(surface)
}

fn encode(surface: &mut skia_safe::Surface, format: OutputFormat) -> anyhow::Result<Vec<u8>> {
    let snapshot = surface.image_snapshot();
    let (encoded_format, quality) = format.into_skia();
    #[cfg(target_os = "linux")]
    if let OutputFormat::Jpeg { quality } = format {
        return crate::logging::timed("generator.render_image", "encode", || super::jpeg::encode(surface, quality));
    }
    let encoded = crate::logging::timed("generator.render_image", "encode", || {
        skia_safe::encode::image(None, &snapshot, encoded_format, quality)
    })
    .ok_or_else(|| anyhow::anyhow!("failed to encode image"))?;

    Ok(encoded.as_bytes().to_vec())
}
