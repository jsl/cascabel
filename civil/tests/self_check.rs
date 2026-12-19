//! Self-check of cascabel_civil, cascabel_civil_tz and cascabel_civil_shell (Rust dialect; run by
//! civil/check-with-rattle.sh as `civil_check`).
//!
//!   civil_check [REFERENCE_FILE]
//!
//! What the proofs leave open is checked here: every day of the range round-trips through its
//! fields and its text; the calendar, month arithmetic and ISO weeks agree with Python's datetime;
//! zone lookup and local-time resolution agree with Python's zoneinfo (an independent
//! implementation over the same compiled tzdata); RFC 3339 texts from Python parse to the instant
//! Python computes; refusals carry the right error code; the declaration renders and its JSON
//! decodes. The reference file is written by tests/reference.py.

use cascabel_civil::text::{
    date_round_trips, datetime_round_trips, format_date, format_datetime, format_rfc3339, format_rfc3339_at,
    format_time, parse_date, parse_datetime, parse_rfc3339, parse_rfc3339_stamp, parse_time, rfc3339_round_trips,
    time_round_trips,
};
use cascabel_civil::{CivilError, Date, DateTime, Duration, Instant, Offset, Time};
use cascabel_civil_tz::data::{AMERICA_GUAYAQUIL, AMERICA_NEW_YORK, AUSTRALIA_SYDNEY, EUROPE_MADRID, UTC};
use cascabel_civil_tz::{zone_named, Disambiguation, LocalResult, ZONE_NAMES};
use cascabel_civil_shell::{local_kind, CivilDecl};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            if self.failed <= 40 {
                println!("FAIL {}", what);
            }
        }
    }
}

