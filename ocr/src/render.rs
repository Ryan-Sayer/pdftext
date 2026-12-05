//! Draws a page's marks (paths and images) to a grey picture with tiny-skia.

use pdftext::{Mark, Matrix, Page, Paint as PdfPaint, PathSegment, Rect};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use crate::decode;

/// An 8-bit grey picture of a page, one byte per pixel, rows from the top.
#[derive(Debug, Clone)]
pub struct Picture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixels, `width × height`, 0 black to 255 white.
    pub pixels: Vec<u8>,
    /// The part of the page drawn, in page space.
    pub page_box: Rect,
    /// Pixels per point.
    pub scale: f64,
}

impl Picture {
    /// Where a pixel position lands on the page (points, origin bottom left).
    pub fn to_page(&self, x: f64, y: f64) -> pdftext::Point {
        pdftext::Point::new(self.page_box.left + x / self.scale, self.page_box.top - y / self.scale)
    }

    /// The picture turned clockwise by a quarter turn `quarters` times.
    pub fn rotated(&self, quarters: u32) -> Picture {
        let (w, h) = (self.width as usize, self.height as usize);
        let quarters = quarters % 4;
        if quarters == 0 {
            return self.clone();
        }
        let (nw, nh) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
        let mut out = vec![255u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let (nx, ny) = match quarters {
                    1 => (h - 1 - y, x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (y, w - 1 - x),
                };
                out[ny * nw + nx] = self.pixels[y * w + x];
            }
        }
        Picture { width: nw as u32, height: nh as u32, pixels: out, page_box: self.page_box, scale: self.scale }
    }

