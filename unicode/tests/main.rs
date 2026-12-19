use cascabel_unicode::{
    casefold, checked_nfkc, checked_nfkc_then_casefold, is_other, is_python_whitespace, nfkc,
    nfkc_then_casefold, InputTooLarge,
};
use std::io::{Read, Write};

fn emit(buf: &mut Vec<u8>, text: &str) {
    for value in [nfkc(text), nfkc_then_casefold(text)] {
        buf.extend_from_slice(&(value.len() as u32).to_be_bytes());
        buf.extend_from_slice(value.as_bytes());
    }
}

fn main() {
    assert_eq!(checked_nfkc("", 0).unwrap(), "");
    assert_eq!(checked_nfkc("é", 1), Err(InputTooLarge));
    assert_eq!(checked_nfkc("é", 2).unwrap(), "é");
    assert_eq!(checked_nfkc_then_casefold("ﬃ", 2), Err(InputTooLarge));
    assert_eq!(checked_nfkc_then_casefold("ﬃ", 3).unwrap(), "ffi");
    assert_eq!(
        checked_nfkc_then_casefold(&"ﷺ".repeat(65536), 32),
        Err(InputTooLarge)
    );
    for c in 28..=31 {
        assert!(is_python_whitespace(char::from_u32(c).unwrap()));
    }
    let independent = std::env::args().nth(1).as_deref() == Some("--ucd");
    let mut out = Vec::new();
    let mut stdout = std::io::stdout();
    for cp in 0..=0x10ffff {
        if let Some(ch) = char::from_u32(cp) {
            if independent {
                let folded = casefold(&ch.to_string());
                out.extend_from_slice(&(folded.len() as u32).to_be_bytes());
                out.extend_from_slice(folded.as_bytes());
            } else {
                out.push(is_other(ch) as u8 + 2 * is_python_whitespace(ch) as u8);
                emit(&mut out, &ch.to_string());
            }
            if out.len() >= 65536 {
                stdout.write_all(&out).unwrap();
                out.clear();
            }
        }
    }
    let mut cases = String::new();
    std::io::stdin().read_to_string(&mut cases).unwrap();
    for text in cases.split('\0') {
        emit(&mut out, text);
    }
    stdout.write_all(&out).unwrap();
}
