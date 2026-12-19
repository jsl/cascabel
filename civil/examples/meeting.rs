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
