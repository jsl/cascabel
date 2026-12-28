# shed_media_type

Reads the `Content-Type` and `Accept` headers of HTTP (RFC 9110), and selects which of your
representations to send. It does no IO.

```rust
use shed_media_type::{select_header, Choice, Error, MediaType, Selection};

fn negotiate(accept: Option<&[u8]>) -> Result<Selection, Error> {
    let offers = vec![MediaType::parse(b"text/html")?, MediaType::parse(b"application/json")?];
    select_header(accept, &offers)
}

fn main() {
    // q=0 excludes JSON, although */* would take it.
    match negotiate(Some(b"application/json;q=0, */*;q=0.5")) {
        Ok(Selection::Selected(Choice { index, quality })) => {
            assert!(index == 0 && quality.thousandths() == 500);
        }
        Ok(Selection::NotAcceptable) => println!("406 Not Acceptable"),
        Ok(Selection::NoOffers) => println!("nothing to offer"),
        Err(e) => println!("400 Bad Request ({})", e.code()),
    }
}
```

## What to know

- With no `Accept` header, `select_header` takes your first offer.
- The most specific range decides, so `q=0` for a type excludes it even beside `*/*`.
- A header may have 4096 bytes and 64 ranges, and you may offer 64 types.
- It reads a strict subset. `Content-Type` may carry `charset` and `boundary`, and `Accept` only `q`; any
  other parameter is an error, not ignored.
- It does not check a multipart boundary by the rules of RFC 2046.

[USAGE.md](USAGE.md) has every rule and refusal.

## What is proved, and what is tested

Proved: `select` never takes an excluded type, and no offer has a higher quality than the one it takes;
quality values are read as `specs/Lib.antt` defines them, written from RFC 9110; the
limits hold; and every function, on any input its `requires` allows, ends without a panic, an overflow or a
read out of bounds.

Tested only: which headers the parsers accept and refuse, and which offer wins a tie. The tests compare with
a separate implementation in Python.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts. The contracts have not had a formal review yet.

## Part of Cascabel

`shed_media_type` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
