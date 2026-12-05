//! # pdftext-ocr
//!
//! Reads PDF pages that have no text in them (scans, and pages whose words were turned into shapes
//! when they were printed) with OCR, in pure Rust. [`pdftext`] lists what the page paints, this crate
//! draws it to a picture and recognises the words with [`ocrs`], and every word comes back with its
//! box in page coordinates (points, origin bottom left), the same space as [`pdftext::Letter`].
//!
//! The recognition models are not bundled: download `text-detection.onnx` and
//! `text-recognition.onnx` from the [ocrs models](https://github.com/robertknight/ocrs-models) and
//! load them with [`Ocr::from_files`]. Build in release mode; the models are very slow in debug.
//!
//! ```no_run
//! let ocr = pdftext_ocr::Ocr::from_files("models/text-detection.onnx", "models/text-recognition.onnx").unwrap();
//! let document = pdftext::Document::open(std::fs::read("scan.pdf").unwrap()).unwrap();
//! for page in document.pages() {
//!     if pdftext_ocr::needs_ocr(&page.content()) {
//!         let read = ocr.read_page(&page, &pdftext_ocr::Options::default()).unwrap();
//!         println!("{}", read.text());
//!     }
//! }
//! ```

mod decode;
mod render;

use std::path::Path;

use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem};
use pdftext::{Page, PageContent, Rect};

pub use render::{Picture, render};

/// What went wrong.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A model file could not be read or loaded.
    #[error("could not load the OCR model: {0}")]
    Model(String),
    /// The OCR engine failed on a picture.
    #[error("OCR failed: {0}")]
    Ocr(String),
}

/// How a page is turned before it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    /// Work it out: pages scanned or saved sideways or upside down are read the right way up.
    Auto,
    /// Turn the picture clockwise this many quarter turns, and read only that.
    QuarterTurns(u32),
}

/// How a page is read.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The picture's longer side in pixels. 3300 is about 280 dots to the inch on A4.
    pub long_edge: u32,
    /// How the page is turned.
    pub rotation: Rotation,
}

impl Default for Options {
    fn default() -> Self {
        Self { long_edge: 3300, rotation: Rotation::Auto }
    }
}

/// A recognised word.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    /// What it says.
    pub text: String,
    /// Where it is on the page.
    pub bbox: Rect,
}

/// A recognised line of words, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    /// The words joined by spaces.
    pub text: String,
    /// The box around every word.
    pub bbox: Rect,
    /// The words, left to right as read.
    pub words: Vec<OcrWord>,
}

/// A page as OCR read it.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrPage {
    /// The lines, top to bottom as read.
    pub lines: Vec<OcrLine>,
    /// How many clockwise quarter turns the picture needed to be read the right way up.
    pub quarter_turns: u32,
}

impl OcrPage {
    /// The page's text, one line per line.
    pub fn text(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    /// Every word.
    pub fn words(&self) -> impl Iterator<Item = &OcrWord> {
        self.lines.iter().flat_map(|l| l.words.iter())
    }
}

/// Whether a page has no text of its own but paints something that could be words: an image, or
/// more shapes than a page of ruling lines would have.
pub fn needs_ocr(content: &PageContent) -> bool {
    content.letters.iter().all(|l| l.text.trim().is_empty()) && (!content.images.is_empty() || content.paths.len() > 200)
}

/// The OCR engine with its models loaded. Load it once and share it: `read_page` takes `&self`.
pub struct Ocr {
    engine: OcrEngine,
    /// The detection model's input, height by width: pictures are searched for words in tiles this big.
    tile: (usize, usize),
}

impl std::fmt::Debug for Ocr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ocr").finish_non_exhaustive()
    }
}

impl Ocr {
    /// Loads the detection and recognition models from `.onnx` (or `.rten`) files.
    pub fn from_files(detection: impl AsRef<Path>, recognition: impl AsRef<Path>) -> Result<Self, Error> {
        let load = |p: &Path| rten::Model::load_file(p).map_err(|e| Error::Model(format!("{}: {e}", p.display())));
        Self::from_models(load(detection.as_ref())?, load(recognition.as_ref())?)
    }

    /// Loads the models from their bytes.
    pub fn from_bytes(detection: Vec<u8>, recognition: Vec<u8>) -> Result<Self, Error> {
        let load = |b: Vec<u8>| rten::Model::load(b).map_err(|e| Error::Model(e.to_string()));
        Self::from_models(load(detection)?, load(recognition)?)
    }

