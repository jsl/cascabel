//! cascabel_civil_shell: the IO half of civil time (Rust dialect). It reads the system clock,
//! and holds the app's declaration for civil time, `CivilDecl`, which `describe` renders for
//! review as a table and as JSON. Everything it computes is done by the proved crates
//! `cascabel_civil` and `cascabel_civil_tz`; this file only moves values between them.

use cascabel_civil::{CivilError, Date, DateTime, Instant};
use cascabel_civil_tz::{Disambiguation, LocalResult, Zone, TZDATA_VERSION};
use cascabel_json::{encode, Json, Member, Number};

/// The current instant from the system clock (`CLOCK_REALTIME` through `std::time`). A clock
/// before 1970 or past 9999 is a broken host; it is reported, never guessed around.
pub fn now() -> Result<Instant, CivilError> {
    let since = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d,
        Err(_) => return Err(CivilError::OutOfRange),
    };
    let secs = since.as_secs();
    if secs > i64::MAX as u64 {
        return Err(CivilError::OutOfRange);
    }
    match Instant::from_unix(secs as i64, since.subsec_nanos()) {
        Some(i) => Ok(i),
        None => Err(CivilError::OutOfRange),
    }
}

/// An app's declaration for civil time: the zone it shows times in by default, every other
/// zone it accepts from users, and what it does with a local time that clocks skip or repeat.
/// There is no default policy: the constructor takes one, and `describe` shows it.
pub struct CivilDecl {
    default_zone: &'static Zone,
    others: Vec<&'static Zone>,
    policy: Disambiguation,
}

impl CivilDecl {
    /// `default_zone` is always accepted. `policy` decides ambiguous and skipped local times.
    pub fn new(default_zone: &'static Zone, policy: Disambiguation) -> CivilDecl {
        CivilDecl { default_zone, others: Vec::new(), policy }
    }

    /// Also accept `zone` (for example, a user's own zone).
    pub fn allow(mut self, zone: &'static Zone) -> CivilDecl {
        if zone.name() != self.default_zone.name() && !self.others.iter().any(|z| z.name() == zone.name()) {
            self.others.push(zone);
        }
        self
    }

    pub fn default_zone(&self) -> &'static Zone {
        self.default_zone
    }

    pub fn policy(&self) -> Disambiguation {
        self.policy
    }

    /// Every declared zone, the default first.
    pub fn zones(&self) -> Vec<&'static Zone> {
        let mut all = vec![self.default_zone];
        all.extend(self.others.iter().copied());
        all
    }

    /// The declared zone with this IANA name: `UnknownZone` if none is vendored,
    /// `ZoneNotAllowed` if it is vendored but not declared.
    pub fn zone(&self, name: &str) -> Result<&'static Zone, CivilError> {
        for z in self.zones() {
            if z.name() == name {
                return Ok(z);
            }
        }
        match cascabel_civil_tz::zone_named(name) {
            Some(_) => Err(CivilError::ZoneNotAllowed),
            None => Err(CivilError::UnknownZone),
        }
    }

    /// The instant that a wall-clock reading in `zone` names, under the declared policy.
    pub fn instant_of(&self, zone: &'static Zone, local: DateTime) -> Result<Instant, CivilError> {
        zone.resolve(local, self.policy)
    }

    /// Today's date in the default zone at `at`.
    pub fn date_at(&self, at: Instant) -> Result<Date, CivilError> {
        Ok(self.default_zone.to_local(at)?.date())
    }

    /// The declaration as a Markdown table, for review.
    pub fn describe(&self) -> String {
        let mut s = String::new();
        s.push_str("## Civil time\n\n");
        s.push_str(&format!(
            "| Setting | Value |\n|---|---|\n| Default zone | `{}` |\n| Ambiguous or skipped local time | `{}` ({}) |\n| Zone data | IANA tzdata {} (vendored, civil/tz/src/data.rt) |\n| Dates | 0001-01-01 to 9999-12-31, proleptic Gregorian |\n| Leap seconds | not represented (second 60 is refused) |\n| Text | ISO 8601 dates and times, RFC 3339 instants |\n\n",
            self.default_zone.name(),
            self.policy.name(),
            policy_words(self.policy),
            TZDATA_VERSION
        ));
        s.push_str("| Zone | Role | Rule after the table | Table transitions |\n|---|---|---|---|\n");
        for (i, z) in self.zones().iter().enumerate() {
            s.push_str(&format!(
                "| `{}` | {} | `{}` | {} |\n",
                z.name(),
                if i == 0 { "default" } else { "allowed" },
                z.rule_text(),
                z.transition_count()
            ));
        }
        s
    }

    /// The declaration as JSON (through cascabel_json's encoder), for tools.
    pub fn describe_json(&self) -> Vec<u8> {
        let mut zones = Vec::new();
        for (i, z) in self.zones().iter().enumerate() {
            zones.push(Json::Object(vec![
                member("name", text(z.name())),
                member("role", text(if i == 0 { "default" } else { "allowed" })),
                member("rule", text(z.rule_text())),
                member("transitions", Json::Number(Number::from_u64(z.transition_count() as u64))),
            ]));
        }
        let value = Json::Object(vec![
            member("library", text("cascabel_civil")),
            member("default_zone", text(self.default_zone.name())),
            member("disambiguation", text(self.policy.name())),
            member("tzdata", text(TZDATA_VERSION)),
            member("first_date", text("0001-01-01")),
            member("last_date", text("9999-12-31")),
            member("leap_seconds", Json::Bool(false)),
            member("zones", Json::Array(zones)),
        ]);
        encode(&value)
    }
}

fn policy_words(p: Disambiguation) -> &'static str {
    match p {
        Disambiguation::Compatible => "repeated: the earlier; skipped: shifted forward",
        Disambiguation::Earlier => "the earlier instant",
        Disambiguation::Later => "the later instant",
        Disambiguation::Reject => "refused with civil.local_time_ambiguous / civil.local_time_skipped",
    }
}

fn text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

/// What kind of reading a `LocalResult` is, for logs and tables: `single`, `ambiguous`, `skipped`.
pub fn local_kind(r: &LocalResult) -> &'static str {
    match r {
        LocalResult::Single(_) => "single",
        LocalResult::Ambiguous(_, _) => "ambiguous",
        LocalResult::Gap(_, _) => "skipped",
    }
}
