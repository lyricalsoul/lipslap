use skia_safe::textlayout::{Paragraph, ParagraphBuilder, ParagraphStyle, TextShadow, TextStyle as SkTextStyle};
use skia_safe::{
    gradient, Canvas, ClipOp, Color, Color4f, ColorFilter, ColorMatrix, Font, Image, Paint, Point, RRect, Rect, TileMode,
};
use std::cell::RefCell;
use std::collections::HashMap;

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

/// A drawing kept as an image, so an animation can move it without redrawing it.
pub struct Piece {
    image: Image,
    corner: Point,
    /// Copies moved by a fraction of a pixel, by quarters to the right and down.
    shifted: RefCell<HashMap<(i32, i32), Image>>,
}

impl Piece {
    /// Anything drawn outside `area` is lost.
    pub fn new(area: Rect, draw: impl FnOnce(&Canvas)) -> Option<Self> {
        let corner = Point::new(area.left.floor(), area.top.floor());
        let size = ((area.right - corner.x).ceil() as i32, (area.bottom - corner.y).ceil() as i32);
        let mut surface = skia_safe::surfaces::raster_n32_premul(size)?;
        surface.canvas().translate(-corner);
        draw(surface.canvas());
        Some(Self { image: surface.image_snapshot(), corner, shifted: Default::default() })
    }

    /// Draws it at its original coordinates.
    pub fn draw(&self, canvas: &Canvas) {
        let matrix = canvas.local_to_device_as_3x3();
        if !matrix.is_translate() {
            canvas.draw_image_with_sampling_options(&self.image, self.corner, smooth_sampling(), None);
            return;
        }
        // blending between pixels takes 10x longer than copying them, so do it once per quarter of a pixel
        let quarters = |v: f32| (v * 4.0).round() as i32;
        let (x, y) = (quarters(matrix.translate_x() + self.corner.x), quarters(matrix.translate_y() + self.corner.y));
        let shift = (x.rem_euclid(4), y.rem_euclid(4));
        let mut shifted = self.shifted.borrow_mut();
        let image = match shift {
            (0, 0) => &self.image,
            _ => shifted.entry(shift).or_insert_with(|| self.shift(shift)),
        };
        canvas.save();
        canvas.reset_matrix();
        canvas.draw_image(image, (x.div_euclid(4), y.div_euclid(4)), None);
        canvas.restore();
    }

    fn shift(&self, (x, y): (i32, i32)) -> Image {
        let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((self.image.width() + 1, self.image.height() + 1)) else {
            return self.image.clone();
        };
        let by = Point::new(x as f32 / 4.0, y as f32 / 4.0);
        surface.canvas().draw_image_with_sampling_options(&self.image, by, smooth_sampling(), None);
        surface.image_snapshot()
    }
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

    // grayscale first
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

/// Font family and size.
#[derive(Clone, Copy)]
pub struct TextStyle<'a> {
    pub family: &'a str,
    pub size: f32,
}

/// Accents a letter can keep. Vietnamese needs two.
const MAX_ACCENTS: usize = 3;

/// Turns line breaks into spaces. Removes characters that can't be drawn, accents with no letter
/// and accents past `MAX_ACCENTS`.
pub fn one_line(text: &str) -> String {
    let mut accents = MAX_ACCENTS;
    text.chars()
        .filter_map(|c| match c {
            '\t'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some(' '),
            _ if c.is_control() || c as u32 & 0xFFFE == 0xFFFE => None,
            // private use, noncharacters, and what's left of broken text
            '\u{E000}'..='\u{F8FF}' | '\u{F0000}'.. | '\u{FDD0}'..='\u{FDEF}' | '\u{FFFD}' => None,
            _ => Some(c),
        })
        .filter(|c| {
            match c {
                '\u{300}'..='\u{36F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}' => {
                    accents += 1;
                    return accents <= MAX_ACCENTS;
                }
                // invisible, the letter before them still counts
                '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' => {}
                ' ' => accents = MAX_ACCENTS,
                _ => accents = 0,
            }
            true
        })
        .collect()
}