    fn from_models(detection: rten::Model, recognition: rten::Model) -> Result<Self, Error> {
        let fixed = |d: &rten::Dimension| match d {
            rten::Dimension::Fixed(n) => Some(*n),
            rten::Dimension::Symbolic(_) => None,
        };
        let tile = match detection.input_shape(0).as_deref() {
            Some([_, _, h, w]) => fixed(h).zip(fixed(w)).unwrap_or((800, 600)),
            _ => (800, 600),
        };
        let engine = OcrEngine::new(OcrEngineParams {
            detection_model: Some(detection),
            recognition_model: Some(recognition),
            ..Default::default()
        })
        .map_err(|e| Error::Model(e.to_string()))?;
        Ok(Self { engine, tile })
    }

    /// Draws the page and reads it.
    pub fn read_page(&self, page: &Page<'_>, options: &Options) -> Result<OcrPage, Error> {
        let picture = render(page, options.long_edge);
        self.read_picture(&picture, options.rotation)
    }

    /// Reads a picture of a page.
    pub fn read_picture(&self, picture: &Picture, rotation: Rotation) -> Result<OcrPage, Error> {
        let cleaned = picture.without_rules();
        let picture = &cleaned;
        // Words are found once, on the picture as it is; for each way up that is tried, their boxes
        // are turned with it.
        let words = self.detect_words(picture)?;
        let quarters = match rotation {
            Rotation::QuarterTurns(q) => q % 4,
            Rotation::Auto => {
                // Words are wider than they are tall: if most boxes are tall, the page is on its side.
                // Either way it may also be upside down, so both turns that would make it upright read
                // a sample of lines, and the one that reads more words wins.
                let candidates = if mostly_tall(&words) { [1, 3] } else { [0, 2] };
                let mut best = (0usize, candidates[0]);
                for quarters in candidates {
                    let score = score(&self.read_turned(picture, quarters, &words, Some(SAMPLE_LINES))?);
                    if score > best.0 {
                        best = (score, quarters);
                    }
                }
                best.1
            }
        };
        self.read_turned(picture, quarters, &words, None)
    }

