//! Reads every page of a PDF that has no text of its own with OCR, and prints what it says.
//!
//! `cargo run --release -p pdftext-ocr --example read -- <file.pdf> [models dir] [picture.pgm]`

use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("a PDF file");
    let models = args.next().unwrap_or_else(|| "models".into());
    let picture_out = args.next();

    let started = Instant::now();
    let ocr =
        pdftext_ocr::Ocr::from_files(format!("{models}/text-detection.onnx"), format!("{models}/text-recognition.onnx")).expect("models");
    eprintln!("models loaded in {:?}", started.elapsed());

    let document = pdftext::Document::open(std::fs::read(&file).expect("file")).expect("a PDF");
    for page in document.pages() {
        let content = page.content();
        if !pdftext_ocr::needs_ocr(&content) {
            println!("--- page {}: has text, OCR not needed", page.number);
            continue;
        }
        let started = Instant::now();
        let long_edge: u32 = std::env::var("LONG_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(3300);
        let picture = pdftext_ocr::render(&page, long_edge);
        let rendered = started.elapsed();
        if let Some(path) = &picture_out {
            let mut pgm = format!("P5\n{} {}\n255\n", picture.width, picture.height).into_bytes();
            pgm.extend_from_slice(&picture.pixels);
            std::fs::write(format!("{path}.{}.pgm", page.number), pgm).expect("write picture");
        }
        let read = ocr.read_picture(&picture, pdftext_ocr::Rotation::Auto).expect("OCR");
        println!(
            "--- page {}: {} lines, turned {} quarter(s), drawn in {:?}, read in {:?}",
            page.number,
            read.lines.len(),
            read.quarter_turns,
            rendered,
            started.elapsed() - rendered
        );
        if std::env::var_os("SHOW_WORDS").is_some() {
            for line in &read.lines {
                let words: Vec<String> = line
                    .words
                    .iter()
                    .map(|w| format!("{} [{:.0}-{:.0} x {:.0}-{:.0}]", w.text, w.bbox.left, w.bbox.right, w.bbox.bottom, w.bbox.top))
                    .collect();
                println!("{}", words.join("  "));
            }
        } else {
            println!("{}", read.text());
        }
    }
}
