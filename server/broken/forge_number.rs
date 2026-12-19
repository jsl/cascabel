// Must NOT compile: a Number is made only by Number::parse (or the integer constructors),
// so text that is not RFC 8259 number text ("1.", "NaN") cannot reach a response.
// expect: has no visible field `text`
// errors: 1
use cascabel::json::Number;
use cascabel::Json;

fn main() {
    let _ = Json::Number(Number { text: b"NaN".to_vec() });
}
