//! A page and its content (ISO 32000-1 §8–9): the graphics state, text showing, form XObjects and
//! paths, interpreted once into letters, ruling lines and an image count.

use std::collections::HashMap;
use std::sync::Arc;

use crate::document::{Document, Inherited};
use crate::font::{Font, Glyph};
use crate::geometry::{Matrix, Point, Rect};
use crate::layout::{self, Line, Word};
use crate::lexer::{Lexer, Token};
use crate::object::{Dictionary, Object};

/// Form XObjects nested deeper than this are a loop.
const MAX_FORM_DEPTH: usize = 12;
/// A page with more marks than this is a picture traced in vectors, not a table.
const MAX_RULES: usize = 4000;

/// Which way a letter runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// Left to right.
    Horizontal,
    /// Upside down, right to left.
    Rotate180,
    /// Top to bottom.
    Rotate90,
    /// Bottom to top.
    Rotate270,
    /// Any other angle.
    Other,
}

/// One glyph as drawn, in page user space (points, origin bottom left).
#[derive(Debug, Clone)]
pub struct Letter {
    /// The Unicode text of the glyph (usually one character, a ligature may give several).
    pub text: String,
    /// Where the glyph's baseline starts.
    pub start: Point,
    /// Where its baseline ends, one advance width on.
    pub end: Point,
    /// The advance width in user space.
    pub width: f64,
    /// The glyph's box, axis-aligned.
    pub bbox: Rect,
    /// The font size set by `Tf`.
    pub font_size: f64,
    /// The size the glyph is actually drawn at, after every scaling.
    pub point_size: f64,
    /// Which way the text runs.
    pub orientation: Orientation,
    /// The font's base name.
    pub font_name: Arc<str>,
    /// Position in the content stream, from zero.
    pub sequence: usize,
}

/// A ruling line: a stroked or thin filled segment long enough to separate columns or rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    /// The segment's bounding box.
    pub bbox: Rect,
}

impl Rule {
    /// Runs down the page.
    pub fn is_vertical(&self) -> bool {
        self.bbox.height() > self.bbox.width()
    }
}

/// Everything a page drew that text extraction cares about.
#[derive(Debug, Clone, Default)]
pub struct PageContent {
    /// Every glyph, in content-stream order.
    pub letters: Vec<Letter>,
    /// The bounding box of every painted subpath (see [`PageContent::rules`] for the filtered set).
    pub paths: Vec<Rect>,
    /// Images drawn on the page: (width, height) in samples.
    pub images: Vec<(u32, u32)>,
}

impl PageContent {
    /// Painted subpaths thin and long enough to be ruling lines.
    pub fn rules(&self, min_length: f64, max_thickness: f64) -> Vec<Rule> {
        self.paths
            .iter()
            .filter(|r| {
                let (w, h) = (r.width(), r.height());
                (w <= max_thickness && h >= min_length) || (h <= max_thickness && w >= min_length)
            })
            .take(MAX_RULES)
            .map(|bbox| Rule { bbox: *bbox })
            .collect()
    }

    /// Letters grouped into words by nearest neighbour (PdfPig's algorithm).
    pub fn words(&self) -> Vec<Word> {
        layout::words(&self.letters)
    }

    /// Words grouped into reading-order lines.
    pub fn lines(&self) -> Vec<Line> {
        layout::lines(self.words())
    }

    /// The page's text, one line per line.
    pub fn text(&self) -> String {
        self.lines().iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }
}

/// A page of a document.
pub struct Page<'d> {
    doc: &'d Document,
    /// One-based page number.
    pub number: usize,
    dict: Dictionary,
    inherited: Inherited,
}

impl std::fmt::Debug for Page<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page").field("number", &self.number).finish()
    }
}

impl<'d> Page<'d> {
    pub(crate) fn new(doc: &'d Document, number: usize, dict: Dictionary, inherited: Inherited) -> Self {
        Self { doc, number, dict, inherited }
    }

    /// The media box: the page's full extent.
    pub fn media_box(&self) -> Rect {
        rect_of(self.inherited.media_box.as_ref()).unwrap_or(Rect::new(0.0, 0.0, 612.0, 792.0))
    }

