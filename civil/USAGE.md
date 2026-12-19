# cascabel_civil: usage for an agent building an app

Dates, times, instants and time zones. No floats, no system time zone, no implicit "local".
Crates: `cascabel_civil` (calendar, times, text; plain Rattle, proved), `cascabel_civil_tz`
(zones; proved lookup, tested resolution) and `cascabel_civil_shell` (the clock and the
declaration; Rust dialect, tested). Years 0001 to 9999, proleptic Gregorian, nanoseconds, no
leap seconds.

## The types (pick by meaning, the compiler keeps them apart)

| Type | Is | Make it with |
|---|---|---|
| `Date` | a calendar day, valid by construction | `Date::new(y, m, d)?`, `parse_date(b"2026-02-28")?` |
| `Time` | a time of day, 00:00 to 23:59:59.999999999 | `Time::new(h, m, s)?`, `Time::with_nanos(..)` |
| `DateTime` | a wall-clock reading, no zone (what a user types) | `DateTime::new(date, time)`, `parse_datetime(..)?` |
| `Instant` | a moment (what you store and compare) | `cascabel_civil_shell::now()?`, `parse_rfc3339(..)?`, `Instant::from_unix(s, ns)` |
| `Duration` | elapsed nanoseconds, never negative | `Duration::minutes(30)`, `later.since(earlier)` |
| `Offset` | seconds east of UTC, under a day | `Offset::east(3600)?`, `zone.offset_at(instant)` |
| `Zone` | an IANA zone from the vendored table | `decl.zone("Europe/Madrid")?`, `cascabel_civil_tz::data::EUROPE_MADRID` |

Store `Instant`s (as RFC 3339 text from `format_rfc3339`, or `unix_seconds` + `nanos`). Keep a
`DateTime` only together with the zone it was read in. Store a birthday or a due day as a `Date`.

## What you declare

One `CivilDecl`: the default zone, every other zone users may pick (`.allow(&ZONE)`), and the
`Disambiguation` for local times that clocks skip or repeat: `Reject` (refuse with a code),
`Earlier`, `Later`, or `Compatible` (earlier of a repeat, shifted forward over a gap). There is
no default policy. `describe()` renders the table a reviewer reads; `describe_json()` the same
as JSON.

## Complete example (examples/meeting.rs, built and run by check-with-rattle.sh)

```rust
//! The minimal civil-time app: declare the zones and the DST policy once, then turn what a user
//! typed into an instant and back. Built and run by civil/check-with-rattle.sh (`civil_example`).
use cascabel_civil::text::{format_rfc3339, format_rfc3339_at, parse_datetime};
use cascabel_civil::CivilError;
use cascabel_civil_shell::CivilDecl;
use cascabel_civil_tz::data::{AMERICA_GUAYAQUIL, EUROPE_MADRID};
use cascabel_civil_tz::Disambiguation;

fn run() -> Result<(), CivilError> {
    let decl = CivilDecl::new(&EUROPE_MADRID, Disambiguation::Reject).allow(&AMERICA_GUAYAQUIL);
    let zone = decl.zone("America/Guayaquil")?;              // ZoneNotAllowed / UnknownZone
    let local = parse_datetime(b"2026-03-29T09:30:00")?;     // what the user typed, in their zone
    let at = decl.instant_of(zone, local)?;                   // LocalTimeSkipped / LocalTimeAmbiguous
    let madrid = decl.default_zone();
    let shown = format_rfc3339_at(at, madrid.offset_at(at))?;
    println!("{} = {} = {}", String::from_utf8_lossy(&format_rfc3339(at)), String::from_utf8_lossy(&shown), madrid.name());
    // 02:30 on 2026-03-29 never happens in Madrid; the declared policy refuses it with a code.
    let skipped = decl.instant_of(madrid, parse_datetime(b"2026-03-29T02:30:00")?);
    println!("Madrid 02:30 on the spring change: {}", match skipped { Ok(_) => "ok", Err(e) => e.code() });
    print!("{}", decl.describe());
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        println!("error: {} ({})", e.code(), e.message());
        std::process::exit(1);
    }
}
```

## Operations

- Calendar: `d.add_days(n)`, `d.sub_days(n)` (`None` past the range), `d.add_months(n)` /
  `d.sub_months(n)` (day clamped to month end: Jan 31 + 1 month = Feb 28/29), `d.days_since(e)`,
  `d.weekday()` (`Weekday`, `name()`), `d.iso_week()` (`year`, `week`, `weekday` 1 = Monday),
  `is_leap_year(y)`, `days_in_month(y, m)`, `d.is_before(e)`.
- Instants: `i.add(dur)?`, `i.sub(dur)?`, `i.since(earlier)` (`None` if later), `i.to_utc()`,
  `i.to_offset(o)?`, `i.utc_date()`, `i.unix_seconds()`, `i.is_before(j)`.
- Zones: `zone.period_at(i)` (`offset()`, `is_dst()`, `abbreviation()`; total), `zone.to_local(i)?`,
  `zone.from_local(dt)?` returns `LocalResult::{Single(i), Ambiguous(earlier, later), Gap(before, after)}`,
  `zone.resolve(dt, policy)?`, `zone_named("Asia/Kolkata")`, `ZONE_NAMES`.
- Text: `format_date`, `format_time`, `format_datetime` (ISO 8601, `T`, no zone),
  `format_rfc3339` (UTC, `Z`, fraction only when non-zero, 9 digits), `format_rfc3339_at(i, o)?`,
  and the matching `parse_*`. Parsers take bytes, accept `t`/`z` and 1 to 9 fraction digits,
  and refuse everything else with a typed error, never a panic. `parse_rfc3339_stamp` keeps the
  local reading and the offset.

## Errors

Every failure is a `CivilError` with a stable `code()`: `civil.year_out_of_range`,
`civil.month_out_of_range`, `civil.day_out_of_range`, `civil.hour_out_of_range`,
`civil.minute_out_of_range`, `civil.second_out_of_range`, `civil.leap_second`,
`civil.fraction_out_of_range`, `civil.offset_out_of_range`, `civil.out_of_range`,
`civil.syntax` (`Syntax(byte_offset)`), `civil.unknown_zone`, `civil.zone_not_allowed`,
`civil.local_time_ambiguous`, `civil.local_time_skipped`. Show `message()` to people.

## What you can rely on

Proved: every function is total (no panic, overflow or out-of-range index); `Date::new` refuses
invalid dates; day numbers and fields are inverses; month arithmetic and ISO weeks match their
specs; format then parse returns the value (date, time, date-time, RFC 3339); zone-table lookup
matches its spec and DST policies do what they say. Tested against Python's datetime and
zoneinfo: every day of the range, parsers' refusals, rule-driven DST after the table, and
`from_local`. See PROOF-STATUS.md and status.json.
