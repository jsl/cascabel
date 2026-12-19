// Must NOT compile: a formatter that returns markup. `format_value` returns text (a `String`),
// which the table writes with `Html::text`; there is no way to hand it an `Html` to splice in.
// expect: expected `Html`, found `String`
// deps: core std cascabel_core cascabel_lists db_schema
fn main() {
    let f = cascabel_lists::Format::Fixed { scale: 2 };
    let shown: cascabel_core::Html = cascabel_lists::format_value(&f, &db_schema::Value::Int(5));
    let _ = shown;
}