    /// The picture with its ruling lines whited out: every dark run across or down longer than a
    /// twentieth of the page (and at least 60 pixels). Words are never that long without a gap, and a
    /// table border cut out with a row of figures confuses the recogniser.
    pub fn without_rules(&self) -> Picture {
        const DARK: u8 = 160;
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = self.pixels.clone();
        let (across, down) = ((w / 20).max(60), (h / 20).max(60));
        for y in 0..h {
            let mut start = None;
            for x in 0..=w {
                let dark = x < w && self.pixels[y * w + x] < DARK;
                match (dark, start) {
                    (true, None) => start = Some(x),
                    (false, Some(s)) => {
                        if x - s >= across {
                            out[y * w + s..y * w + x].fill(255);
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        for x in 0..w {
            let mut start = None;
            for y in 0..=h {
                let dark = y < h && self.pixels[y * w + x] < DARK;
                match (dark, start) {
                    (true, None) => start = Some(y),
                    (false, Some(s)) => {
                        if y - s >= down {
                            for yy in s..y {
                                out[yy * w + x] = 255;
                            }
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        Picture { pixels: out, ..self.clone() }
    }

    /// The picture made `factor` times smaller, each pixel the mean of the pixels it covers.
    pub fn shrunk(&self, factor: f32) -> Picture {
        let factor = factor.max(1.0);
        let (sw, sh) = (self.width as usize, self.height as usize);
        let w = ((sw as f32 / factor).round() as usize).max(1);
        let h = ((sh as f32 / factor).round() as usize).max(1);
        let span = |i: usize, n: usize, src: usize| {
            let a = (i * src) / n;
            let b = (((i + 1) * src) / n).max(a + 1).min(src);
            a..b
        };
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            let ys = span(y, h, sh);
            for x in 0..w {
                let xs = span(x, w, sw);
                let (mut sum, mut count) = (0u32, 0u32);
                for yy in ys.clone() {
                    for xx in xs.clone() {
                        sum += u32::from(self.pixels[yy * sw + xx]);
                        count += 1;
                    }
                }
                pixels.push((sum / count.max(1)) as u8);
            }
        }
        Picture { width: w as u32, height: h as u32, pixels, page_box: self.page_box, scale: self.scale * w as f64 / sw as f64 }
    }

    /// Where a pixel position in this picture lands once it is turned clockwise `quarters` times.
    pub fn rotate_point(&self, quarters: u32, x: f64, y: f64) -> (f64, f64) {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        match quarters % 4 {
            0 => (x, y),
            1 => (h - y, x),
            2 => (w - x, h - y),
            _ => (y, w - x),
        }
    }

    /// Maps a pixel position in this picture turned `quarters` times back to the unturned picture.
    pub fn unrotate(&self, quarters: u32, x: f64, y: f64) -> (f64, f64) {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        match quarters % 4 {
            0 => (x, y),
            // Turned clockwise, (x, y) went to (H - y, x) with H the unturned height, which is this
            // picture's width.
            1 => (y, w - x),
            2 => (w - x, h - y),
            _ => (h - y, x),
        }
    }
}

/// Draws the page's marks so that its longer side is `long_edge` pixels. Text drawn with fonts is not
/// drawn (the page's letters already have it); pages that need OCR draw their words as shapes or
/// pictures.
pub fn render(page: &Page<'_>, long_edge: u32) -> Picture {
    let page_box = page.crop_box();
    let longest = page_box.width().max(page_box.height()).max(1.0);
    let scale = f64::from(long_edge.max(16)) / longest;
    let width = ((page_box.width() * scale).round() as u32).max(1);
    let height = ((page_box.height() * scale).round() as u32).max(1);
    let mut pixmap = Pixmap::new(width, height).expect("a page picture has a size");
    pixmap.fill(tiny_skia::Color::WHITE);

    // Page space to pixels: x right from the left edge, y down from the top.
    let to_pixels = Matrix([scale, 0.0, 0.0, -scale, -page_box.left * scale, page_box.top * scale]);
    for mark in page.marks() {
        match mark {
            Mark::Path(path) => draw_path(&mut pixmap, &path, &to_pixels, scale),
            Mark::Image(image) => draw_image(&mut pixmap, &image, &to_pixels),
        }
    }

    let pixels = pixmap.pixels().iter().map(|p| {
        let c = p.demultiply();
        (0.299 * f32::from(c.red()) + 0.587 * f32::from(c.green()) + 0.114 * f32::from(c.blue())).round() as u8
    });
    Picture { width, height, pixels: pixels.collect(), page_box, scale }
}

fn draw_path(pixmap: &mut Pixmap, path: &pdftext::PathMark, to_pixels: &Matrix, scale: f64) {
    let mut builder = PathBuilder::new();
    let point = |p: pdftext::Point| {
        let q = to_pixels.apply(p);
        (q.x as f32, q.y as f32)
    };
    let mut open = false;
    for segment in &path.segments {
        match *segment {
            PathSegment::MoveTo(p) => {
                let (x, y) = point(p);
                builder.move_to(x, y);
                open = true;
            }
            PathSegment::LineTo(p) if open => {
                let (x, y) = point(p);
                builder.line_to(x, y);
            }
            PathSegment::CurveTo(a, b, c) if open => {
                let ((ax, ay), (bx, by), (cx, cy)) = (point(a), point(b), point(c));
                builder.cubic_to(ax, ay, bx, by, cx, cy);
            }
            PathSegment::Close if open => builder.close(),
            _ => {}
        }
    }
    let Some(skia_path) = builder.finish() else { return };
    let colour = |c: pdftext::Colour| {
        let mut paint = Paint::default();
        paint.set_color_rgba8((c.r * 255.0) as u8, (c.g * 255.0) as u8, (c.b * 255.0) as u8, 255);
        paint.anti_alias = true;
        paint
    };
    let fill = |pixmap: &mut Pixmap, even_odd: bool| {
        let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
        pixmap.fill_path(&skia_path, &colour(path.fill), rule, Transform::identity(), None);
    };
    let stroke = |pixmap: &mut Pixmap| {
        // A zero-width line is the thinnest the device can draw: one pixel.
        let width = ((path.line_width * scale) as f32).max(1.0);
        let stroke = Stroke { width, ..Stroke::default() };
        pixmap.stroke_path(&skia_path, &colour(path.stroke), &stroke, Transform::identity(), None);
    };
    match path.paint {
        PdfPaint::Fill { even_odd } => fill(pixmap, even_odd),
        PdfPaint::Stroke => stroke(pixmap),
        PdfPaint::FillStroke { even_odd } => {
            fill(pixmap, even_odd);
            stroke(pixmap);
        }
    }
}

fn draw_image(pixmap: &mut Pixmap, mark: &pdftext::ImageMark, to_pixels: &Matrix) {
    let image = &mark.image;
    let Some(picture) = decode::to_pixmap(image) else { return };
    let (w, h) = (f64::from(image.width.max(1)), f64::from(image.height.max(1)));
    // Image samples to the unit square (first row at the top), then onto the page, then to pixels.
    let to_unit = Matrix([1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0]);
    let [a, b, c, d, e, f] = to_unit.multiply(&mark.matrix).multiply(to_pixels).0;
    let transform = Transform::from_row(a as f32, b as f32, c as f32, d as f32, e as f32, f as f32);
    let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
    pixmap.draw_pixmap(0, 0, picture.as_ref(), &paint, transform, None);
}

#[cfg(test)]
mod tests {
    use super::Picture;

    fn picture(width: u32, height: u32) -> Picture {
        let pixels = (0..width * height).map(|i| (i % 251) as u8).collect();
        Picture { width, height, pixels, page_box: pdftext::Rect::new(0.0, 0.0, 10.0, 20.0), scale: 1.0 }
    }

    #[test]
    fn turning_a_point_and_back_lands_where_it_started() {
        let p = picture(30, 50);
        for quarters in 0..4 {
            let turned = p.rotated(quarters);
            for (x, y) in [(0.0, 0.0), (3.0, 7.0), (29.0, 1.0), (12.5, 49.0)] {
                let (tx, ty) = p.rotate_point(quarters, x, y);
                let (bx, by) = turned.unrotate(quarters, tx, ty);
                assert!((bx - x).abs() < 1e-9 && (by - y).abs() < 1e-9, "{quarters}: ({x}, {y}) came back as ({bx}, {by})");
            }
        }
    }

    #[test]
    fn a_pixel_turns_with_its_picture() {
        let p = picture(30, 50);
        for quarters in 0..4 {
            let turned = p.rotated(quarters);
            for (x, y) in [(0usize, 0usize), (3, 7), (29, 1), (12, 49)] {
                // Pixel centres turn like points.
                let (tx, ty) = p.rotate_point(quarters, x as f64 + 0.5, y as f64 + 0.5);
                let (tx, ty) = (tx.floor() as usize, ty.floor() as usize);
                assert_eq!(turned.pixels[ty * turned.width as usize + tx], p.pixels[y * 30 + x], "{quarters}: ({x}, {y})");
            }
        }
    }
}