    /// The crop box, else the media box.
    pub fn crop_box(&self) -> Rect {
        rect_of(self.inherited.crop_box.as_ref()).unwrap_or_else(|| self.media_box())
    }

    /// The page's rotation in degrees, a multiple of 90.
    pub fn rotation(&self) -> i64 {
        self.inherited.rotate.rem_euclid(360)
    }

    /// The page's raw content stream, all parts joined.
    pub fn content_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self.doc.dict_get(&self.dict, b"Contents") {
            Object::Stream(s) => out = self.doc.decode_stream(&s),
            Object::Array(parts) => {
                for part in parts {
                    if let Object::Stream(s) = self.doc.resolve(&part) {
                        out.extend_from_slice(&self.doc.decode_stream(&s));
                        out.push(b'\n');
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Interprets the page.
    pub fn content(&self) -> PageContent {
        let resources =
            self.inherited.resources.as_ref().map(|r| self.doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
        let mut interpreter = Interpreter { doc: self.doc, out: PageContent::default(), fonts: HashMap::new(), sequence: 0 };
        let bytes = self.content_bytes();
        interpreter.run(&bytes, &resources, Matrix::IDENTITY, 0);
        interpreter.out
    }
}

fn rect_of(object: Option<&Object>) -> Option<Rect> {
    let v: Vec<f64> = object?.as_array()?.iter().filter_map(Object::as_f64).collect();
    (v.len() == 4).then(|| Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])))
}

#[derive(Clone)]
struct TextState {
    char_spacing: f64,
    word_spacing: f64,
    horizontal_scale: f64,
    leading: f64,
    font: Option<Arc<Font>>,
    size: f64,
    rise: f64,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    text: TextState,
}

struct Interpreter<'d> {
    doc: &'d Document,
    out: PageContent,
    /// Fonts by their dictionary's identity, shared by every form on the page.
    fonts: HashMap<FontKey, Arc<Font>>,
    sequence: usize,
}

#[derive(Hash, PartialEq, Eq)]
enum FontKey {
    Ref(crate::object::ObjectId),
    Inline(Vec<u8>, usize),
}

impl Interpreter<'_> {
    fn font(&mut self, resources: &Dictionary, name: &[u8]) -> Option<Arc<Font>> {
        let fonts = self.doc.dict_get(resources, b"Font");
        let entry = fonts.as_dict()?.get(name)?.clone();
        let key = match &entry {
            Object::Reference(id) => FontKey::Ref(*id),
            _ => FontKey::Inline(name.to_vec(), resources as *const Dictionary as usize),
        };
        if let Some(f) = self.fonts.get(&key) {
            return Some(f.clone());
        }
        let dict = self.doc.resolve(&entry);
        let font = Arc::new(Font::load(self.doc, dict.as_dict()?));
        self.fonts.insert(key, font.clone());
        Some(font)
    }

