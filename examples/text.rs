//! Prints a PDF's text line by line: `cargo run --example text -- file.pdf [password…]`.
fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: text <file.pdf> [password…]");
    let passwords: Vec<String> = args.collect();
    let refs: Vec<&str> = passwords.iter().map(String::as_str).collect();
    let bytes = std::fs::read(&path).expect("read file");
    let started = std::time::Instant::now();
    let document = match pdfglyph::Document::open_with_passwords(bytes, &refs) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let mut letters = 0;
    for page in document.pages() {
        let content = page.content();
        letters += content.letters.len();
        println!(
            "--- page {} ({} letters, {} rules, {} images)",
            page.number,
            content.letters.len(),
            content.rules(8.0, 2.5).len(),
            content.images.len()
        );
        println!("{}", content.text());
    }
    eprintln!("{letters} letters in {:?}", started.elapsed());
}
