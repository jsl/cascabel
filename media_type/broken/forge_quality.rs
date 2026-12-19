// Must NOT compile: `Quality`'s field is private, so nothing outside the crate can forge q > 1000.
// expect: `Quality` has no visible field `thousandths`
// errors: 1
// deps: core std shed_media_type
use shed_media_type::Quality;

fn main() {
    let _q = Quality { thousandths: 1001 };
}
