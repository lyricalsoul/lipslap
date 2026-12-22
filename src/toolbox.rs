use skia_safe::textlayout::{Paragraph, ParagraphBuilder, ParagraphStyle, TextShadow, TextStyle as SkTextStyle};
use skia_safe::{
    gradient, Canvas, ClipOp, Color, Color4f, ColorFilter, ColorMatrix, Font, Image, Paint, Point, RRect, Rect, TileMode,
};

const LAYOUT_MAX_WIDTH: f32 = 100_000.0;

fn parse_hex(hex: &str) -> (i32, i32, i32) {
    let digits: Vec<i32> = hex.trim_start_matches('#').chars().map(|c| c.to_digit(16).unwrap_or(0) as i32).collect();
    match digits[..] {
        [r, g, b] => (r * 17, g * 17, b * 17),
        [r1, r2, g1, g2, b1, b2, ..] => (r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2),
        _ => (0, 0, 0),
    }
}

pub fn color(hex: &str) -> Color {
    let (r, g, b) = parse_hex(hex);
    Color::from_rgb(r as u8, g as u8, b as u8)
}

pub fn paint(c: Color) -> Paint {
    let mut p = Paint::default();
    p.set_anti_alias(true);
    p.set_color(c);
    p
}

pub fn color_variation(hex: &str, variation: f32) -> String {
    let (r, g, b) = parse_hex(hex);
    let adjust = |v: i32| ((v as f32 + (v as f32 * (variation / 100.0)).round()).clamp(0.0, 255.0)) as u8;
    format!("#{:02x}{:02x}{:02x}", adjust(r), adjust(g), adjust(b))
}

