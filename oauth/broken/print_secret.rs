// Must NOT compile: a `ClientSecret` cannot be printed (no `Display`, no `Debug`), so it cannot
// reach a log line or a page.
// expect: `ClientSecret` doesn't implement `Display`
// errors: 1
// deps: core std cascabel_oauth
use cascabel_oauth::ClientSecret;

fn main() {
    let secret = match ClientSecret::new(b"from-a-setting") { Ok(s) => s, Err(_) => return };
    println!("{}", secret);
}
