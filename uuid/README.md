# shed_uuid

UUIDs as values of 16 bytes: read from text, written, compared and inspected. It does no IO and makes no
new UUIDs: for those, bring your own random bytes.

```rust
use shed_uuid::{Error, Uuid};

fn read() -> Result<(), Error> {
    // Either case is read; lower case is written.
    let id = Uuid::parse(b"6BA7B810-9DAD-11D1-80B4-00C04FD430C8")?;
    assert!(id.format() == b"6ba7b810-9dad-11d1-80b4-00c04fd430c8".to_vec());

    // The 16 bytes, in and out. For a new UUID, bring your own random bytes.
    let raw: [u8; 16] = id.as_bytes();
    assert!(Uuid::from_bytes(raw).equals(&id));
    assert!(id.version() == 1 && !id.is_nil());
    Ok(())
}

fn main() {
    if let Err(e) = read() {
        println!("refused: {}", e.code());
        std::process::exit(1);
    }
    // Braces, a urn: prefix and the form without dashes are refused, with a stable code.
    match Uuid::parse(b"{6ba7b810-9dad-11d1-80b4-00c04fd430c8}") {
        Err(e) => assert!(e.code() == "uuid.bad_length"),
        Ok(_) => unreachable!(),
    }
}
```

## What to know

- `parse` takes exactly the form with dashes, 36 bytes, in either case. `format` writes lower case.
- A refusal is `uuid.bad_length`, `uuid.bad_dash` or `uuid.bad_hex_digit`.
- The nil and max UUIDs are ordinary values. Check `is_nil` or `is_max` if you must refuse them.
- `version` and `variant` read the bits, and do not judge them.

[USAGE.md](USAGE.md) has more.

## What is proved, and what is tested

Proved: single hexadecimal digits are read and written right; `compare` matches its specification; text of
another length than 36 is refused; `format` gives 36 bytes; and every function, on any input its
`requires` allows, ends without a panic, an overflow or a read out of bounds.

Tested only: that `parse` accepts exactly the form above, that reading what `format` wrote gives the same
UUID, and that bytes survive the way in and out. The tests compare with Python's `uuid`.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts. The contracts have not had a formal review yet.

## Part of Cascabel

`shed_uuid` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
