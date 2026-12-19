//! The declaration as a reviewer reads it: one Markdown table of job kinds and one of the
//! schedule, and the same as JSON (through `cascabel_json`'s encoder) for tooling.

use crate::store::KindInfo;
use crate::worker::Registry;
use cascabel_jobs::{Backoff, Cron, Field, Schedule, ScheduleEntry};
use cascabel_json::{encode, Json, Member, Number};

fn duration(ms: u64) -> String {
    if ms % 86400000 == 0 {
        format!("{} d", ms / 86400000)
    } else if ms % 3600000 == 0 {
        format!("{} h", ms / 3600000)
    } else if ms % 60000 == 0 {
        format!("{} min", ms / 60000)
    } else if ms % 1000 == 0 {
        format!("{} s", ms / 1000)
    } else {
        format!("{} ms", ms)
    }
}

fn backoff_kind(b: &Backoff) -> &'static str {
    match b.kind() {
        0 => "fixed",
        1 => "linear",
        _ => "exponential",
    }
}

fn backoff_text(b: &Backoff) -> String {
    if b.kind() == 0 {
        format!("fixed {}", duration(b.base()))
    } else {
        format!("{} {} to {}", backoff_kind(b), duration(b.base()), duration(b.cap()))
    }
}

/// A field as cron writes it: `*`, or the values in order, joined by commas.
fn field_text(f: &Field, lo: u64, hi: u64) -> String {
    if f.is_any() {
        return String::from("*");
    }
    let mut parts: Vec<String> = Vec::new();
    for v in lo..=hi {
        if f.has(v) {
            parts.push(v.to_string());
        }
    }
    parts.join(",")
}

fn cron_text(c: &Cron) -> String {
    format!(
        "{} {} {} {} {}",
        field_text(&c.minute(), 0, 59),
        field_text(&c.hour(), 0, 23),
        field_text(&c.day(), 1, 31),
        field_text(&c.month(), 1, 12),
        field_text(&c.weekday(), 0, 6)
    )
}

fn schedule_text(s: &Schedule) -> String {
    if s.kind() == 0 {
        format!("every {}", duration(s.interval()))
    } else {
        format!("cron `{}` (UTC)", cron_text(&s.cron_fields()))
    }
}

/// Two Markdown tables: the job kinds and the schedule.
pub fn describe_markdown<S: Send + Sync + 'static>(registry: &Registry<S>) -> String {
    markdown_of(&registry.kinds(), registry.schedules())
}

pub(crate) fn markdown_of(kinds: &[KindInfo], schedules: &[ScheduleEntry]) -> String {
    let mut out = String::from("### Jobs\n\n| kind | payload | attempts | backoff | timeout | unique | writes |\n|---|---|---|---|---|---|---|\n");
    for k in kinds {
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {} | {} | {} | {} |\n",
            k.name,
            k.payload_name,
            k.max_attempts,
            backoff_text(&k.backoff),
            duration(k.timeout),
            if k.outbox { "outbox: by key" } else if k.unique { "by payload" } else { "no" },
            if k.writes { "yes" } else { "no" }
        ));
    }
    out.push_str("\nDelivery is at least once: a job runs again only after its lease (timeout) expired or its worker died.\n");
    if kinds.iter().any(|k| k.writes) {
        out.push_str("A kind that writes gets a lease-checked write context (`WriteJobCx`) for the job; the others get the app state read-only.\n");
    }
    if kinds.iter().any(|k| k.outbox) {
        out.push_str("An outbox kind's payload is a parcel posted in the app's transaction under an idempotency key; a delivered parcel is never sent again.\n");
    }
    out.push_str("\n### Schedule\n\n| entry | job | when |\n|---|---|---|\n");
    for e in schedules {
        out.push_str(&format!("| `{}` | `{}` | {} |\n", e.name(), e.kind(), schedule_text(&e.schedule())));
    }
    out.push_str("\nEach tick of an entry enqueues at most one job, across every scheduler sharing the database.\n");
    out
}

fn text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn num(n: u64) -> Json {
    Json::Number(Number::from_u64(n))
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

/// The same declaration as JSON: `{"jobs":[...],"schedule":[...]}`.
pub fn describe_json<S: Send + Sync + 'static>(registry: &Registry<S>) -> Vec<u8> {
    json_of(&registry.kinds(), registry.schedules())
}

pub(crate) fn json_of(kinds: &[KindInfo], schedules: &[ScheduleEntry]) -> Vec<u8> {
    let mut jobs: Vec<Json> = Vec::new();
    for k in kinds {
        jobs.push(Json::Object(vec![
            member("kind", text(k.name)),
            member("payload", text(k.payload_name)),
            member("max_attempts", num(k.max_attempts as u64)),
            member(
                "backoff",
                Json::Object(vec![
                    member("kind", text(backoff_kind(&k.backoff))),
                    member("base_ms", num(k.backoff.base())),
                    member("cap_ms", num(k.backoff.cap())),
                ]),
            ),
            member("timeout_ms", num(k.timeout)),
            member("unique", text(if k.outbox { "by_key" } else if k.unique { "by_payload" } else { "no" })),
            member("outbox", Json::Bool(k.outbox)),
            member("writes", Json::Bool(k.writes)),
        ]));
    }
    let mut schedule: Vec<Json> = Vec::new();
    for e in schedules {
        let s = e.schedule();
        let when = if s.kind() == 0 {
            Json::Object(vec![member("every_ms", num(s.interval()))])
        } else {
            Json::Object(vec![member("cron_utc", text(&cron_text(&s.cron_fields())))])
        };
        schedule.push(Json::Object(vec![member("entry", text(e.name())), member("job", text(e.kind())), member("when", when)]));
    }
    let doc = Json::Object(vec![
        member("jobs", Json::Array(jobs)),
        member("schedule", Json::Array(schedule)),
        member("delivery", text("at_least_once")),
    ]);
    encode(&doc)
}
