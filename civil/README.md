# cascabel_civil

Calendar dates, times of day, instants, durations and fixed UTC offsets, with ISO 8601 and RFC 3339
text. It does no IO: it reads no clock and no system time zone.

```rust
use cascabel_civil::text::{format_date, format_rfc3339, format_rfc3339_at, parse_rfc3339};
use cascabel_civil::{CivilError, Date, Duration, Offset};

fn dates() -> Result<(), CivilError> {
    // A month after January 31 is the last day of February.
    let due = Date::new(2026, 1, 31)?.add_months(1).unwrap();
    assert!(format_date(due) == b"2026-02-28".to_vec());

    let start = parse_rfc3339(b"2026-12-28T23:30:00+01:00")?;
    let end = start.add(Duration::minutes(90))?;
    assert!(format_rfc3339(end) == b"2026-12-29T00:00:00Z".to_vec());
    assert!(format_rfc3339_at(end, Offset::east(3600)?)? == b"2026-12-29T01:00:00+01:00".to_vec());

    // No such day.
    assert!(Date::new(2026, 2, 29).is_err());
    Ok(())
}

fn main() {
    if let Err(e) = dates() {
        println!("refused: {}", e.code());
        std::process::exit(1);
    }
}
```

## What to know

- Years run from 0001 to 9999 in the Gregorian calendar, with nanoseconds and no leap seconds.
- A `Date` is always a real day, since its constructor checks it.
- `add_months` keeps the day, or takes the last day of a shorter month.
- `DateTime` is a wall-clock reading with no zone, and `Instant` is a moment. They are different types.
- Named time zones and the clock are not here. They are in Cascabel's `civil/tz` and `civil/shell`.

[USAGE.md](USAGE.md) describes all three crates.

## What is proved, and what is tested

Proved: dates and day numbers match one to one; month arithmetic and ISO weeks match their
specifications; writing a date, a time, a date-time or an RFC 3339 instant and reading it back gives the
same value; and every function, on any input its `requires` allows, ends without a panic, an overflow
or a read out of bounds.

Tested only: that the parsers refuse everything outside the grammar, and what they give for other
spellings, such as a lower-case `t` or a short fraction. The tests compare them with Python's `datetime`.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts. The contracts have not had a formal review yet.

## Part of Cascabel

`cascabel_civil` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
