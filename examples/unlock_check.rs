//! Proves `Document::save_decrypted` over a folder:
//! `cargo run --release --example unlock_check -- <dir> [--passwords-json file] [password…]`.
//!
//! Every PDF is opened (with the passwords), saved decrypted, opened again with no password, and the
//! two compared page by page: text, every letter and its position, paths and images. Prints counts.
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

/// The string values of a flat JSON object, in order. Enough for a name -> password file.
fn json_values(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars();
    let mut strings = Vec::new();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        s.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('?'));
                    }
                    Some(other) => s.push(other),
                    None => break,
                },
                other => s.push(other),
            }
        }
        strings.push(s);
    }
    // Strings alternate key, value.
    for (i, s) in strings.into_iter().enumerate() {
        if i % 2 == 1 {
            out.push(s);
        }
    }
    out
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: unlock_check <dir> [--passwords-json file] [password…]");
    let mut passwords: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
        if a == "--passwords-json" {
            let file = args.next().expect("a file after --passwords-json");
            let text = std::fs::read_to_string(&file).expect("read the passwords file");
            passwords.extend(json_values(text.trim_start_matches('\u{feff}')));
        } else {
            passwords.push(a);
        }
    }
    let refs: Vec<&str> = passwords.iter().map(String::as_str).collect();

    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("read the folder")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
        .collect();
    files.sort();

    let (mut opened, mut identical, mut differed, mut failed, mut encrypted) = (0, 0, 0, 0, 0);
    for path in &files {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let bytes = std::fs::read(path).expect("read file");
        let original = match Document::open_with_passwords(bytes, &refs) {
            Ok(d) => d,
            Err(e) => {
                failed += 1;
                println!("FAILED   {name}: open: {e}");
                continue;
            }
        };
        opened += 1;
        if original.is_encrypted() {
            encrypted += 1;
        }
        let saved = match original.save_decrypted() {
            Ok(b) => b,
            Err(e) => {
                failed += 1;
                println!("FAILED   {name}: save: {e}");
                continue;
            }
        };
        let again = match Document::open(saved.clone()) {
            Ok(d) => d,
            Err(e) => {
                failed += 1;
                println!("FAILED   {name}: reopen: {e}");
                continue;
            }
        };
        let deterministic = original.save_decrypted().is_ok_and(|b| b == saved);
        let (a, b) = (fingerprint(&original), fingerprint(&again));
        if again.is_encrypted() || !deterministic || a != b {
            differed += 1;
            println!(
                "DIFFERED {name}: encrypted-after={} deterministic={deterministic} pages {} vs {}",
                again.is_encrypted(),
                a.len(),
                b.len()
            );
        } else {
            identical += 1;
            println!(
                "ok       {name}: {} pages, {} -> {} bytes{}",
                a.len(),
                std::fs::metadata(path).map_or(0, |m| m.len()),
                saved.len(),
                if original.is_encrypted() { " (was encrypted)" } else { "" }
            );
        }
    }
    println!(
        "{} pdfs: opened {opened} ({encrypted} encrypted), round-tripped identical {identical}, differed {differed}, failed {failed}",
        files.len()
    );
}
