use skia_safe::{
    surfaces, AlphaType, ColorType, EncodedImageFormat, ISize, ImageInfo, Rect, SamplingOptions,
};

/// Decoding takes 4 bytes per pixel, so this is about 256 MB. A small file can unpack to far more.
const MAX_PIXELS: i64 = 64_000_000;

pub fn resize_cover_jpeg(bytes: &[u8], x: u32, y: u32, high_quality: bool) -> Option<Vec<u8>> {
    let image =
        skia_safe::images::deferred_from_encoded_data(skia_safe::Data::new_copy(bytes), None)?;

    if image.width() as i64 * image.height() as i64 > MAX_PIXELS {
        return None;
    }

    let (src_w, src_h) = (image.width() as f32, image.height() as f32);
    let (dst_w, dst_h) = (x as f32, y as f32);

    let scale = (src_w / dst_w).min(src_h / dst_h);
    let (crop_w, crop_h) = (dst_w * scale, dst_h * scale);
    let (crop_x, crop_y) = ((src_w - crop_w) / 2.0, (src_h - crop_h) / 2.0);
    let src_rect = Rect::from_xywh(crop_x, crop_y, crop_w, crop_h);
    let dst_rect = Rect::from_xywh(0.0, 0.0, dst_w, dst_h);

    let info = ImageInfo::new(
        ISize::new(x as i32, y as i32),
        ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );
    let mut surface = surfaces::raster(&info, None, None)?;
    let canvas = surface.canvas();

    let sampling = if high_quality {
        SamplingOptions::from(skia_safe::CubicResampler::mitchell())
    } else {
        SamplingOptions::default()
    };
    canvas.draw_image_rect_with_sampling_options(
        &image,
        Some((&src_rect, skia_safe::canvas::SrcRectConstraint::Strict)),
        dst_rect,
        sampling,
        &skia_safe::Paint::default(),
    );

    let snapshot = surface.image_snapshot();
    
    let format = if image.alpha_type() == AlphaType::Opaque {
        EncodedImageFormat::JPEG
    } else {
        EncodedImageFormat::PNG
    };
    let quality = if format == EncodedImageFormat::JPEG { 90 } else { 100 };
    let data = skia_safe::encode::image(None, &snapshot, format, quality)?;
    Some(data.as_bytes().to_vec())
}

pub fn average_luminance(image: &skia_safe::Image, x: i32, y: i32, w: i32, h: i32) -> Option<f32> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let info = ImageInfo::new(ISize::new(w, h), ColorType::RGBA8888, AlphaType::Unpremul, None);
    let row_bytes = w as usize * 4;
    let mut pixels = vec![0u8; row_bytes * h as usize];
    if !image.read_pixels(&info, &mut pixels, row_bytes, (x, y), skia_safe::image::CachingHint::Disallow) {
        return None;
    }
    let mut total = 0f64;
    let count = (w * h) as f64;
    for px in pixels.chunks_exact(4) {
        total += px[0] as f64 * 0.299 + px[1] as f64 * 0.587 + px[2] as f64 * 0.114;
    }
    Some((total / count) as f32)
}

