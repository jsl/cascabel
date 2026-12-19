// Must NOT compile: Json::decimal answers Option<Json>; text that might not be a number
// cannot be put into a document without deciding what to do when it is not.
// expect: expected `Json`, found `Option<Json>`
// errors: 1
use cascabel::Json;

fn main() {
    let _ = Json::object().field("hours", Json::decimal("24.0"));
}