    /// Finds the words on a picture, searching it a tile at a time at its own resolution. Handing the
    /// whole page to the detection model would shrink it to the model's input size first, and small
    /// print (decimal points above all) would be lost.
    fn detect_words(&self, full: &Picture) -> Result<Vec<rten_imageproc::RotatedRect>, Error> {
        // The model finds words best when a line of print is about fifteen pixels tall: the picture is
        // searched with its long side at 1650 pixels (half of the default 3300), and read at full size.
        let factor = (full.width.max(full.height) as f32 / DETECT_LONG_EDGE).max(1.0);
        let small;
        let picture = if factor > 1.01 {
            small = full.shrunk(factor);
            &small
        } else {
            full
        };
        let (w, h) = (picture.width as usize, picture.height as usize);
        let (tile_h, tile_w) = self.tile;
        let overlap = 96.min(tile_w / 4).min(tile_h / 4);
        let starts = |length: usize, tile: usize| -> Vec<usize> {
            if length <= tile {
                return vec![0];
            }
            let step = tile - overlap;
            let mut v: Vec<usize> = (0..).map(|i| i * step).take_while(|s| s + tile < length).collect();
            v.push(length - tile);
            v
        };
        let mut probability = vec![0f32; w * h];
        let mut tile_pixels = Vec::with_capacity(tile_w * tile_h);
        for y0 in starts(h, tile_h) {
            for x0 in starts(w, tile_w) {
                let (tw, th) = (tile_w.min(w - x0), tile_h.min(h - y0));
                tile_pixels.clear();
                for y in y0..y0 + th {
                    tile_pixels.extend_from_slice(&picture.pixels[y * w + x0..y * w + x0 + tw]);
                }
                // A blank tile has nothing to find.
                if tile_pixels.iter().all(|p| *p > 250) {
                    continue;
                }
                let source = ImageSource::from_bytes(&tile_pixels, (tw as u32, th as u32)).map_err(|e| Error::Ocr(e.to_string()))?;
                let input = self.engine.prepare_input(source).map_err(|e| Error::Ocr(e.to_string()))?;
                let found = self.engine.detect_text_pixels(&input).map_err(|e| Error::Ocr(e.to_string()))?;
                for ty in 0..th {
                    for tx in 0..tw {
                        let p = &mut probability[(y0 + ty) * w + x0 + tx];
                        *p = p.max(found[[ty, tx]]);
                    }
                }
            }
        }
        let threshold = self.engine.detection_threshold();
        // Two thresholds: what the model is sure of is text, and the faint pixels around it are too,
        // up to about a character away. The model's confidence fades towards a word's ends, and one
        // threshold cuts digits and commas off the box; a low threshold alone joins whole columns.
        let low = threshold * 0.5;
        let reach: u16 = 6;
        let mut distance = vec![u16::MAX; w * h];
        let mut queue = std::collections::VecDeque::new();
        for (i, p) in probability.iter().enumerate() {
            if *p > threshold {
                distance[i] = 0;
                queue.push_back(i);
            }
        }
        while let Some(i) = queue.pop_front() {
            let d = distance[i];
            if d >= reach {
                continue;
            }
            let (x, y) = (i % w, i / w);
            let neighbours = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            for n in neighbours.into_iter().flatten() {
                if distance[n] == u16::MAX && probability[n] > low {
                    distance[n] = d + 1;
                    queue.push_back(n);
                }
            }
        }
        let mask = rten_tensor::NdTensor::from_data([h, w], distance.iter().map(|d| *d != u16::MAX).collect::<Vec<_>>());
        let rects = rten_imageproc::find_contours(rten_tensor::prelude::AsView::view(&mask), rten_imageproc::RetrievalMode::External)
            .iter()
            .filter_map(|poly| {
                let points: Vec<_> = poly.iter().map(|p| p.to_f32()).collect();
                let simplified: Vec<_> = rten_imageproc::simplify_polygon(&points, 2.0)
                    .into_iter()
                    .map(|p| rten_imageproc::PointF::from_yx(p.y * factor, p.x * factor))
                    .collect();
                let grow = 6.0 * factor;
                rten_imageproc::min_area_rect(&simplified).map(|mut r| {
                    r.resize(r.width() + grow, r.height() + grow);
                    r
                })
            })
            .filter(|r| r.area() >= 100.0 * factor * factor)
            .collect();
        Ok(rects)
    }

    /// Reads the picture turned clockwise `quarters` times, with the word boxes found on it unturned;
    /// with `sample`, only that many of the lines with the most words.
    fn read_turned(
        &self,
        picture: &Picture,
        quarters: u32,
        words: &[rten_imageproc::RotatedRect],
        sample: Option<usize>,
    ) -> Result<OcrPage, Error> {
        let turned = picture.rotated(quarters);
        let source = ImageSource::from_bytes(&turned.pixels, (turned.width, turned.height)).map_err(|e| Error::Ocr(e.to_string()))?;
        let input = self.engine.prepare_input(source).map_err(|e| Error::Ocr(e.to_string()))?;
        let turned_words: Vec<_> = words
            .iter()
            .filter_map(|r| {
                let corners = r.corners().map(|p| {
                    let (x, y) = picture.rotate_point(quarters, f64::from(p.x), f64::from(p.y));
                    rten_imageproc::PointF::from_yx(y as f32, x as f32)
                });
                rten_imageproc::min_area_rect(&corners)
            })
            .collect();
        let mut line_rects = self.engine.find_text_lines(&input, &turned_words);
        if let Some(n) = sample
            && line_rects.len() > n
        {
            let mut by_words: Vec<usize> = (0..line_rects.len()).collect();
            by_words.sort_by_key(|i| std::cmp::Reverse(line_rects[*i].len()));
            let mut keep = by_words[..n].to_vec();
            keep.sort_unstable();
            line_rects = keep.into_iter().map(|i| std::mem::take(&mut line_rects[i])).collect();
        }
        // ocrs squeezes a line into at most 2,400 by 64 pixels, so a table row read whole is squashed
        // and its figures run together. Rows are read in pieces, split at column gaps, and the pieces
        // joined back into their line.
        let (pieces, owner) = split_lines(&line_rects);
        let read = self.engine.recognize_text(&input, &pieces).map_err(|e| Error::Ocr(e.to_string()))?;
        let mut lines: Vec<Vec<ocrs::TextLine>> = vec![Vec::new(); line_rects.len()];
        for (piece, line) in read.into_iter().zip(owner) {
            if let Some(piece) = piece {
                lines[line].push(piece);
            }
        }

        // A box in the turned picture's pixels, back on the page.
        let to_page = |left: i32, top: i32, right: i32, bottom: i32| {
            let corners = [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
                let (ux, uy) = turned.unrotate(quarters, f64::from(x), f64::from(y));
                picture.to_page(ux, uy)
            });
            Rect::bounding(&corners).unwrap_or_default()
        };

