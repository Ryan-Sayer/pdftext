# pdfglyph

Fast, pure-Rust PDF text extraction that keeps the geometry: every letter with where it sits, the
words and lines they form, and the ruling lines drawn on the page.

Built for reading tables out of generated reports (statements, invoices, bordereaux), where *where*
a figure is printed matters as much as what it says.

- **Pure Rust.** No native libraries, no `unsafe`.
- **Forgiving.** A broken cross-reference is rebuilt by scanning, as viewers do; a damaged stream
  yields what decoded before the damage.
- **Encrypted files.** RC4 (40–128 bit), AES-128 and AES-256 (revisions 2–6), with the user or the
  owner password.
- **Unlock.** `Document::save_decrypted()` writes the file back without its encryption (every string and stream decrypted, object streams unpacked, a fresh xref table); it reads back with identical text and letter positions.
- **Geometry first.** Letters carry their baseline start and end, advance width, glyph box, size and
  orientation. Words are grouped by nearest neighbour, so kerning, justified text and letters drawn
  out of order still come out as words.
- **Parallel.** `Document` is `Send + Sync`; read pages on as many threads as you like.

```rust
let bytes = std::fs::read("statement.pdf")?;
let document = pdfglyph::Document::open_with_passwords(bytes, &["secret"])?;
for page in document.pages() {
    let content = page.content();
    for line in content.lines() {
        println!("{}", line.text);
    }
    for rule in content.rules(8.0, 2.5) {
        println!("rule {:?}", rule.bbox);
    }
}
```

## What it reads

| | |
| --- | --- |
| Structure | xref tables and streams, hybrid files, incremental updates, object streams, recovery by scanning |
| Filters | Flate, LZW, ASCII85, ASCIIHex, RunLength, PNG/TIFF predictors (image codecs are left encoded) |
| Fonts | Type 1, TrueType, Type 3, Type 0/CID; encodings with differences; ToUnicode and embedded CMaps; the Core 14 metrics, and a viewer's substitution for fonts that are neither embedded nor measured |
| Content | the full text state, form XObjects, paths (for ruling lines), inline and XObject images (counted) |

Widths, encodings and CMaps place every glyph. Glyph boxes, which decide how tall a word is and so
which line it joins, are measured the way PdfPig measures them: from an embedded TrueType program's
`glyf` table (an empty glyph is as wide as its advance), from a Type 3 glyph's `d1`, from the Core 14
metrics (a glyph with no ink stands one em tall), else from the font descriptor. Outlines are never
interpreted, and no system fonts are read, so a file reads the same on every machine.

## Examples

```sh
cargo run --release --example text -- file.pdf [password…]
cargo run --release --example letters -- file.pdf [count]
cargo run --release --example unlock_check -- folder [--passwords-json file] [password…]
```

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. The Adobe
Core 14 font metrics in `data/afm` are distributed under Adobe's terms in
[`data/afm/MustRead.html`](data/afm/MustRead.html); the glyph lists in `data/glyphlist` under the
licences in their headers.