    fn run(&mut self, content: &[u8], resources: &Dictionary, base: Matrix, depth: usize) {
        let mut state = State {
            ctm: base,
            text: TextState { char_spacing: 0.0, word_spacing: 0.0, horizontal_scale: 1.0, leading: 0.0, font: None, size: 0.0, rise: 0.0 },
        };
        let mut stack: Vec<State> = Vec::new();
        let mut tm = Matrix::IDENTITY;
        let mut tlm = Matrix::IDENTITY;
        let mut operands: Vec<Object> = Vec::with_capacity(8);
        let mut subpaths: Vec<Vec<Point>> = Vec::new();
        let mut current: Vec<Point> = Vec::new();
        let mut glyphs: Vec<Glyph> = Vec::new();
        let mut lexer = Lexer::new(content);

        while let Some(token) = lexer.next_token() {
            let op: &[u8] = match token {
                Token::Keyword(k) => k,
                Token::ArrayStart => {
                    lexer.pos -= 1;
                    if let Some(o) = lexer.parse_object() {
                        operands.push(o);
                    }
                    continue;
                }
                Token::DictStart => {
                    lexer.pos -= 2;
                    if let Some(o) = lexer.parse_object() {
                        operands.push(o);
                    }
                    continue;
                }
                Token::Object(o) => {
                    operands.push(o);
                    continue;
                }
                Token::ArrayEnd | Token::DictEnd => continue,
            };
            let num = |i: usize| operands.get(i).and_then(Object::as_f64).unwrap_or(0.0);
            let n = operands.len();
            let last = |k: usize| if n >= k { n - k } else { usize::MAX };

            match op {
                b"q" => stack.push(state.clone()),
                b"Q" => {
                    if let Some(s) = stack.pop() {
                        state = s;
                    }
                }
                b"cm" if n >= 6 => {
                    let i = last(6);
                    let m = Matrix([num(i), num(i + 1), num(i + 2), num(i + 3), num(i + 4), num(i + 5)]);
                    state.ctm = m.multiply(&state.ctm);
                }
                b"BT" => {
                    tm = Matrix::IDENTITY;
                    tlm = Matrix::IDENTITY;
                }
                b"ET" => {}
                b"Tc" if n >= 1 => state.text.char_spacing = num(last(1)),
                b"Tw" if n >= 1 => state.text.word_spacing = num(last(1)),
                b"Tz" if n >= 1 => state.text.horizontal_scale = num(last(1)) / 100.0,
                b"TL" if n >= 1 => state.text.leading = num(last(1)),
                b"Ts" if n >= 1 => state.text.rise = num(last(1)),
                b"Tf" if n >= 2 => {
                    let i = last(2);
                    if let Some(name) = operands[i].as_name() {
                        state.text.font = self.font(resources, name);
                    }
                    state.text.size = num(i + 1);
                }
                b"Td" if n >= 2 => {
                    let i = last(2);
                    tlm = Matrix::translate(num(i), num(i + 1)).multiply(&tlm);
                    tm = tlm;
                }
                b"TD" if n >= 2 => {
                    let i = last(2);
                    state.text.leading = -num(i + 1);
                    tlm = Matrix::translate(num(i), num(i + 1)).multiply(&tlm);
                    tm = tlm;
                }
                b"Tm" if n >= 6 => {
                    let i = last(6);
                    tlm = Matrix([num(i), num(i + 1), num(i + 2), num(i + 3), num(i + 4), num(i + 5)]);
                    tm = tlm;
                }
                b"T*" => {
                    tlm = Matrix::translate(0.0, -state.text.leading).multiply(&tlm);
                    tm = tlm;
                }
                b"Tj" if n >= 1 => {
                    if let Some(s) = operands[last(1)].as_string() {
                        let s = s.to_vec();
                        self.show(&s, &state, &mut tm, &mut glyphs);
                    }
                }
                b"'" if n >= 1 => {
                    tlm = Matrix::translate(0.0, -state.text.leading).multiply(&tlm);
                    tm = tlm;
                    if let Some(s) = operands[last(1)].as_string() {
                        let s = s.to_vec();
                        self.show(&s, &state, &mut tm, &mut glyphs);
                    }
                }
                b"\"" if n >= 3 => {
                    let i = last(3);
                    state.text.word_spacing = num(i);
                    state.text.char_spacing = num(i + 1);
                    tlm = Matrix::translate(0.0, -state.text.leading).multiply(&tlm);
                    tm = tlm;
                    if let Some(s) = operands[i + 2].as_string() {
                        let s = s.to_vec();
                        self.show(&s, &state, &mut tm, &mut glyphs);
                    }
                }
                b"TJ" if n >= 1 => {
                    if let Some(items) = operands[last(1)].as_array() {
                        let items = items.to_vec();
                        for item in items {
                            match item {
                                Object::String(s) => self.show(&s, &state, &mut tm, &mut glyphs),
                                other => {
                                    if let Some(adjust) = other.as_f64() {
                                        let tx = -adjust / 1000.0 * state.text.size * state.text.horizontal_scale;
                                        tm = Matrix::translate(tx, 0.0).multiply(&tm);
                                    }
                                }
                            }
                        }
                    }
                }
                // Paths, in user space as they are built.
                b"m" if n >= 2 => {
                    if current.len() > 1 {
                        subpaths.push(std::mem::take(&mut current));
                    }
                    current.clear();
                    current.push(state.ctm.apply(Point::new(num(last(2)), num(last(2) + 1))));
                }
                b"l" if n >= 2 => current.push(state.ctm.apply(Point::new(num(last(2)), num(last(2) + 1)))),
                b"c" if n >= 6 => {
                    let i = last(6);
                    for k in 0..3 {
                        current.push(state.ctm.apply(Point::new(num(i + 2 * k), num(i + 2 * k + 1))));
                    }
                }
                b"v" | b"y" if n >= 4 => {
                    let i = last(4);
                    for k in 0..2 {
                        current.push(state.ctm.apply(Point::new(num(i + 2 * k), num(i + 2 * k + 1))));
                    }
                }
                b"h" => {
                    if let Some(first) = current.first().copied() {
                        current.push(first);
                    }
                }
                b"re" if n >= 4 => {
                    let i = last(4);
                    let (x, y, w, h) = (num(i), num(i + 1), num(i + 2), num(i + 3));
                    if current.len() > 1 {
                        subpaths.push(std::mem::take(&mut current));
                    }
                    current.clear();
                    subpaths.push(
                        [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)]
                            .iter()
                            .map(|(a, b)| state.ctm.apply(Point::new(*a, *b)))
                            .collect(),
                    );
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                    if current.len() > 1 {
                        subpaths.push(std::mem::take(&mut current));
                    }
                    current.clear();
                    for path in subpaths.drain(..) {
                        if self.out.paths.len() < MAX_RULES * 4
                            && let Some(r) = Rect::bounding(&path)
                        {
                            self.out.paths.push(r);
                        }
                    }
                }
                b"n" => {
                    current.clear();
                    subpaths.clear();
                }
                b"Do" if n >= 1 => {
                    if let Some(name) = operands[last(1)].as_name() {
                        let name = name.to_vec();
                        self.draw_xobject(resources, &name, &state, depth);
                    }
                }
                b"BI" => {
                    // Inline image: skip to EI. The dictionary is small; the data is binary.
                    let mut width = 0;
                    let mut height = 0;
                    let mut key: Option<Vec<u8>> = None;
                    while let Some(t) = lexer.next_token() {
                        match t {
                            Token::Keyword(b"ID") => break,
                            Token::Object(Object::Name(n)) if key.is_none() => key = Some(n.as_bytes().to_vec()),
                            Token::Object(v) => {
                                match key.as_deref() {
                                    Some(b"W" | b"Width") => width = v.as_i64().unwrap_or(0),
                                    Some(b"H" | b"Height") => height = v.as_i64().unwrap_or(0),
                                    _ => {}
                                }
                                key = None;
                            }
                            _ => key = None,
                        }
                    }
                    skip_inline_image(&mut lexer);
                    self.out.images.push((width.max(0) as u32, height.max(0) as u32));
                }
                _ => {}
            }
            operands.clear();
        }
    }

    fn show(&mut self, bytes: &[u8], state: &State, tm: &mut Matrix, glyphs: &mut Vec<Glyph>) {
        let Some(font) = state.text.font.clone() else { return };
        let text = &state.text;
        glyphs.clear();
        font.decode(bytes, glyphs);
        for glyph in glyphs.iter() {
            let trm = Matrix([text.size * text.horizontal_scale, 0.0, 0.0, text.size, 0.0, text.rise]).multiply(tm).multiply(&state.ctm);
            let start = trm.apply(Point::new(0.0, 0.0));
            let end = trm.apply(Point::new(glyph.advance, 0.0));
            let corners = [
                trm.apply(Point::new(glyph.bbox[0], glyph.bbox[1])),
                trm.apply(Point::new(glyph.bbox[2], glyph.bbox[1])),
                trm.apply(Point::new(glyph.bbox[2], glyph.bbox[3])),
                trm.apply(Point::new(glyph.bbox[0], glyph.bbox[3])),
            ];
            let bbox = Rect::bounding(&corners).unwrap_or(Rect::new(start.x, start.y, end.x, end.y));
            let scale = tm.multiply(&state.ctm);
            let point_size = (text.size * font.size_factor() * scale.vertical_scale() * 100.0).round() / 100.0;
            let orientation = orientation(start, end, &trm);

            self.out.letters.push(Letter {
                text: glyph.text.clone(),
                start,
                end,
                width: start.distance(end),
                bbox,
                font_size: text.size,
                point_size,
                orientation,
                font_name: Arc::from(font.name.as_str()),
                sequence: self.sequence,
            });
            self.sequence += 1;

            let spacing = if glyph.length == 1 && glyph.code == 32 { text.word_spacing } else { 0.0 };
            let tx = (glyph.advance * text.size + text.char_spacing + spacing) * text.horizontal_scale;
            *tm = Matrix::translate(tx, 0.0).multiply(tm);
        }
    }

    fn draw_xobject(&mut self, resources: &Dictionary, name: &[u8], state: &State, depth: usize) {
        let xobjects = self.doc.dict_get(resources, b"XObject");
        let Some(entry) = xobjects.as_dict().and_then(|d| d.get(name)).cloned() else { return };
        let Object::Stream(stream) = self.doc.resolve(&entry) else { return };
        match stream.dict.name(b"Subtype") {
            Some(b"Image") => {
                let w = self.doc.dict_get(&stream.dict, b"Width").as_i64().unwrap_or(0).max(0) as u32;
                let h = self.doc.dict_get(&stream.dict, b"Height").as_i64().unwrap_or(0).max(0) as u32;
                self.out.images.push((w, h));
            }
            Some(b"Form") if depth < MAX_FORM_DEPTH => {
                let matrix = match self.doc.dict_get(&stream.dict, b"Matrix") {
                    Object::Array(m) if m.len() == 6 => {
                        let v: Vec<f64> = m.iter().map(|o| o.as_f64().unwrap_or(0.0)).collect();
                        Matrix([v[0], v[1], v[2], v[3], v[4], v[5]])
                    }
                    _ => Matrix::IDENTITY,
                };
                let form_resources = match self.doc.dict_get(&stream.dict, b"Resources") {
                    Object::Dictionary(d) => d,
                    _ => resources.clone(),
                };
                let content = self.doc.decode_stream(&stream);
                self.run(&content, &form_resources, matrix.multiply(&state.ctm), depth + 1);
            }
            _ => {}
        }
    }
}

