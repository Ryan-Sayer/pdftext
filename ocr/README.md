# pdftext-ocr

Read PDF pages that have no text in them, in pure Rust.

Some PDFs are just pictures: scans, or reports where the printer turned every letter into a shape on
the way out. [`pdftext`](https://crates.io/crates/pdftext) finds no text on those pages, because
there isn't any. This crate draws the page to a picture and reads it with OCR, and every word comes
back with its box in page coordinates (points, origin bottom left), the same space `pdftext` uses for
letters. So you can feed the words into the same table code you already use for normal pages.

It's its own crate because OCR needs a neural network. Recognition runs on
[ocrs](https://github.com/robertknight/ocrs), drawing on [tiny-skia](https://github.com/linebender/tiny-skia),
and JPEGs are decoded with [zune-jpeg](https://github.com/etemesi254/zune-image). Still no native
libraries and no `unsafe`.

```rust
let ocr = pdftext_ocr::Ocr::from_files("models/text-detection.onnx", "models/text-recognition.onnx")?;
let document = pdftext::Document::open(std::fs::read("scan.pdf")?)?;

for page in document.pages() {
    if pdftext_ocr::needs_ocr(&page.content()) {
        let read = ocr.read_page(&page, &pdftext_ocr::Options::default())?;
        for word in read.words() {
            println!("{} at {:?}", word.text, word.bbox);
        }
    }
}
```

## The models

They aren't bundled. Download the two files ocrs publishes and point `Ocr::from_files` at them:

```sh
curl -L -o models/text-detection.onnx https://ocrs-models.s3-accelerate.amazonaws.com/text-detection.onnx
curl -L -o models/text-recognition.onnx https://ocrs-models.s3-accelerate.amazonaws.com/text-recognition.onnx
```

Build in release mode. The models are painfully slow in debug.

## What it does

- **Draws the page** from what `pdftext` says it paints: filled and stroked paths, plain images in
  every bit depth and colour space, image masks and JPEGs. JPEG 2000, CCITT fax and JBIG2 images are
  skipped for now.
- **Works out which way up the page is.** Pages saved sideways or upside down are turned before
  they're read (or pass `Rotation::QuarterTurns` if you already know).
- **Rubs out table borders** before reading, because a ruled line cut out along with a row of
  figures confuses the recogniser.
- **Looks for words at a sensible size.** ocrs shrinks the whole page to its model's input before it
  looks for words, which loses decimal points. This searches the page a tile at a time instead, and
  reads every word from the full-size picture.
- **Reads long table rows in pieces.** A row read whole gets squashed and its figures run together,
  so rows are split at column gaps and joined back up afterwards.

## How good is it

On printed statements drawn at about 280 dpi it reads every total, and nearly every line, right, at
two to three seconds a page on a desktop. It still sometimes doubles or drops a digit, so check the
figures against a total before you trust them.

## Try it

```sh
cargo run --release -p pdftext-ocr --example read -- scan.pdf [models dir] [save pictures as]
```

## Licence

MIT or Apache-2.0, whichever you prefer.