pub fn contrast_color(hex: &str) -> Color {
    let (r, g, b) = parse_hex(hex);
    let brightness = (r * 299 + g * 587 + b * 114) as f32 / 1000.0;
    if brightness >= 128.0 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

pub fn rrect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> RRect {
    RRect::new_rect_xy(Rect::from_xywh(x, y, w, h), radius, radius)
}

pub fn draw_rounded_rect(canvas: &Canvas, x: f32, y: f32, w: f32, h: f32, radius: f32, paint: &Paint) {
    canvas.draw_rrect(rrect(x, y, w, h, radius), paint);
}

pub fn clip_rounded_rect(canvas: &Canvas, x: f32, y: f32, w: f32, h: f32, radius: f32) {
    canvas.clip_rrect(rrect(x, y, w, h, radius), Some(ClipOp::Intersect), Some(true));
}

pub fn rotate_radians(canvas: &Canvas, radians: f32) {
    canvas.rotate(radians.to_degrees(), None);
}

pub fn rotate_degrees(canvas: &Canvas, degrees: f32) {
    canvas.rotate(degrees, None);
}

pub fn draw_gradient_rectangle(canvas: &Canvas, x: f32, y: f32, w: f32, h: f32, hex: &str, radius: f32) {
    let colors = [Color4f::from(color(hex)), Color4f::from(color(&color_variation(hex, -35.0)))];
    let gradient_colors = gradient::Colors::new_evenly_spaced(&colors, TileMode::Clamp, None);
    let gradient_spec = gradient::Gradient::new(gradient_colors, gradient::Interpolation::default());
    let shader = gradient::shaders::linear_gradient((Point::new(0.0, y), Point::new(0.0, y + h)), &gradient_spec, None);

    let mut p = Paint::default();
    p.set_shader(shader);
    p.set_anti_alias(true);

    if radius > 0.0 {
        draw_rounded_rect(canvas, x, y, w, h, radius, &p);
    } else {
        canvas.draw_rect(Rect::from_xywh(x, y, w, h), &p);
    }
}

fn smooth_sampling() -> skia_safe::SamplingOptions {
    skia_safe::SamplingOptions::from(skia_safe::FilterMode::Linear)
}

pub fn draw_circle_image(canvas: &Canvas, image: &Image, x: f32, y: f32, radius: f32) {
    canvas.save();
    let path = skia_safe::Path::circle(Point::new(x + radius, y + radius), radius, None);
    canvas.clip_path(&path, Some(ClipOp::Intersect), Some(true));
    let dst = Rect::from_xywh(x, y, radius * 2.0, radius * 2.0);
    canvas.draw_image_rect_with_sampling_options(image, None, dst, smooth_sampling(), &Paint::default());
    canvas.restore();
}

pub fn draw_image_at(canvas: &Canvas, image: &Image, x: f32, y: f32) {
    canvas.draw_image_with_sampling_options(image, Point::new(x, y), smooth_sampling(), None);
}

pub fn duotone_filter(colors: &[&str]) -> ColorFilter {
    let stops: Vec<Color> = colors.iter().map(|c| color(c)).collect();
    let mut r_table = [0u8; 256];
    let mut g_table = [0u8; 256];
    let mut b_table = [0u8; 256];
    for i in 0..256 {
        let c = sample_gradient(&stops, i as f32 / 255.0);
        r_table[i] = c.r();
        g_table[i] = c.g();
        b_table[i] = c.b();
    }
    let palette = skia_safe::color_filters::table_argb(None, Some(&r_table), Some(&g_table), Some(&b_table))
        .expect("table color filter");

    // reduces every pixel to its average-brightness gray value first
    let grayscale = color_filters_matrix_average();

    skia_safe::color_filters::compose(palette, grayscale).expect("compose color filter")
}

fn color_filters_matrix_average() -> ColorFilter {
    #[rustfmt::skip]
    let m = ColorMatrix::new(
        1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 0.0, 0.0,
        1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 0.0, 0.0,
        1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 1.0, 0.0,
    );
    skia_safe::color_filters::matrix(&m, None)
}

fn sample_gradient(stops: &[Color], t: f32) -> Color {
    if stops.len() == 1 {
        return stops[0];
    }
    let scaled = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (scaled as usize).min(stops.len() - 2);
    lerp_color(stops[i], stops[i + 1], scaled - i as f32)
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

pub fn draw_duotone_image(canvas: &Canvas, image: &Image, x: f32, y: f32, colors: &[&str]) {
    let mut p = Paint::default();
    p.set_color_filter(duotone_filter(colors));
    canvas.draw_image_with_sampling_options(image, Point::new(x, y), smooth_sampling(), Some(&p));
}

pub fn measure_text(font: &Font, text: &str) -> f32 {
    font.measure_str(text, None).0
}

/// A font family + size, bundled since every text-drawing helper here needs
/// both together.
#[derive(Clone, Copy)]
pub struct TextStyle<'a> {
    pub family: &'a str,
    pub size: f32,
}

fn build_paragraph(style: TextStyle, text: &str, paint: &Paint, max_width: f32, line_height: Option<f32>, shadow: bool) -> Paragraph {
    let chain = crate::fonts::fallback_chain(style.family);
    let families: Vec<&str> = chain.iter().map(String::as_str).collect();
    let mut sk_style = SkTextStyle::new();
    sk_style.set_font_families(&families);
    sk_style.set_font_size(style.size);
    sk_style.set_foreground_paint(paint);
    if let Some(line_height) = line_height {
        sk_style.set_height(line_height / style.size);
        sk_style.set_height_override(true);
    }
    if shadow {
        sk_style.add_shadow(TextShadow::new(Color::from_argb(77, 0, 0, 0), Point::new(1.0, 2.0), 0.0));
    }
    let mut para_style = ParagraphStyle::new();
    para_style.set_text_style(&sk_style);
    let mut builder = ParagraphBuilder::new(&para_style, crate::fonts::collection());
    builder.add_text(text);
    let mut paragraph = builder.build();
    paragraph.layout(max_width);
    paragraph
}

pub fn measure_text_style(style: TextStyle, text: &str) -> f32 {
    build_paragraph(style, text, &Paint::default(), LAYOUT_MAX_WIDTH, None, false).max_intrinsic_width()
}

pub fn draw_str(canvas: &Canvas, text: &str, pos: Point, style: TextStyle, paint: &Paint) {
    let paragraph = build_paragraph(style, text, paint, LAYOUT_MAX_WIDTH, None, false);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}

pub fn draw_str_with_shadow(canvas: &Canvas, text: &str, pos: Point, style: TextStyle, paint: &Paint) {
    let paragraph = build_paragraph(style, text, paint, LAYOUT_MAX_WIDTH, None, true);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}

/// The style at the largest size that fits `max_width`, and the text's width at that size.
fn shrink_to_fit<'a>(mut style: TextStyle<'a>, text: &str, max_width: f32) -> (TextStyle<'a>, f32) {
    let mut width = measure_text_style(style, text);
    while width > max_width && style.size > 1.0 {
        style.size -= 1.0;
        width = measure_text_style(style, text);
    }
    (style, width)
}