fn orientation(start: Point, end: Point, trm: &Matrix) -> Orientation {
    const EPSILON: f64 = 10e-5;
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    if dy.abs() < EPSILON {
        if dx.abs() < EPSILON {
            return rotation_orientation(trm);
        }
        return if dx < 0.0 { Orientation::Rotate180 } else { Orientation::Horizontal };
    }
    if dx.abs() < EPSILON {
        return if start.y > end.y { Orientation::Rotate90 } else { Orientation::Rotate270 };
    }
    Orientation::Other
}

/// A zero-width glyph runs nowhere; its orientation is the matrix's.
fn rotation_orientation(trm: &Matrix) -> Orientation {
    let angle = trm.0[1].atan2(trm.0[0]).to_degrees();
    match angle.round() as i64 {
        0 => Orientation::Horizontal,
        -90 => Orientation::Rotate90,
        180 | -180 => Orientation::Rotate180,
        90 => Orientation::Rotate270,
        _ => Orientation::Other,
    }
}

fn skip_inline_image(lexer: &mut Lexer) {
    // One whitespace byte after ID, then data until whitespace + "EI" + delimiter.
    lexer.pos += 1;
    let data = lexer.data;
    while lexer.pos + 2 < data.len() {
        if crate::lexer::is_whitespace(data[lexer.pos])
            && &data[lexer.pos + 1..lexer.pos + 3] == b"EI"
            && data.get(lexer.pos + 3).is_none_or(|b| !crate::lexer::is_regular(*b))
        {
            lexer.pos += 3;
            return;
        }
        lexer.pos += 1;
    }
    lexer.pos = data.len();
}
