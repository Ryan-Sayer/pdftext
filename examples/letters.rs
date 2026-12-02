//! Prints the first letters of page one: `cargo run --example letters -- file.pdf [count]`.
fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("file");
    let count: usize = args.next().and_then(|c| c.parse().ok()).unwrap_or(40);
    let document = pdfglyph::Document::open(std::fs::read(path).expect("read")).expect("open");
    let pages = document.pages();
    let content = pages[0].content();
    for l in content.letters.iter().take(count) {
        println!(
            "{:?} start=({:.2},{:.2}) end=({:.2},{:.2}) w={:.2} pt={} {:?} bbox=({:.1},{:.1},{:.1},{:.1}) {}",
            l.text,
            l.start.x,
            l.start.y,
            l.end.x,
            l.end.y,
            l.width,
            l.point_size,
            l.orientation,
            l.bbox.left,
            l.bbox.bottom,
            l.bbox.right,
            l.bbox.top,
            l.font_name
        );
    }
}
