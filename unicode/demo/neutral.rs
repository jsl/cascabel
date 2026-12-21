// A minimal consumer that is not part of Cascabel. It imports the adapter under a neutral crate
// name, `unicode_core`, built from the same generated lib.rs that Cascabel builds as
// `cascabel_unicode`, and depends on nothing but Rattle's core and std. See demo/build.sh.
//
// For each input line it prints three tab-separated fields: the NFC form, the bounded
// NFKC-then-casefold key (or the refusal), and each scalar's decimal digit value ('-' for none).
use std::io::Read;
use unicode_core::{bounded, decimal_digit_value, nfc, Limits, Transform};

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let limits = Limits { max_input_bytes: 256, max_output_bytes: 256 };
    for line in input.lines() {
        let key = match bounded(Transform::NfkcThenCasefold, line, limits) {
            Ok(key) => key,
            Err(error) => format!("refused: {:?}", error),
        };
        let mut digits = String::new();
        for ch in line.chars() {
            match decimal_digit_value(ch) {
                Some(d) => digits.push((b'0' + d) as char),
                None => digits.push('-'),
            }
        }
        println!("{}\t{}\t{}", nfc(line), key, digits);
    }
}
