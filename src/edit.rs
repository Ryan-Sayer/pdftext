//! Making new files out of read ones: joining documents, and stamping text on every page.

use std::collections::{HashMap, VecDeque};

use crate::document::{Document, header_version};
use crate::marks::Colour;
use crate::object::{Dictionary, Name, Object, ObjectId, Stream};
use crate::page::Page;
use crate::unlock::write_file;

/// The resource name a stamp's font is registered under.
const STAMP_FONT: &str = "PdftextStamp";

/// A line of text to write on every page of a document, with [`Document::stamp`].
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    /// What it says, in Helvetica. Characters outside the Windows Latin set come out as `?`.
    pub text: String,
    /// How far the text starts from the left edge of the page, in points.
    pub x: f64,
    /// How far its baseline is from the bottom edge.
    pub y: f64,
    /// The font size.
    pub size: f64,
    /// The colour.
    pub colour: Colour,
}

impl Stamp {
    /// Small dark grey text in the bottom left corner, the way a reference or a page footer is printed.
    pub fn footer(text: impl Into<String>) -> Self {
        Self { text: text.into(), x: 28.0, y: 14.0, size: 7.0, colour: Colour::rgb(0.41, 0.41, 0.41) }
    }
}

/// Joins documents into one file, in order. Pages keep their content, resources, size, rotation and annotations;
/// bookmarks and everything else that belongs to a whole document is left out. The result is not encrypted, even when
/// one of the documents was.
pub fn merge(documents: &[&Document]) -> Vec<u8> {
    let mut out = Output::default();
    let tree = out.add(Object::Null);
    let mut kids = Vec::new();
    for document in documents {
        let mut copier = Copier::new(document, &[b"Catalog", b"Pages", b"Outlines"]);
        let first = kids.len();
        for page in document.pages() {
            let mut dict = own_attributes(&page);
            dict.0.retain(|(key, _)| key.as_bytes() != b"Parent");
            kids.push(match page.id {
                Some(id) => {
                    copier.replace(id, dict);
                    copier.reference(id, &mut out)
                }
                None => {
                    let dict = copier.renumber(Object::Dictionary(dict), &mut out);
                    out.add(dict)
                }
            });
        }
        copier.finish(&mut out);
        for page in &kids[first..] {
            if let Some(Object::Dictionary(page)) = out.get_mut(page) {
                page.set(b"Parent", tree.clone());
            }
        }
    }
    let count = Object::Integer(kids.len() as i64);
    if let Some(place) = out.get_mut(&tree) {
        *place = dictionary([("Type", name("Pages")), ("Kids", Object::Array(kids)), ("Count", count)]);
    }
    let catalog = out.add(dictionary([("Type", name("Catalog")), ("Pages", tree)]));
    write_file("1.7", &out.objects, catalog, None, None)
}

impl Document {
    /// The document with a line of text written over every page. Everything else in it stays: the pages' own drawing,
    /// bookmarks, forms, the title. The result is not encrypted, even when the document was.
    pub fn stamp(&self, stamp: &Stamp) -> Vec<u8> {
        let mut out = Output::default();
        let mut copier = Copier::new(self, &[]);
        let mut stamped = Vec::new();
        for page in self.pages() {
            // A page has to be an object of its own (§7.7.3.2); one that isn't can't be written over.
            let Some(id) = page.id else { continue };
            copier.replace(id, own_attributes(&page));
            stamped.push(copier.reference(id, &mut out));
        }
        let mut entry = |key: &[u8]| self.trailer().get(key).map(|value| copier.renumber(value.clone(), &mut out));
        let root = entry(b"Root").unwrap_or_default();
        let info = entry(b"Info");
        let id = entry(b"ID");
        copier.finish(&mut out);

        let font = out.add(dictionary([
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
            ("Encoding", name("WinAnsiEncoding")),
        ]));
        let save_state = out.add(stream(b"q\n".to_vec()));
        for reference in stamped {
            let Some(mut page) = out.resolve(&reference).as_dict().cloned() else { continue };
            let entry = |key: &[u8]| page.get(key).map_or(&Object::Null, |value| out.resolve(value));

            let corner = entry(b"MediaBox").as_array().unwrap_or_default();
            let at = |i: usize| corner.get(i).and_then(|v| out.resolve(v).as_f64()).unwrap_or(0.0);
            let drawn = draw(stamp, at(0) + stamp.x, at(1) + stamp.y);

            // Registered on copies: other pages may share these dictionaries.
            let mut resources = entry(b"Resources").as_dict().cloned().unwrap_or_default();
            let mut fonts = resources.get(b"Font").and_then(|fonts| out.resolve(fonts).as_dict()).cloned().unwrap_or_default();
            fonts.set(STAMP_FONT.as_bytes(), font.clone());
            resources.set(b"Font", Object::Dictionary(fonts));

            // The page's own content goes between a save and a restore, so whatever it leaves set doesn't reach the stamp.
            let mut contents = vec![save_state.clone()];
            match (page.get(b"Contents"), entry(b"Contents")) {
                (_, Object::Array(parts)) => contents.extend(parts.iter().cloned()),
                (Some(content), Object::Stream(_)) => contents.push(content.clone()),
                _ => {}
            }
            contents.push(out.add(stream(drawn)));
            page.set(b"Contents", Object::Array(contents));
            page.set(b"Resources", Object::Dictionary(resources));
            if let Some(place) = out.get_mut(&reference) {
                *place = Object::Dictionary(page);
            }
        }
        write_file(&header_version(self.bytes()), &out.objects, root, info, id)
    }
}

