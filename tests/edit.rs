//! Joining documents and stamping them, on a made-up file.
use pdftext::{Document, Object, Stamp, merge};

/// One page that inherits its size, rotation and resources from the page tree, with an annotation that points back at
/// it, a bookmark and a title. It has no cross-reference table, which readers put up with.
const SAMPLE: &[u8] = b"%PDF-1.5
1 0 obj <</Type /Catalog /Pages 2 0 R /Outlines 7 0 R>> endobj
2 0 obj <</Type /Pages /Kids [3 0 R] /Count 1 /Resources 5 0 R /MediaBox [10 20 595 842] /Rotate 90>> endobj
3 0 obj <</Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [9 0 R]>> endobj
4 0 obj <</Length 39>> stream
BT /F1 12 Tf 100 600 Td (Hello) Tj ET  
endstream endobj
5 0 obj <</Font <</F1 6 0 R>>>> endobj
6 0 obj <</Type /Font /Subtype /Type1 /BaseFont /Courier>> endobj
7 0 obj <</Type /Outlines /First 8 0 R /Last 8 0 R /Count 1>> endobj
8 0 obj <</Title (A bookmark) /Parent 7 0 R /Dest [3 0 R /Fit]>> endobj
9 0 obj <</Type /Annot /Subtype /Text /Rect [0 0 9 9] /P 3 0 R /Contents (odd \\) # name) /N#20x /A#2Fb>> endobj
10 0 obj <</Title (The title)>> endobj
trailer <</Root 1 0 R /Info 10 0 R>>
";

fn sample() -> Document {
    Document::open(SAMPLE).unwrap()
}

fn words(document: &Document) -> Vec<String> {
    document.pages().iter().map(|page| page.content().text().split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

#[test]
fn merged_pages_keep_what_they_had() {
    let one = sample();
    let bytes = merge(&[&one, &one]);
    assert_eq!(bytes, merge(&[&one, &one]), "output is deterministic");
    let merged = Document::open(bytes.as_slice()).unwrap();
    assert_eq!(words(&merged), ["Hello", "Hello"]);
    let original = one.pages()[0].content();
    for page in merged.pages() {
        assert_eq!(format!("{:?}", page.content().letters), format!("{:?}", original.letters));
        assert_eq!(page.media_box(), one.pages()[0].media_box());
        assert_eq!(page.rotation(), 90);
    }
    assert!(!String::from_utf8_lossy(&bytes).contains("Outlines"));
    assert_eq!(Document::open(merge(&[])).unwrap().pages().len(), 0);
}

#[test]
fn a_stamp_goes_on_every_page_and_changes_nothing_else() {
    let joined = Document::open(merge(&[&sample(), &sample()])).unwrap();
    let stamped = Document::open(joined.stamp(&Stamp::footer("Signed by Zoë · ref ABC"))).unwrap();
    let texts = words(&stamped);
    assert_eq!(texts.len(), 2);
    for text in texts {
        assert!(text.contains("Hello") && text.contains("Signed by Zoë · ref ABC"), "{text}");
    }

    let bytes = sample().stamp(&Stamp { x: 5.0, y: 6.0, ..Stamp::footer("ref") });
    assert!(bytes.starts_with(b"%PDF-1.5"));
    let stamped = Document::open(bytes).unwrap();
    assert_eq!(stamped.info("Title").as_deref(), Some("The title"));
    let catalog = stamped.resolve(stamped.trailer().get(b"Root").unwrap());
    assert!(matches!(stamped.dict_get(catalog.as_dict().unwrap(), b"Outlines"), Object::Dictionary(_)));
    let content = stamped.pages()[0].content();
    let first = content.letters.iter().find(|l| l.text == "r").unwrap();
    assert_eq!((first.start.x, first.start.y), (15.0, 26.0), "measured from the page's own corner");
}

#[test]
fn stamping_twice_keeps_both() {
    let once = Document::open(sample().stamp(&Stamp::footer("one"))).unwrap();
    let twice = Document::open(once.stamp(&Stamp { y: 30.0, ..Stamp::footer("two") })).unwrap();
    let text = &words(&twice)[0];
    assert!(text.contains("Hello") && text.contains("one") && text.contains("two"), "{text}");
}
