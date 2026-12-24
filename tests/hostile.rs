//! Damaged and hostile files, all made up here: reading one must end, quickly, without a panic.
use std::fmt::Write as _;

use pdftext::{Document, ObjectId};

/// A file with these bodies as objects 1, 2, 3… and extra trailer entries. No cross-reference table: it is rebuilt.
fn file(bodies: &[&str]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.5\n");
    for (i, body) in bodies.iter().enumerate() {
        write!(out, "{} 0 obj\n{body}\nendobj\n", i + 1).unwrap();
    }
    out.push_str("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
    out.into_bytes()
}

fn read_everything(bytes: Vec<u8>) -> String {
    let Ok(doc) = Document::open(bytes) else { return String::new() };
    let text: Vec<String> = doc.pages().iter().map(|page| page.content().text()).collect();
    for page in doc.pages() {
        page.marks();
    }
    let _ = doc.save_decrypted();
    text.join("\n").split_whitespace().collect::<Vec<_>>().join(" ")
}

const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";
const PAGES: &str = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";

#[test]
fn streams_naming_each_other_as_their_length() {
    let bytes = file(&[
        CATALOG,
        PAGES,
        "<< /Type /Page /Contents 4 0 R >>",
        "<< /Length 5 0 R >>\nstream\nBT ET\nendstream",
        "<< /Length 4 0 R >>\nstream\nBT ET\nendstream",
    ]);
    read_everything(bytes);
}

#[test]
fn an_object_stream_that_needs_itself() {
    // Objects 10 and 11 are inside stream 4, whose own filter is object 10.
    let bytes = file(&[
        CATALOG,
        PAGES,
        "<< /Type /Page /Contents 11 0 R >>",
        "<< /Type /ObjStm /N 9223372036854775807 /First 10 /Filter 10 0 R /Length 11 0 R >>\nstream\n10 0 11 5 /Foo 12345\nendstream",
    ]);
    read_everything(bytes);
}

#[test]
fn a_page_tree_that_goes_round_or_very_deep() {
    let shared = file(&[CATALOG, "<< /Type /Pages /Kids 3 0 R >>", "[ << /Kids 3 0 R >> << /Kids 3 0 R >> ]"]);
    assert_eq!(Document::open(shared).unwrap().pages().len(), 0);

    let mut bodies = vec![CATALOG.to_string()];
    for n in 2..20_000 {
        bodies.push(format!("<< /Type /Pages /Kids [{} 0 R] >>", n + 1));
    }
    bodies.push("<< /Type /Page >>".to_string());
    let deep = file(&bodies.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(Document::open(deep).unwrap().pages().len(), 1);
}

#[test]
fn forms_that_draw_forms_stop() {
    let draw = "/F Do ".repeat(40);
    let mut bodies = vec![CATALOG.to_string(), PAGES.to_string()];
    bodies.push("<< /Type /Page /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>".to_string());
    bodies.push(format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()));
    bodies.push(format!("<< /Subtype /Form /Length {} >>\nstream\n{draw}\nendstream", draw.len()));
    let bytes = file(&bodies.iter().map(String::as_str).collect::<Vec<_>>());
    Document::open(bytes).unwrap().pages()[0].content();
}

#[test]
fn millions_of_stray_brackets() {
    let content = ")".repeat(3_000_000) + " BT /F1 12 Tf 20 50 Td (Still here) Tj ET";
    let bodies = [
        CATALOG.to_string(),
        PAGES.to_string(),
        "<< /Type /Page /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    assert_eq!(read_everything(file(&bodies.iter().map(String::as_str).collect::<Vec<_>>())), "Still here");
}

#[test]
fn widths_over_every_number_there_is() {
    let ranges = "-9223372036854775807 9223372036854775807 5 ".to_string() + &"0 65535 500 ".repeat(20_000);
    let bodies = [
        CATALOG.to_string(),
        PAGES.to_string(),
        "<< /Type /Page /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        "<< /Length 32 >>\nstream\nBT /F1 12 Tf <00410042> Tj ET    \nendstream".to_string(),
        "<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_string(),
        format!("<< /Type /Font /Subtype /CIDFontType2 /W [{ranges}] >>"),
    ];
    read_everything(file(&bodies.iter().map(String::as_str).collect::<Vec<_>>()));
}

#[test]
fn offsets_past_the_end() {
    for trailer in ["/XRefStm 99999999", "/XRefStm -5", "/Prev 99999999", "/Prev -1"] {
        let mut bytes = file(&[CATALOG, PAGES, "<< /Type /Page >>"]);
        let at = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Root 1 0 R {trailer} >>\nstartxref\n{at}\n%%EOF").as_bytes(),
        );
        read_everything(bytes);
    }
    // Ends in the middle of a dictionary, on a stray bracket.
    read_everything(b"%PDF-1.4\n1 0 obj << )".to_vec());
}

/// Every cut and many single-byte changes of a small file.
#[test]
fn cut_and_scribbled_on() {
    let whole = file(&[
        CATALOG,
        PAGES,
        "<< /Type /Page /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        "<< /Length 45 >>\nstream\nq BT /F1 12 Tf 20 50 Td [(He) -20 (llo)] TJ ET Q\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 32 /Widths [250 300] >>",
    ]);
    for end in 0..whole.len() {
        read_everything(whole[..end].to_vec());
    }
    for at in 0..whole.len() {
        // Three of these for each place, taking turns.
        for byte in [b'0', b'9', b'<', b'>', b'(', b'[', b'/', b'-', 0xFF].into_iter().skip(at % 3).step_by(3) {
            let mut changed = whole.clone();
            changed[at] = byte;
            read_everything(changed);
        }
    }
    assert!(Document::open(whole).unwrap().get(ObjectId::new(5, 0)).as_dict().is_some());
}