/// The content stream that draws the stamp, with the restore that goes with the save before the page's content.
fn draw(stamp: &Stamp, x: f64, y: f64) -> Vec<u8> {
    let Colour { r, g, b } = stamp.colour;
    let mut text = String::new();
    for byte in win_ansi(&stamp.text) {
        text.push_str(&format!("{byte:02X}"));
    }
    format!("\nQ\nBT\n/{STAMP_FONT} {} Tf\n{r} {g} {b} rg\n{x} {y} Td\n<{text}> Tj\nET\n", stamp.size).into_bytes()
}

/// A page's dictionary with what it inherits from the page tree written into it, so it can leave the tree.
fn own_attributes(page: &Page<'_>) -> Dictionary {
    let mut dict = page.dict.clone();
    let inherited = &page.inherited;
    let rotate = (inherited.rotate != 0).then_some(Object::Integer(inherited.rotate));
    let values = [
        (b"Resources".as_slice(), inherited.resources.clone()),
        (b"MediaBox", inherited.media_box.clone()),
        (b"CropBox", inherited.crop_box.clone()),
        (b"Rotate", rotate),
    ];
    for (key, value) in values {
        if let Some(value) = value
            && !dict.contains(key)
        {
            dict.set(key, value);
        }
    }
    dict
}

/// Text in the encoding the standard fonts are given here, WinAnsiEncoding.
fn win_ansi(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| match c {
            ' '..='~' => c as u8,
            '€' => 0x80,
            '‚' => 0x82,
            'ƒ' => 0x83,
            '„' => 0x84,
            '…' => 0x85,
            '†' => 0x86,
            '‡' => 0x87,
            'ˆ' => 0x88,
            '‰' => 0x89,
            'Š' => 0x8A,
            '‹' => 0x8B,
            'Œ' => 0x8C,
            'Ž' => 0x8E,
            '‘' => 0x91,
            '’' => 0x92,
            '“' => 0x93,
            '”' => 0x94,
            '•' => 0x95,
            '–' => 0x96,
            '—' => 0x97,
            '˜' => 0x98,
            '™' => 0x99,
            'š' => 0x9A,
            '›' => 0x9B,
            'œ' => 0x9C,
            'ž' => 0x9E,
            'Ÿ' => 0x9F,
            '\u{a0}'..='\u{ff}' => c as u8,
            _ => b'?',
        })
        .collect()
}

fn name(text: &str) -> Object {
    Object::Name(Name(text.as_bytes().into()))
}

fn dictionary<const N: usize>(entries: [(&str, Object); N]) -> Object {
    Object::Dictionary(Dictionary(entries.into_iter().map(|(key, value)| (Name(key.as_bytes().into()), value)).collect()))
}

fn stream(raw: Vec<u8>) -> Object {
    Object::Stream(Stream { dict: Dictionary::default(), raw })
}