pub fn write_text_considering_width(canvas: &Canvas, paint: &Paint, style: TextStyle, text: &str, pos: Point, max_width: f32) {
    let (style, _) = shrink_to_fit(style, text, max_width);
    draw_str(canvas, text, pos, style, paint);
}

pub fn write_text_centralized_considering(
    canvas: &Canvas,
    paint: &Paint,
    style: TextStyle,
    text: &str,
    left_boundary: f32,
    y: f32,
    max_width: f32,
) {
    let (style, width) = shrink_to_fit(style, text, max_width);
    let x = left_boundary + (max_width - width) / 2.0;
    draw_str(canvas, text, Point::new(x, y), style, paint);
}

pub fn readable_number(n: f64) -> String {
    // the limits sit where one decimal would round up to 1000.0 of the smaller unit.
    if n < 1000.0 {
        format!("{n}")
    } else if n < 999_950.0 {
        format!("{:.1}k", n / 1000.0)
    } else if n < 999_950_000.0 {
        format!("{:.1}m", n / 1_000_000.0)
    } else {
        format!("{:.1}b", n / 1_000_000_000.0)
    }
}

pub struct GridCell {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn grid_layout(count: usize, area: Rect, aspect_ratio: f32, gap: f32) -> Vec<GridCell> {
    if count == 0 {
        return Vec::new();
    }

    let mut best: Option<(usize, usize, f32, f32)> = None;
    for cols in 1..=count {
        let rows = count.div_ceil(cols);
        let mut cell_w = (area.width() - (cols as f32 - 1.0) * gap) / cols as f32;
        let mut cell_h = cell_w / aspect_ratio;
        if rows as f32 * cell_h + (rows as f32 - 1.0) * gap > area.height() {
            cell_h = (area.height() - (rows as f32 - 1.0) * gap) / rows as f32;
            cell_w = cell_h * aspect_ratio;
        }
        if cell_w <= 0.0 || cell_h <= 0.0 {
            continue;
        }
        let is_better = match best {
            None => true,
            Some((_, _, best_w, _)) => cell_w > best_w,
        };
        if is_better {
            best = Some((cols, rows, cell_w, cell_h));
        }
    }
    let Some((cols, rows, cell_w, cell_h)) = best else {
        return Vec::new();
    };

    let grid_h = rows as f32 * cell_h + (rows as f32 - 1.0) * gap;
    let top = area.top + (area.height() - grid_h) / 2.0;

    let mut cells = Vec::with_capacity(count);
    for row in 0..rows {
        let items_in_row = if row == rows - 1 { count - row * cols } else { cols };
        let row_w = items_in_row as f32 * cell_w + (items_in_row as f32 - 1.0) * gap;
        let left = area.left + (area.width() - row_w) / 2.0;
        let y = top + row as f32 * (cell_h + gap);
        for col in 0..items_in_row {
            let x = left + col as f32 * (cell_w + gap);
            cells.push(GridCell { x, y, w: cell_w, h: cell_h });
        }
    }
    cells
}

pub fn draw_text_wrapped(canvas: &Canvas, paint: &Paint, style: TextStyle, text: &str, pos: Point, max_width: f32, line_height: f32) {
    let paragraph = build_paragraph(style, text, paint, max_width, Some(line_height), false);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}
