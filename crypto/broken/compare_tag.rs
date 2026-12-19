// Must NOT compile: a MAC tag has no `==`. The only comparisons are `HmacKey::verify` and
// `Tag::ct_eq`, which take the same time whatever the bytes (check-with-rattle.sh greps the error).
// expect: `Tag` doesn't implement `LoosePartialEq<Tag>`
// errors: 1
use cascabel_crypto::{HmacKey, Tag};

fn same(a: &Tag, b: &Tag) -> bool {
    a == b
}

fn main() {
    let key = HmacKey::new(b"0123456789abcdef0123").ok().unwrap();
    let t1 = key.sign(b"a");
    let t2 = key.sign(b"a");
    println!("{}", same(&t1, &t2));
}
