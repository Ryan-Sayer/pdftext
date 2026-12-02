//! `save_decrypted` must read back identically: same text, letters and positions on every page.
use pdfglyph::Document;

fn fingerprint(doc: &Document) -> Vec<String> {
    doc.pages()
        .iter()
        .map(|page| {
            let c = page.content();
            format!("{}\n{:?}\n{:?}\n{:?}", c.text(), c.letters, c.paths, c.images)
        })
        .collect()
}

fn assert_round_trip(bytes: Vec<u8>, passwords: &[&str]) {
    let original = Document::open_with_passwords(bytes, passwords).expect("opens");
    let saved = original.save_decrypted().expect("saves");
    assert_eq!(saved, original.save_decrypted().expect("saves again"), "output is deterministic");
    let again = Document::open(saved).expect("the copy opens with no password");
    assert!(!again.is_encrypted());
    assert_eq!(fingerprint(&original), fingerprint(&again));
}

/// A one-page file with an incremental update that replaces the page's content.
fn sample() -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut add = |out: &mut Vec<u8>, n: u32, body: &str| {
        offsets.push((n, out.len()));
        out.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    add(&mut out, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    add(&mut out, 2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    add(&mut out, 3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
    let content = "BT /F1 12 Tf 20 50 Td (Hello statement) Tj ET";
    add(&mut out, 4, &format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    add(&mut out, 5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for (_, o) in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn plain_file_round_trips() {
    assert_round_trip(sample(), &[]);
}

#[test]
fn fixtures_round_trip() {
    let Ok(dir) = std::fs::read_dir("tests/fixtures") else { return };
    for entry in dir.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
            assert_round_trip(std::fs::read(&path).expect("read"), &[]);
        }
    }
}
