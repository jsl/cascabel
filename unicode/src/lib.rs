//! Optional Unicode 15.0.0 transforms. Tables come from generate.py at build time.
//! Limit untrusted input before normalization. This API returns a separate key.
const PROPS: &str = include_str!("props.txt");
const PAIRS: &str = include_str!("pairs.txt");
const NFKD: &str = include_str!("nfkd.txt");
const FOLD: &str = include_str!("fold.txt");
const VALUES: &str = include_str!("values.txt");

fn hex(bytes: &[u8]) -> u64 {
    let mut n = 0u64;
    for &b in bytes {
        n = (n << 4)
            | if b <= b'9' {
                (b - b'0') as u64
            } else {
                (b - b'a' + 10) as u64
            };
    }
    n
}

// Last record whose fixed-width hexadecimal key is at most the query.
fn floor(table: &str, width: usize, digits: usize, key: u64) -> Option<&[u8]> {
    let bytes = table.as_bytes();
    let mut low = 0;
    let mut high = bytes.len() / width;
    while low < high {
        let mid = low + (high - low) / 2;
        let start = mid * width;
        if hex(&bytes[start..start + digits]) <= key {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == 0 {
        None
    } else {
        Some(&bytes[(low - 1) * width..low * width])
    }
}

fn props(ch: char) -> u32 {
    let row = floor(PROPS, 9, 6, ch as u64).unwrap();
    hex(&row[6..]) as u32
}

pub fn is_other(ch: char) -> bool {
    props(ch) & 256 != 0
}
/// CPython str.isspace including U+001C..U+001F outside Unicode White_Space.
pub fn is_python_whitespace(ch: char) -> bool {
    props(ch) & 512 != 0
}

fn mapping(table: &str, ch: char) -> Option<&'static str> {
    let row = floor(table, 14, 6, ch as u64)?;
    if hex(&row[..6]) != ch as u64 {
        return None;
    }
    let start = hex(&row[6..12]) as usize;
    Some(&VALUES[start..start + hex(&row[12..]) as usize])
}

fn compose(a: char, b: char) -> Option<char> {
    let x = a as u32;
    let y = b as u32;
    if (0x1100..0x1113).contains(&x) && (0x1161..0x1176).contains(&y) {
        return char::from_u32(0xac00 + ((x - 0x1100) * 21 + y - 0x1161) * 28);
    }
    if (0xac00..=0xd7a3).contains(&x) && (x - 0xac00) % 28 == 0 && (0x11a8..=0x11c2).contains(&y) {
        return char::from_u32(x + y - 0x11a7);
    }
    let key = ((x as u64) << 24) | y as u64;
    let row = floor(PAIRS, 18, 12, key)?;
    if hex(&row[..12]) != key {
        return None;
    }
    char::from_u32(hex(&row[12..]) as u32)
}

#[derive(Debug, PartialEq, Eq)]
pub struct InputTooLarge;

/// Reject by UTF-8 byte length before any decomposition or allocation.
/// The caller sets the input budget. Output can expand.
pub fn checked_nfkc(text: &str, max_bytes: usize) -> Result<String, InputTooLarge> {
    if text.len() > max_bytes {
        return Err(InputTooLarge);
    }
    Ok(nfkc(text))
}

pub fn checked_nfkc_then_casefold(text: &str, max_bytes: usize) -> Result<String, InputTooLarge> {
    let normalized = checked_nfkc(text, max_bytes)?;
    Ok(casefold(&normalized))
}

pub fn nfkc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    let mut decomposed = String::new();
    for ch in text.chars() {
        let cp = ch as u32;
        if (0xac00..=0xd7a3).contains(&cp) {
            let offset = cp - 0xac00;
            decomposed.push(char::from_u32(0x1100 + offset / 588).unwrap());
            decomposed.push(char::from_u32(0x1161 + (offset % 588) / 28).unwrap());
            if offset % 28 != 0 {
                decomposed.push(char::from_u32(0x11a7 + offset % 28).unwrap());
            }
        } else if let Some(s) = mapping(NFKD, ch) {
            decomposed.push_str(s);
        } else {
            decomposed.push(ch);
        }
    }
    // Reorder combining marks across scalar boundaries. Position breaks
    // ties so marks with equal classes retain their original order.
    let mut ordered: Vec<(u32, usize, char)> = Vec::new();
    let mut start = 0;
    for (index, ch) in decomposed.chars().enumerate() {
        let class = props(ch) & 255;
        if class == 0 {
            ordered[start..].sort_unstable_by_key(|v| (v.0, v.1));
            start = index + 1;
        }
        ordered.push((class, index, ch));
    }
    ordered[start..].sort_unstable_by_key(|v| (v.0, v.1));
    let mut result: Vec<char> = Vec::new();
    let mut starter: Option<usize> = None;
    let mut last = 0;
    for (class, _, ch) in ordered {
        if let Some(i) = starter {
            if last == 0 || last < class {
                if let Some(joined) = compose(result[i], ch) {
                    result[i] = joined;
                    continue;
                }
            }
        }
        if class == 0 {
            starter = Some(result.len());
        }
        last = class;
        result.push(ch);
    }
    result.into_iter().collect()
}

/// NFKC followed by default full case folding. No locale tailoring or
/// deletion of default-ignorable characters.
pub fn nfkc_then_casefold(text: &str) -> String {
    casefold(&nfkc(text))
}

/// Default full case folding alone, without normalization.
pub fn casefold(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if let Some(s) = mapping(FOLD, ch) {
            out.push_str(s);
        } else {
            out.push(ch);
        }
    }
    out
}
