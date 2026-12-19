// A tiny program over cascabel_json, in Rattle's Rust dialect: decodes a few documents and
// prints either the re-encoded value or the error's kind and offset. It is what ../build.sh
// builds with `rattle build --unproved`, and ../check-with-rustc.sh also runs it.

use cascabel_json::{decode, encode, Json};

fn show(input: &[u8]) {
    let shown = String::from_utf8_lossy(input).to_string();
    match decode(input) {
        Ok(value) => {
            let text = encode(&value);
            println!("ok    {}  =>  {}", shown, String::from_utf8_lossy(&text));
            cascabel_json::dispose(value);
        }
        Err(e) => println!("error {}  =>  {} at byte {}", shown, e.kind.name(), e.offset),
    }
}

fn main() {
    let inputs: Vec<&[u8]> = vec![
        b" {\"name\": \"caf\\u00e9 <b>\", \"tags\": [1, 2.50, -0, 1e400], \"ok\": true} ",
        b"\"\\uD83D\\uDE00\"",
        b"[1, 2,]",
        b"{\"a\": 1, \"a\": 2}",
        b"\"\\uD800\"",
        b"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[",
        b"123 456",
    ];
    for input in inputs {
        show(input);
    }
    let _unused: Option<Json> = None;
}