/// A file being put together: objects numbered from one, in order.
#[derive(Default)]
struct Output {
    objects: Vec<(u32, Object)>,
}

impl Output {
    /// Adds an object and gives back a reference to it.
    fn add(&mut self, object: Object) -> Object {
        let number = self.objects.len() as u32 + 1;
        self.objects.push((number, object));
        Object::Reference(ObjectId::new(number, 0))
    }

    /// The object `reference` names, to change it.
    fn get_mut(&mut self, reference: &Object) -> Option<&mut Object> {
        let index = (reference.as_reference()?.number as usize).checked_sub(1)?;
        self.objects.get_mut(index).map(|(_, object)| object)
    }

    /// `object`, or what it refers to.
    fn resolve<'a>(&'a self, object: &'a Object) -> &'a Object {
        let mut current = object;
        for _ in 0..32 {
            let Object::Reference(id) = current else { return current };
            let Some((_, next)) = (id.number as usize).checked_sub(1).and_then(|i| self.objects.get(i)) else { break };
            current = next;
        }
        &Object::Null
    }
}

/// Copies objects out of one document, each once, with everything they refer to.
struct Copier<'a> {
    document: &'a Document,
    /// Old object numbers and the references that replace them.
    copied: HashMap<u32, Object>,
    /// Copied references whose object has still to be fetched.
    waiting: VecDeque<(ObjectId, Object)>,
    /// Objects to write in place of the document's own.
    replaced: HashMap<u32, Dictionary>,
    /// Kinds of object that stay behind; references to them become references to `null`.
    without: &'static [&'static [u8]],
}

impl<'a> Copier<'a> {
    fn new(document: &'a Document, without: &'static [&'static [u8]]) -> Self {
        Self { document, copied: HashMap::new(), waiting: VecDeque::new(), replaced: HashMap::new(), without }
    }

    /// Writes `dictionary` where the document has object `id`.
    fn replace(&mut self, id: ObjectId, dictionary: Dictionary) {
        self.replaced.insert(id.number, dictionary);
    }

    /// The reference that stands for `id` in `out`.
    fn reference(&mut self, id: ObjectId, out: &mut Output) -> Object {
        if let Some(reference) = self.copied.get(&id.number) {
            return reference.clone();
        }
        // The place is taken now and filled later, so objects may refer to each other in circles.
        let reference = out.add(Object::Null);
        self.copied.insert(id.number, reference.clone());
        self.waiting.push_back((id, reference.clone()));
        reference
    }

    /// Fetches everything referred to so far, and everything that refers to in turn.
    fn finish(mut self, out: &mut Output) {
        while let Some((id, reference)) = self.waiting.pop_front() {
            let object = match self.replaced.remove(&id.number) {
                Some(dictionary) => Object::Dictionary(dictionary),
                None => self.document.get(id),
            };
            let stays = object.as_dict().and_then(|d| d.name(b"Type")).is_some_and(|kind| self.without.contains(&kind));
            let object = if stays { Object::Null } else { self.renumber(object, out) };
            if let Some(place) = out.get_mut(&reference) {
                *place = object;
            }
        }
    }

    /// `object` with its references pointing into `out`.
    fn renumber(&mut self, object: Object, out: &mut Output) -> Object {
        match object {
            Object::Reference(id) => self.reference(id, out),
            Object::Array(items) => Object::Array(items.into_iter().map(|item| self.renumber(item, out)).collect()),
            Object::Dictionary(dictionary) => Object::Dictionary(self.renumber_all(dictionary, out)),
            Object::Stream(Stream { mut dict, raw }) => {
                // Written afresh from the bytes; in the document it may be an object of its own.
                dict.0.retain(|(key, _)| key.as_bytes() != b"Length");
                Object::Stream(Stream { dict: self.renumber_all(dict, out), raw })
            }
            plain => plain,
        }
    }

    fn renumber_all(&mut self, dictionary: Dictionary, out: &mut Output) -> Dictionary {
        Dictionary(dictionary.0.into_iter().map(|(key, value)| (key, self.renumber(value, out))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_win_ansi() {
        assert_eq!(win_ansi("Zoë · €5 — ok 你"), b"Zo\xeb \xb7 \x805 \x97 ok ?");
    }
}
