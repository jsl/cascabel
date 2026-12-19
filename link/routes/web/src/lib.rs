//! Consume the actual secure builder so checked references cannot outlive a router edit.
use cascabel::{Registration, RoutePattern, Router, SecureBuilder};
use cascabel::client_expr::wire::{ChanSig, ProcSig, EVENTS_PATH};
use cascabel_routes::{overlaps, resolution};

pub struct Linked<S> {
    router: Router<S>,
}

impl<S> Linked<S> {
    pub fn router(&self) -> &Router<S> { &self.router }
    pub fn into_router(self) -> Router<S> { self.router }
}

struct Reference {
    source: &'static str,
    method: &'static str,
    path: String,
    rule: String,
    hash: Option<Vec<u8>>,
}

pub struct Links {
    references: Vec<Reference>,
}

impl Links {
    pub fn new() -> Links { Links { references: Vec::new() } }

    fn add(mut self, source: &'static str, method: &'static str, path: String,
           rule: &'static str, hash: Option<Vec<u8>>) -> Links {
        self.references.push(Reference { source, method, path, rule: rule.to_string(), hash });
        self
    }

    pub fn endpoint(mut self, source: &'static str, post: bool, path: String, rule: String) -> Links {
        self.references.push(Reference { source, method: if post { "POST" } else { "GET" },
            path, rule, hash: None });
        self
    }

    pub fn page<P: RoutePattern>(self, source: &'static str, route: P, rule: &'static str) -> Links {
        self.add(source, "GET", route.pattern(), rule, None)
    }

    pub fn form<P: RoutePattern>(self, source: &'static str, route: P, rule: &'static str) -> Links {
        self.add(source, "POST", route.pattern(), rule, None)
    }

    pub fn procedure(self, source: &'static str, sig: &ProcSig, rule: &'static str) -> Links {
        self.add(source, "POST", String::from_utf8_lossy(&sig.path()).to_string(), rule, Some(sig.hash().to_vec()))
    }

    pub fn channel(self, source: &'static str, sig: &ChanSig, rule: &'static str) -> Links {
        self.add(source, "STREAM", String::from_utf8_lossy(sig.name().as_bytes()).to_string(), rule, Some(sig.hash().to_vec()))
    }

    pub fn link<S: 'static>(&self, builder: SecureBuilder<S>) -> Result<Linked<S>, Vec<String>> {
        let mut issues = conflicts(builder.table());
        for r in &self.references {
            let mut hits = 0;
            let mut has_path = false;
            let mut policy = false;
            for row in builder.table() {
                if row.path == r.path {
                    has_path = true;
                    if row.method == r.method {
                        hits += 1;
                        policy = row.rule == r.rule;
                    }
                }
            }
            let reason = match resolution(hits, has_path, policy) {
                0 => continue,
                1 => "missing destination",
                2 => "wrong method",
                3 => "ambiguous destination",
                _ => "wrong policy",
            };
            issues.push(format!("{}: {} {}: {} (expected {})", r.source, r.method, r.path, reason, r.rule));
        }
        // Duplicate channels and a collision with the implicit events endpoint would
        // panic inside build(). Stop before invoking it on a conflicting table.
        if !issues.is_empty() { return Err(issues); }
        let router = builder.build()?;
        let procs = router.procedures();
        let channels = router.channels();
        for r in &self.references {
            let hash = match &r.hash {
                Some(value) => value,
                None => {
                    if r.method == "POST" && procs.iter().any(|p| p.path() == r.path.as_bytes()) {
                        issues.push(format!("{}: {} is a procedure, not a form", r.source, r.path));
                    }
                    continue;
                }
            };
            let matches = if r.method == "STREAM" {
                channels.iter().any(|c| c.name().as_bytes() == r.path.as_bytes() && c.hash() == hash.as_slice())
            } else {
                procs.iter().any(|p| p.path() == r.path.as_bytes() && p.hash() == hash.as_slice())
            };
            if !matches {
                issues.push(format!("{}: {} {}: signature mismatch", r.source, r.method, r.path));
            }
        }
        if issues.is_empty() { Ok(Linked { router }) } else { Err(issues) }
    }
}

fn segments(path: &str, literals: &mut Vec<String>) -> Vec<u32> {
    let mut ids = Vec::new();
    if path == "/" { return ids; }
    for part in path.split('/').skip(1) {
        if part.starts_with("{*") && part.ends_with('}') {
            ids.push(1);
        } else if part.starts_with('{') && part.ends_with('}') {
            ids.push(0);
        } else {
            let i = match literals.iter().position(|s| s == part) {
                Some(i) => i,
                None => {
                    literals.push(part.to_string());
                    literals.len() - 1
                }
            };
            ids.push(i as u32 + 2);
        }
    }
    ids
}

fn conflicts(rows: &[Registration]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut literals = Vec::new();
    let mut patterns: Vec<Vec<u32>> = Vec::new();
    let events = String::from_utf8_lossy(EVENTS_PATH).to_string();
    let implicit = segments(&events, &mut literals);
    let streams = rows.iter().any(|r| r.method == "STREAM");
    for (i, row) in rows.iter().enumerate() {
        let parts = segments(&row.path, &mut literals);
        if streams && row.method == "GET" && overlaps(&parts, &implicit) {
            errors.push(format!("GET {} overlaps implicit {}", row.path, events));
        }
        for (j, earlier) in rows[..i].iter().enumerate() {
            if earlier.method != row.method { continue; }
            let same = if row.method == "STREAM" {
                row.path == earlier.path
            } else {
                overlaps(&parts, &patterns[j])
            };
            if same {
                errors.push(format!("{} {} overlaps {} (registrations {} and {})",
                                    row.method, row.path, earlier.path, j, i));
            }
        }
        patterns.push(parts);
    }
    errors
}
