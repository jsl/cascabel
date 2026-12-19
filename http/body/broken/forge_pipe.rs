// Must NOT compile: `Pipe`'s fields are private, so no code outside cascabel_http_body can make a
// pipe that has received past its declared length or holds more than its capacity.
// expect: has no visible field
// errors: 1
// deps: core std cascabel_http_body
use cascabel_http_body::Pipe;

fn main() {
    let forged = Pipe { declared: 10, limit: 10, capacity: 1, received: 50, consumed: 0 };
    let _ = forged.credit();
}
