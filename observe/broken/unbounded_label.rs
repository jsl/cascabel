// Must NOT compile: a metric's labels are its declared enum; a request path (run-time text)
// cannot become a label, so the number of series cannot grow with traffic.
// expect: expected `Route`, found `String`
// errors: 1
use cascabel_observe_shell::*;

#[derive(Clone, Copy)]
enum Route {
    Home,
    Card,
}

impl Label for Route {
    fn key() -> &'static str { "route" }
    fn count() -> usize { 2 }
    fn index(self) -> usize { self as usize }
    fn name(index: usize) -> &'static str { ["home", "card"][index] }
}

fn main() {
    let mut requests = Counter::<Route>::declare("requests_total", "Requests by route").ok().unwrap();
    let path = String::from("/cards/12345?token=abc");
    requests.inc(path);
}
