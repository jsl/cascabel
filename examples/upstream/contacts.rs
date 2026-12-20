// Import a small UTF-8 contact sheet. Preserve text exactly, including formula-like cells.
pub fn contacts(input: &[u8]) -> Option<Vec<Vec<Vec<u8>>>> {
    if input.len() > 65536 || std::str::from_utf8(input).is_err() {
        return None;
    }
    let text = input.strip_prefix(b"\xef\xbb\xbf").unwrap_or(input);
    let rows = coilcsv::read(text, b',')?;
    let header = rows.first()?;
    if header.len() != 2 || header[0] != b"name" || header[1] != b"note" {
        return None;
    }
    if rows.iter().any(|row| row.len() != 2) {
        return None;
    }
    Some(rows)
}
