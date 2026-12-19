// Must NOT compile: `Uuid`'s words are private, so code outside shed_uuid makes a `Uuid` only
// through `from_bytes`, `parse`, `nil` or `max`.
// expect: has no visible field `hi`
// errors: 1
// deps: core std shed_uuid
use shed_uuid::Uuid;

fn main() {
    let forged = Uuid { hi: 1, lo: 2 };
    let _ = forged.format();
}