/// True when there's nothing to see: empty, only spaces, only invisible characters, or only accents with no letter.
pub fn is_blank(text: &str) -> bool {
    one_line(text).chars().all(|c| {
        c.is_whitespace()
            || matches!(c,
                '\u{AD}' | '\u{34F}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
    })
}

/// For text that goes inside other text. Without it, right-to-left characters also reverse what
/// comes after them, like a closing quote.
pub fn isolate(text: &str) -> String {
    format!("\u{2066}{text}\u{2069}")
}

#[derive(Clone, Copy, PartialEq)]
enum Lines {
    One,
    /// One line, cut with "…" if it's too long.
    Cut,
    /// As many as needed, this tall.
    Wrapped(f32),
    /// The same, but cut with "…" after this many.
    AtMost(usize, f32),
}

fn build_paragraph(style: TextStyle, text: &str, paint: &Paint, max_width: f32, lines: Lines, shadow: bool) -> Paragraph {
    let chain = crate::fonts::fallback_chain(style.family);
    let families: Vec<&str> = chain.iter().map(String::as_str).collect();
    let mut sk_style = SkTextStyle::new();
    sk_style.set_font_families(&families);
    sk_style.set_font_size(style.size);
    sk_style.set_foreground_paint(paint);
    if let Lines::Wrapped(line_height) | Lines::AtMost(_, line_height) = lines {
        sk_style.set_height(line_height / style.size);
        sk_style.set_height_override(true);
    }
    if shadow {
        sk_style.add_shadow(TextShadow::new(Color::from_argb(77, 0, 0, 0), Point::new(1.0, 2.0), 0.0));
    }
    let mut para_style = ParagraphStyle::new();
    para_style.set_text_style(&sk_style);
    if let Lines::Cut | Lines::AtMost(..) = lines {
        para_style.set_max_lines(if let Lines::AtMost(count, _) = lines { count } else { 1 });
        para_style.set_ellipsis("…");
    }
    let mut builder = ParagraphBuilder::new(&para_style, crate::fonts::collection());
    if let Lines::Wrapped(_) = lines { builder.add_text(text) } else { builder.add_text(one_line(text)) };
    let mut paragraph = builder.build();
    paragraph.layout(max_width);
    paragraph
}

pub fn measure_text_style(style: TextStyle, text: &str) -> f32 {
    build_paragraph(style, text, &Paint::default(), LAYOUT_MAX_WIDTH, Lines::One, false).max_intrinsic_width()
}

pub fn draw_str(canvas: &Canvas, text: &str, pos: Point, style: TextStyle, paint: &Paint) {
    let paragraph = build_paragraph(style, text, paint, LAYOUT_MAX_WIDTH, Lines::One, false);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}

pub fn draw_str_with_shadow(canvas: &Canvas, text: &str, pos: Point, style: TextStyle, paint: &Paint) {
    let paragraph = build_paragraph(style, text, paint, LAYOUT_MAX_WIDTH, Lines::One, true);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}

/// Below this share of its size, text is cut instead of shrunk.
const SMALLEST: f32 = 0.4;

/// Shrinks the font until the text fits `max_width`, down to `SMALLEST`. Returns the final width too.
fn shrink_to_fit<'a>(mut style: TextStyle<'a>, text: &str, max_width: f32) -> (TextStyle<'a>, f32) {
    let smallest = style.size * SMALLEST;
    let mut width = measure_text_style(style, text);
    while width > max_width && style.size - 1.0 >= smallest {
        style.size -= 1.0;
        width = measure_text_style(style, text);
    }
    (style, width.min(max_width))
}

/// Shrinks the text to fit `max_width`, and cuts it if it's still too long.
fn fitted_paragraph(style: TextStyle, text: &str, paint: &Paint, max_width: f32) -> Paragraph {
    let (style, width) = shrink_to_fit(style, text, max_width);
    // rounded up, or text that fits exactly could lose its last letter
    build_paragraph(style, text, paint, width.ceil() + 1.0, Lines::Cut, false)
}

pub fn write_text_considering_width(canvas: &Canvas, paint: &Paint, style: TextStyle, text: &str, pos: Point, max_width: f32) {
    let paragraph = fitted_paragraph(style, text, paint, max_width);
    paragraph.paint(canvas, Point::new(pos.x, pos.y - paragraph.alphabetic_baseline()));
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
    let paragraph = fitted_paragraph(style, text, paint, max_width);
    let x = left_boundary + (max_width - paragraph.longest_line()) / 2.0;
    paragraph.paint(canvas, Point::new(x, y - paragraph.alphabetic_baseline()));
}