fn code<T>(r: Result<T, CivilError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn s(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap_or_default()
}

fn num(t: &str) -> i64 {
    t.parse::<i64>().unwrap_or(i64::MIN)
}

fn local(y: u32, mo: u32, d: u32, h: u32, mi: u32, se: u32) -> Option<DateTime> {
    let date = Date::new(y, mo, d).ok()?;
    let time = Time::new(h, mi, se).ok()?;
    Some(DateTime::new(date, time))
}

fn unix(i: Instant) -> i64 {
    i.unix_seconds()
}

fn exhaustive(c: &mut Checks) {
    // Every day of 0001-01-01..9999-12-31: fields, constructor, weekday, text, round trip.
    let mut prev_weekday = 6u32;
    let mut failures = 0u64;
    let mut n: u32 = 0;
    while n <= 3652058 {
        let d = match Date::from_day_number(n) {
            Some(d) => d,
            None => {
                failures += 1;
                n += 1;
                continue;
            }
        };
        let f = d.ymd();
        let back = Date::new(f.year, f.month, f.day).ok().map(|b| b.day_number());
        let w = d.weekday_index();
        let text = format_date(d);
        let parsed = parse_date(&text).ok().map(|p| p.day_number());
        if back != Some(n) || w != (prev_weekday + 1) % 7 || parsed != Some(n) || !date_round_trips(d) || text.len() != 10 {
            failures += 1;
        }
        prev_weekday = w;
        n += 1;
    }
    c.check(failures == 0, "every day 0001-01-01..9999-12-31 round-trips (fields, text, weekday)");
    c.check(Date::from_day_number(3652059).is_none(), "day 3652059 (10000-01-01) is refused");
    // Every second of one day, and a sweep of times with fractions.
    let mut bad = 0u64;
    let mut sec: u64 = 0;
    while sec < 86400 {
        for nanos in [0u64, 1, 999999999, 500000000, sec * 7919 % 1000000000] {
            let t = match Time::from_nanos_of_day(sec * 1000000000 + nanos) {
                Some(t) => t,
                None => {
                    bad += 1;
                    continue;
                }
            };
            let ok = time_round_trips(t)
                && parse_time(&format_time(t)).ok().map(|u| u.nanos_of_day()) == Some(t.nanos_of_day());
            if !ok {
                bad += 1;
            }
        }
        sec += 1;
    }
    c.check(bad == 0, "every second of the day, with five fractions each, round-trips as text");
}

fn refusals(c: &mut Checks) {
    let cases: [(&str, &str); 24] = [
        ("2023-02-29", "civil.day_out_of_range"),
        ("2024-02-30", "civil.day_out_of_range"),
        ("2024-13-01", "civil.month_out_of_range"),
        ("2024-00-10", "civil.month_out_of_range"),
        ("0000-01-01", "civil.year_out_of_range"),
        ("2024-04-31", "civil.day_out_of_range"),
        ("2024-1-01", "civil.syntax"),
        ("2024/01/01", "civil.syntax"),
        ("20240101", "civil.syntax"),
        ("2024-01-01 ", "civil.syntax"),
        ("+2024-01-01", "civil.syntax"),
        ("", "civil.syntax"),
        ("2024-01-0a", "civil.syntax"),
        ("1900-02-29", "civil.day_out_of_range"),
        ("2000-02-29", "ok"),
        ("9999-12-31", "ok"),
        ("0001-01-01", "ok"),
        ("2024-02-29", "ok"),
        ("２０２４-01-01", "civil.syntax"),
        ("2024-01-01\n", "civil.syntax"),
        ("2024-001", "civil.syntax"),
        ("2024-W01-1", "civil.syntax"),
        ("10000-01-01", "civil.syntax"),
        ("-001-01-01", "civil.syntax"),
    ];
    for (text, want) in cases {
        let got = code(parse_date(text.as_bytes()));
        c.check(got == want, &format!("parse_date({:?}) = {} (want {})", text, got, want));
    }
    let times: [(&str, &str); 14] = [
        ("23:59:60", "civil.leap_second"),
        ("24:00:00", "civil.hour_out_of_range"),
        ("12:60:00", "civil.minute_out_of_range"),
        ("12:00:61", "civil.second_out_of_range"),
        ("12:00:00.1234567890", "civil.fraction_out_of_range"),
        ("12:00:00.", "civil.syntax"),
        ("12:00:00,5", "civil.syntax"),
        ("12:00", "civil.syntax"),
        ("1:00:00", "civil.syntax"),
        ("12:00:00.5", "ok"),
        ("00:00:00", "ok"),
        ("23:59:59.999999999", "ok"),
        ("12:00:00.12a", "civil.syntax"),
        ("12:00:00Z", "civil.syntax"),
    ];
    for (text, want) in times {
        let got = code(parse_time(text.as_bytes()));
        c.check(got == want, &format!("parse_time({:?}) = {} (want {})", text, got, want));
    }
    let stamps: [(&str, &str); 16] = [
        ("2024-03-10T02:30:00Z", "ok"),
        ("2024-03-10t02:30:00z", "ok"),
        ("2024-03-10T02:30:00+24:00", "civil.offset_out_of_range"),
        ("2024-03-10T02:30:00+05:60", "civil.offset_out_of_range"),
        ("2024-03-10T02:30:00", "civil.syntax"),
        ("2024-03-10T02:30:00+0500", "civil.syntax"),
        ("2024-03-10 02:30:00Z", "civil.syntax"),
        ("2024-03-10T02:30:60Z", "civil.leap_second"),
        ("2024-03-10T02:30:00.1234567891Z", "civil.fraction_out_of_range"),
        ("2024-03-10T02:30:00.1234Z", "ok"),
        ("2024-03-10T02:30:00.1234+05:00", "ok"),
        ("0001-01-01T00:00:00+00:01", "civil.out_of_range"),
        ("9999-12-31T23:59:59-00:01", "civil.out_of_range"),
        ("0001-01-01T00:00:00-00:01", "ok"),
        ("2024-03-10T02:30:00.5-05:00", "ok"),
        ("2024-03-10T02:30:00Zjunk", "civil.syntax"),
    ];
    for (text, want) in stamps {
        let got = code(parse_rfc3339(text.as_bytes()));
        c.check(got == want, &format!("parse_rfc3339({:?}) = {} (want {})", text, got, want));
    }
    c.check(code(parse_datetime(b"2024-03-10T02:30:00Z")) == "civil.syntax", "a local date-time has no offset");
    c.check(code(parse_datetime(b"2024-03-10T02:30:00.25")) == "ok", "a local date-time with a fraction");
    c.check(code(Offset::east(86400)) == "civil.offset_out_of_range", "offset of a day refused");
    let codes = [
        CivilError::YearOutOfRange, CivilError::MonthOutOfRange, CivilError::DayOutOfRange, CivilError::HourOutOfRange,
        CivilError::MinuteOutOfRange, CivilError::SecondOutOfRange, CivilError::LeapSecond, CivilError::FractionOutOfRange,
        CivilError::OffsetOutOfRange, CivilError::OutOfRange, CivilError::Syntax(0), CivilError::UnknownZone,
        CivilError::ZoneNotAllowed, CivilError::LocalTimeAmbiguous, CivilError::LocalTimeSkipped,
    ];
    let mut seen: Vec<&str> = Vec::new();
    for e in codes {
        c.check(e.code().starts_with("civil.") && !seen.contains(&e.code()) && !e.message().is_empty(), "error codes are distinct and stable");
        seen.push(e.code());
    }
}

fn arithmetic(c: &mut Checks) {
    let jan31 = Date::new(2024, 1, 31).ok().unwrap();
    let feb = jan31.add_months(1).map(|d| (d.year(), d.month(), d.day()));
    c.check(feb == Some((2024, 2, 29)), "2024-01-31 + 1 month = 2024-02-29");
    let mar = jan31.add_months(1).and_then(|d| d.add_months(1)).map(|d| d.day());
    c.check(mar == Some(29), "clamping is not undone by a second month");
    c.check(Date::max().add_days(1).is_none(), "9999-12-31 + 1 day is None");
    c.check(Date::min().sub_months(1).is_none(), "0001-01-01 - 1 month is None");
    let i = Instant::from_unix(1700000000, 5).unwrap();
    let later = i.add(Duration::hours(25)).ok().unwrap();
    c.check(later.since(i).map(|d| d.as_nanos()) == Some(90000000000000), "instant + 25 h, since = 25 h");
    c.check(i.since(later).is_none(), "since() of a later instant is None");
    c.check(code(Instant::max().add(Duration::nanoseconds(1))) == "civil.out_of_range", "past the last instant");
    c.check(unix(Instant::from_unix(0, 0).unwrap()) == 0, "Unix epoch");
    c.check(s(&format_rfc3339(Instant::from_unix(0, 0).unwrap())) == "1970-01-01T00:00:00Z", "epoch text");
    let madrid_off = Offset::east(7200).ok().unwrap();
    let at = format_rfc3339_at(Instant::from_unix(1719835200, 0).unwrap(), madrid_off).ok().map(|v| s(&v));
    c.check(at.as_deref() == Some("2024-07-01T14:00:00+02:00"), "format at +02:00");
    let odd = format_rfc3339_at(Instant::from_unix(0, 0).unwrap(), Offset::west(17762).ok().unwrap());
    c.check(code(odd) == "civil.offset_out_of_range", "RFC 3339 cannot write an offset with seconds");
    let st = parse_rfc3339_stamp(b"2024-07-01T14:00:00.5+02:00").ok().unwrap();
    c.check(st.offset.seconds_east() == 7200 && st.local.time().nanos() == 500000000, "stamp keeps local reading and offset");
    let dt = DateTime::new(Date::new(2024, 7, 1).ok().unwrap(), Time::new(14, 0, 0).ok().unwrap());
    c.check(s(&format_datetime(dt)) == "2024-07-01T14:00:00" && datetime_round_trips(dt), "local date-time text");
}

fn zones(c: &mut Checks) {
    // Spot checks with known answers.
    let ny = &AMERICA_NEW_YORK;
    let spring = local(2024, 3, 10, 2, 30, 0).unwrap();
    let fall = local(2024, 11, 3, 1, 30, 0).unwrap();
    let r = ny.from_local(spring).ok().unwrap();
    c.check(local_kind(&r) == "skipped", "New York 2024-03-10 02:30 is skipped");
    if let LocalResult::Gap(a, b) = r {
        c.check(unix(a) == 1710052200 && unix(b) == 1710055800, "gap readings: 01:30 EST and 03:30 EDT");
    }
    let r = ny.from_local(fall).ok().unwrap();
    c.check(local_kind(&r) == "ambiguous", "New York 2024-11-03 01:30 is ambiguous");
    c.check(code(ny.resolve(fall, Disambiguation::Reject)) == "civil.local_time_ambiguous", "Reject refuses the repeat");
    c.check(code(ny.resolve(spring, Disambiguation::Reject)) == "civil.local_time_skipped", "Reject refuses the gap");
    c.check(ny.resolve(fall, Disambiguation::Earlier).ok().map(unix) == Some(1730611800), "Earlier: 01:30 EDT");
    c.check(ny.resolve(fall, Disambiguation::Later).ok().map(unix) == Some(1730615400), "Later: 01:30 EST");
    c.check(ny.resolve(spring, Disambiguation::Compatible).ok().map(unix) == Some(1710055800), "Compatible shifts forward");
    let syd = AUSTRALIA_SYDNEY.period_at(Instant::from_unix(1704067200, 0).unwrap());
    c.check(syd.offset().seconds_east() == 39600 && syd.is_dst() && syd.abbreviation() == "AEDT", "Sydney in January is AEDT");
    let far = Instant::from_unix(253402300799, 0).unwrap();
    c.check(EUROPE_MADRID.period_at(far).abbreviation() == "CET", "Madrid on 9999-12-31 (rule, far future)");
    c.check(UTC.offset_at(far).seconds_east() == 0 && AMERICA_GUAYAQUIL.offset_at(far).seconds_east() == -18000, "fixed zones");
    c.check(zone_named("Europe/Madrid").map(|z| z.name()) == Some("Europe/Madrid") && zone_named("Mars/Olympus").is_none(), "zone_named");
    c.check(ZONE_NAMES.len() == 14, "14 zones vendored");
    // Every lookup is total: extreme instants in every zone.
    for name in ZONE_NAMES {
        let z = zone_named(name).unwrap();
        for i in [Instant::min(), Instant::max(), Instant::from_unix(0, 0).unwrap()] {
            let o = z.offset_at(i).seconds_east();
            c.check(o > -86400 && o < 86400, &format!("{} offset at an extreme", name));
        }
    }
}

fn declaration(c: &mut Checks) {
    let decl = CivilDecl::new(&EUROPE_MADRID, Disambiguation::Reject).allow(&AMERICA_GUAYAQUIL).allow(&AMERICA_GUAYAQUIL);
    c.check(decl.zones().len() == 2, "allow() keeps each zone once");
    c.check(code(decl.zone("America/New_York")) == "civil.zone_not_allowed", "vendored but undeclared zone refused");
    c.check(code(decl.zone("Nowhere/Else")) == "civil.unknown_zone", "unknown zone refused");
    c.check(decl.zone("America/Guayaquil").ok().map(|z| z.name()) == Some("America/Guayaquil"), "declared zone found");
    let md = decl.describe();
    c.check(md.contains("| Default zone | `Europe/Madrid` |") && md.contains("`reject`") && md.contains("2026f"), "describe() table");
    let json = decl.describe_json();
    let back = cascabel_json::decode(&json);
    c.check(back.is_ok(), "describe_json() is valid JSON (decoded by cascabel_json)");
    let text = s(&json);
    c.check(text.contains("\"default_zone\":\"Europe/Madrid\"") && text.contains("\"disambiguation\":\"reject\""), "describe_json() fields");
    if let Ok(v) = back {
        cascabel_json::dispose(v);
    }
}

fn reference(c: &mut Checks, path: &str) -> u64 {
    let data = match std::fs::read_to_string(path) {
        Ok(d) => d,
        Err(_) => {
            println!("no reference file at {} (run tests/reference.py)", path);
            c.check(false, "reference file present");
            return 0;
        }
    };
    let mut lines = 0u64;
    for line in data.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        lines += 1;
        match f[0] {
            "D" => {
                let d = Date::from_day_number(num(f[1]) as u32).unwrap();
                let y = d.ymd();
                let w = d.iso_week();
                let ok = y.year as i64 == num(f[2]) && y.month as i64 == num(f[3]) && y.day as i64 == num(f[4])
                    && d.weekday_index() as i64 == num(f[5]) && w.year as i64 == num(f[6]) && w.week as i64 == num(f[7])
                    && w.weekday as i64 == num(f[8]);
                c.check(ok, line);
            }
            "M" | "S" => {
                let d = Date::from_day_number(num(f[1]) as u32).unwrap();
                let k = num(f[2]) as u32;
                let r = if f[0] == "M" { d.add_months(k) } else { d.sub_months(k) };
                let got = match r {
                    Some(x) => format!("{} {} {}", x.year(), x.month(), x.day()),
                    None => "none none none".to_string(),
                };
                c.check(got == format!("{} {} {}", f[3], f[4], f[5]), line);
            }
            "Z" => {
                let z = zone_named(f[1]).unwrap();
                let p = z.period_at(Instant::from_unix(num(f[2]), 0).unwrap());
                let ok = p.offset().seconds_east() as i64 == num(f[3]) && (p.is_dst() as i64) == num(f[4]) && p.abbreviation() == f[5];
                c.check(ok, line);
            }
            "L" => {
                let z = zone_named(f[1]).unwrap();
                let l = local(num(f[2]) as u32, num(f[3]) as u32, num(f[4]) as u32, num(f[5]) as u32, num(f[6]) as u32, num(f[7]) as u32).unwrap();
                let got = match z.from_local(l) {
                    Ok(LocalResult::Single(a)) => format!("single {} {}", unix(a), unix(a)),
                    Ok(LocalResult::Ambiguous(a, b)) => format!("ambiguous {} {}", unix(a), unix(b)),
                    Ok(LocalResult::Gap(a, b)) => format!("skipped {} {}", unix(a), unix(b)),
                    Err(e) => e.code().to_string(),
                };
                c.check(got == format!("{} {} {}", f[8], f[9], f[10]), line);
            }
            "R" => {
                let got = parse_rfc3339(f[1].as_bytes()).ok().map(|i| (unix(i), i.nanos() as i64));
                c.check(got == Some((num(f[2]), num(f[3]))), line);
            }
            "F" => {
                let i = Instant::from_unix(num(f[1]), num(f[2]) as u32).unwrap();
                let text = s(&format_rfc3339(i));
                c.check(text == f[3] && rfc3339_round_trips(i), line);
            }
            _ => c.check(false, line),
        }
    }
    lines
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    exhaustive(&mut c);
    refusals(&mut c);
    arithmetic(&mut c);
    zones(&mut c);
    declaration(&mut c);
    let args: Vec<String> = std::env::args().collect();
    let lines = if args.len() > 1 { reference(&mut c, &args[1]) } else { 0 };
    println!("civil_check: {} passed, {} failed ({} reference lines)", c.passed, c.failed, lines);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