        let mut out = Vec::new();
        for pieces in lines {
            let words: Vec<OcrWord> = pieces
                .iter()
                .flat_map(|piece| piece.words())
                .map(|w| {
                    let r = w.bounding_rect();
                    OcrWord { text: w.to_string(), bbox: to_page(r.left(), r.top(), r.right(), r.bottom()) }
                })
                .collect();
            if words.is_empty() {
                continue;
            }
            let bbox = words.iter().skip(1).fold(words[0].bbox, |r, w| r.union(&w.bbox));
            let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            out.push(OcrLine { text, bbox, words });
        }
        Ok(OcrPage { lines: out, quarter_turns: quarters })
    }
}

/// Splits lines (word boxes in reading order, on an upright picture) where the gap between two words
/// is wider than two line heights, or where a piece would grow past thirty line heights. Returns the
/// pieces and, for each, the line it came from.
fn split_lines(lines: &[Vec<rten_imageproc::RotatedRect>]) -> (Vec<Vec<rten_imageproc::RotatedRect>>, Vec<usize>) {
    let bounds = |r: &rten_imageproc::RotatedRect| {
        let c = r.corners();
        let (l, rt) = c.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.x), b.max(p.x)));
        let (t, bt) = c.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.y), b.max(p.y)));
        (l, rt, bt - t)
    };
    let (mut pieces, mut owner) = (Vec::new(), Vec::new());
    for (index, line) in lines.iter().enumerate() {
        let mut heights: Vec<f32> = line.iter().map(|r| bounds(r).2).collect();
        heights.sort_by(f32::total_cmp);
        let height = heights.get(heights.len() / 2).copied().unwrap_or(1.0).max(1.0);
        let spans: Vec<(f32, f32)> = line.iter().map(&bounds).map(|(l, r, _)| (l, r)).collect();
        let mut piece: Vec<rten_imageproc::RotatedRect> = Vec::new();
        let mut piece_left = 0.0;
        let mut last_right = 0.0;
        for (i, word) in line.iter().enumerate() {
            let (left, right) = spans[i];
            if !piece.is_empty() && (left - last_right > 2.0 * height || right - piece_left > 30.0 * height) {
                pieces.push(std::mem::take(&mut piece));
                owner.push(index);
            }
            if piece.is_empty() {
                piece_left = left;
            }
            piece.push(*word);
            last_right = right;
        }
        if !piece.is_empty() {
            pieces.push(piece);
            owner.push(index);
        }
    }
    (pieces, owner)
}

/// The long side, in pixels, of the picture words are searched for on.
const DETECT_LONG_EDGE: f32 = 1650.0;

/// Lines read from each way up to decide which is right.
const SAMPLE_LINES: usize = 12;

/// Whether most word boxes are taller than they are wide.
fn mostly_tall(words: &[rten_imageproc::RotatedRect]) -> bool {
    let (mut tall, mut wide) = (0usize, 0usize);
    for word in words {
        let corners = word.corners();
        let (min_x, max_x) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.x), b.max(p.x)));
        let (min_y, max_y) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.y), b.max(p.y)));
        let (width, height) = (max_x - min_x, max_y - min_y);
        if height > width * 1.5 {
            tall += 1;
        } else if width > height * 1.5 {
            wide += 1;
        }
    }
    tall > wide
}

/// How well a reading went: characters in words of two or more letters and digits. A page read upside
/// down comes back as short fragments and punctuation.
fn score(page: &OcrPage) -> usize {
    page.words()
        .filter(|w| w.text.chars().filter(|c| c.is_alphanumeric()).count() >= 2)
        .map(|w| w.text.chars().filter(|c| c.is_alphanumeric()).count())
        .sum()
}