pub fn readable_number(n: f64) -> String {
    // 999_950 because 999_999 would print as "1000.0k"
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

/// Cells of one shape, in the grid that makes them largest. The last row is centered.
pub fn grid_layout(count: usize, area: Rect, aspect_ratio: f32, gap: f32) -> Vec<GridCell> {
    row_layout(&vec![aspect_ratio; count], area, gap)
}

/// Like [`grid_layout`] for cells of different shapes: they all get the same height, and
/// `aspect_ratios` (width / height) sets how wide each one is.
pub fn row_layout(aspect_ratios: &[f32], area: Rect, gap: f32) -> Vec<GridCell> {
    let gaps = |n: usize| (n as f32 - 1.0) * gap;

    let mut best = (0, 0.0);
    for cols in 1..=aspect_ratios.len() {
        let rows = aspect_ratios.chunks(cols);
        let tallest = (area.height() - gaps(rows.len())) / rows.len() as f32;
        let height =
            rows.map(|row| (area.width() - gaps(row.len())) / row.iter().sum::<f32>()).fold(tallest, f32::min);
        if height > best.1 {
            best = (cols, height);
        }
    }
    let (cols, h) = best;
    if cols == 0 {
        return Vec::new();
    }

    let rows = aspect_ratios.chunks(cols);
    let mut y = area.top + (area.height() - rows.len() as f32 * h - gaps(rows.len())) / 2.0;
    let mut cells = Vec::with_capacity(aspect_ratios.len());
    for row in rows {
        let row_w = row.iter().sum::<f32>() * h + gaps(row.len());
        let mut x = area.left + (area.width() - row_w) / 2.0;
        for ratio in row {
            cells.push(GridCell { x, y, w: ratio * h, h });
            x += ratio * h + gap;
        }
        y += h + gap;
    }
    cells
}

pub fn draw_text_wrapped(canvas: &Canvas, paint: &Paint, style: TextStyle, text: &str, pos: Point, max_width: f32, line_height: f32) {
    let paragraph = build_paragraph(style, text, paint, max_width, Lines::Wrapped(line_height), false);
    let baseline = paragraph.alphabetic_baseline();
    paragraph.paint(canvas, Point::new(pos.x, pos.y - baseline));
}

/// Text in several lines, sized to fit a box.
pub struct TextBlock {
    paragraph: Paragraph,
    pub width: f32,
    pub height: f32,
}

impl TextBlock {
    /// Shrinks from `style.size` to `smallest`, and cuts the text if it still doesn't fit.
    /// `line_height` is a multiple of the font size.
    pub fn fit(mut style: TextStyle, smallest: f32, text: &str, paint: &Paint, max_width: f32, max_height: f32, line_height: f32) -> Self {
        let text = one_line(text);
        loop {
            let line = style.size * line_height;
            let paragraph = build_paragraph(style, &text, paint, max_width, Lines::Wrapped(line), false);
            let lines = paragraph.line_number();
            if lines as f32 * line <= max_height {
                return Self { width: paragraph.longest_line(), height: lines as f32 * line, paragraph };
            }
            if style.size - 1.0 < smallest {
                let count = ((max_height / line) as usize).clamp(1, lines);
                let paragraph = build_paragraph(style, &text, paint, max_width, Lines::AtMost(count, line), false);
                return Self { width: paragraph.longest_line(), height: count as f32 * line, paragraph };
            }
            style.size -= 1.0;
        }
    }

    /// `corner` is the top left.
    pub fn draw(&self, canvas: &Canvas, corner: Point) {
        self.paragraph.paint(canvas, corner);
    }
}

/// A letter of a line of text, already shaped.
pub struct Glyph {
    pub id: skia_safe::GlyphId,
    pub font: Font,
    /// Where it starts on the baseline. The line starts at 0.
    pub position: Point,
    /// False if it had to come from another font.
    pub own_font: bool,
}

/// The letters of a line, to draw them one by one. `font.get_path` doesn't work for emoji.
pub fn glyphs(style: TextStyle, text: &str) -> Vec<Glyph> {
    let mut paragraph = build_paragraph(style, text, &Paint::default(), LAYOUT_MAX_WIDTH, Lines::One, false);
    let baseline = paragraph.alphabetic_baseline();
    let own = crate::fonts::font(style.family, style.size).typeface().unique_id();
    let mut out = Vec::new();
    paragraph.visit(|_, run| {
        let Some(run) = run else { return };
        for (&id, &position) in run.glyphs().iter().zip(run.positions()) {
            let position = position + run.origin() - Point::new(0.0, baseline);
            out.push(Glyph { id, font: run.font().clone(), position, own_font: run.font().typeface().unique_id() == own });
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_are_limited_without_touching_real_languages() {
        assert_eq!(one_line(&format!("g{}o", "\u{300}".repeat(50))), "g\u{300}\u{300}\u{300}o");
        assert_eq!(one_line("\u{301}\u{20dd}a \u{301}b"), "a b");
        for text in ["Vie\u{302}\u{323}t", "สวัสดี", "བོད་སྐད", "שָׁלוֹם", "नमस्ते", "👨\u{200d}👩\u{200d}👧", "1\u{fe0f}\u{20e3}", "🏴\u{e0067}\u{e0062}\u{e007f}"] {
            assert_eq!(one_line(text), text);
        }
    }

    #[test]
    fn invisible_text_is_blank() {
        for blank in ["", "     ", "\u{200b}\u{200d}\u{2060}\u{feff}", "\u{3164}\u{3164}", "\u{2800}", "\u{301}\u{20dd}\u{200d}\u{fe0f}\u{20e3}", "\u{e000}\u{ffff}\u{7}"] {
            assert!(is_blank(blank), "{blank:?}");
        }
        for text in ["renan", "\u{3164}a", "𔘓", "🏴\u{e0067}\u{e007f}", "."] {
            assert!(!is_blank(text), "{text:?}");
        }
    }

    #[test]
    fn a_block_of_text_stays_in_its_box() {
        let style = TextStyle { family: "Any", size: 25.0 };
        for text in ["short", &"a few words ".repeat(12), &"W".repeat(500), "one\ntwo\nthree\nfour\nfive"] {
            let block = TextBlock::fit(style, 18.0, text, &paint(Color::BLACK), 440.0, 98.0, 1.32);
            assert!(block.width > 0.0 && block.width <= 441.0 && block.height <= 98.0, "{text}: {}x{}", block.width, block.height);
            assert!((block.paragraph.height() - block.height).abs() < 3.0, "{text}: {}", block.paragraph.height());
        }
    }

    #[test]
    fn letters_come_out_in_order_on_the_baseline() {
        let letters = glyphs(TextStyle { family: "Any", size: 40.0 }, "abc");
        assert_eq!(letters.len(), 3);
        assert!(letters.windows(2).all(|pair| pair[0].position.x < pair[1].position.x));
        assert!(letters.iter().all(|letter| letter.position.y.abs() < 1.0));
    }

    #[test]
    fn a_piece_looks_the_same_wherever_it_moves() {
        let piece = Piece::new(Rect::new(-10.0, -10.0, 10.0, 10.0), |canvas| {
            canvas.draw_circle((0.0, 0.0), 8.0, &paint(skia_safe::Color::RED));
        })
        .unwrap();
        // on a quarter of a pixel, the kept copy has to match drawing it from scratch
        for (x, y) in [(20.0, 20.0), (20.25, 20.0), (19.5, 21.75), (-3.25, 5.5)] {
            let render = |draw: &dyn Fn(&skia_safe::Canvas)| {
                let mut surface = skia_safe::surfaces::raster_n32_premul((40, 40)).unwrap();
                surface.canvas().translate((x, y));
                draw(surface.canvas());
                // whatever is drawn next has to stay in place
                surface.canvas().draw_rect(Rect::from_wh(1.0, 1.0), &paint(skia_safe::Color::BLUE));
                surface.peek_pixels().unwrap().bytes().unwrap().to_vec()
            };
            let kept = render(&|canvas| piece.draw(canvas));
            let scratch = render(&|canvas| {
                canvas.draw_image_with_sampling_options(&piece.image, piece.corner, smooth_sampling(), None);
            });
            let worst = kept.iter().zip(&scratch).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 2, "off by {worst} at ({x}, {y})");
        }
    }
}
