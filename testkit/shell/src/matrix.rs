//! The policy matrix: every guarded registration, called by every test principal on objects
//! of every relation (their own, another member's in the same account, one in another
//! account) and with no session, through the real router. Each observed outcome is compared
//! with the outcome the policy's proved decision function gives (`cascabel_authz::decide`,
//! mapped by the proved `cascabel_testkit::expect`). A registration that disagrees is
//! reported with the case that shows it; a guarded registration with no probe is reported as
//! not tested, never silently passed.
//!
//! The oracle's `Subject` is made the only way one can be: a session the kit issues under
//! its own key and opens again (`issue_session`, `open_session`), for the same principal,
//! account and role the app's sign-in gave the real session.

use cascabel::client_expr::wire::{ChanSig, ProcSig};
use cascabel::{Access, Href, Registration};
use cascabel_authz::{decide, issue_session, open_session, Hmac, Subject, Target};
use cascabel_testkit::{expect, Expect};

use crate::client::{Args, Session, SignIn, TestClient, TestResponse};
use crate::error::{Failure, KitError};
use crate::report::Report;

/// A test principal: who signs in, and what the app's sign-in gives them.
#[derive(Clone, Copy, Debug)]
pub struct Principal {
    pub user: &'static str,
    pub role: &'static str,
    pub account: u64,
    pub principal: u64,
}

/// How to call one guarded registration.
pub enum Probe {
    /// A guarded page or GET route.
    Page { href: Href },
    /// A procedure guarded on the collection (create, list), with arguments for a seed.
    Collection { sig: ProcSig, args: Box<dyn Fn(u64) -> Args> },
    /// A procedure guarded on one object, with arguments for an object id and a seed.
    Object { sig: ProcSig, args: Box<dyn Fn(i64, u64) -> Args> },
    /// A guarded event stream.
    Stream { chan: ChanSig },
}

/// Who the subject is to the object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relation {
    /// No session.
    Anonymous,
    /// An action on the subject's own account's collection.
    Collection,
    /// An object the subject owns.
    Own,
    /// An object another principal owns, in the subject's account.
    SameAccount,
    /// An object in another account.
    OtherAccount,
}

impl Relation {
    pub fn code(self) -> &'static str {
        match self {
            Relation::Anonymous => "anonymous",
            Relation::Collection => "collection",
            Relation::Own => "own",
            Relation::SameAccount => "same_account",
            Relation::OtherAccount => "other_account",
        }
    }
}

/// One case of the matrix.
#[derive(Clone)]
pub struct MatrixRow {
    pub registration: String,
    pub rule: String,
    pub subject: String,
    pub relation: Relation,
    pub expected: Expect,
    pub observed: Expect,
    pub status: u16,
}

impl MatrixRow {
    pub fn agrees(&self) -> bool {
        self.expected == self.observed
    }
}

/// Makes a fresh object owned by the signed-in principal and returns its id.
pub type Create<S> = Box<dyn Fn(&TestClient<S>, &Session, u64) -> Result<i64, Failure>>;

pub struct Matrix<S> {
    access_table: String,
    registrations: Vec<Registration>,
    principals: Vec<Principal>,
    probes: Vec<(String, Probe)>,
    create: Option<Create<S>>,
}

/// The rule a registration names: resource, action, and whether it is checked on an object.
fn parse_rule(rule: &str) -> Option<(String, String, bool)> {
    if rule == "public" {
        return None;
    }
    let head = rule.split(|c: char| c == ' ' || c == ',').next().unwrap_or("");
    let (res, act) = head.split_once('.')?;
    Some((res.to_string(), act.to_string(), rule.contains("(on the object)")))
}

/// Resource and action numbers in declaration order, read from the policy's review table
/// (`PolicyDecl::table` lists resources and their actions in the order declared, which is
/// the order `Access::new` numbers them). Also the role names, in order, and each cell.
fn numbering(table: &str) -> (Vec<String>, Vec<(String, String, u8, u8, Vec<String>)>) {
    let mut roles = Vec::new();
    let mut rows = Vec::new();
    let mut resources: Vec<String> = Vec::new();
    let mut actions_seen: Vec<usize> = Vec::new();
    for line in table.lines() {
        if !line.starts_with('|') || line.starts_with("|---") {
            continue;
        }
        let cells: Vec<String> = line.trim_matches('|').split('|').map(|c| c.trim().to_string()).collect();
        if cells.len() < 2 {
            continue;
        }
        if cells[0] == "resource" && cells[1] == "action" {
            roles = cells[2..].to_vec();
            continue;
        }
        let r = match resources.iter().position(|x| *x == cells[0]) {
            Some(i) => i,
            None => {
                resources.push(cells[0].clone());
                actions_seen.push(0);
                resources.len() - 1
            }
        };
        let a = actions_seen[r];
        actions_seen[r] += 1;
        rows.push((cells[0].clone(), cells[1].clone(), r as u8, a as u8, cells[2..].to_vec()));
    }
    (roles, rows)
}

/// The oracle's subject for `p`, made through `issue_session`/`open_session` under the
/// kit's own key.
fn subject_of(p: &Principal, role: u8) -> Option<Subject> {
    let key = Hmac::new(b"cascabel testkit matrix oracle!!");
    let cookie = issue_session(&key, &[7u8; 16], p.principal, p.account, role, u64::MAX / 2);
    open_session(&key, &cookie, 1).map(|o| o.subject())
}

fn observe(probe: &Probe, r: &TestResponse) -> Expect {
    if let Probe::Stream { .. } = probe {
        return if r.stream_denied() { Expect::Forbidden } else { Expect::Allowed };
    }
    match r.status() {
        401 => Expect::Unauthenticated,
        303 => Expect::Unauthenticated,
        403 => Expect::Forbidden,
        404 => Expect::Hidden,
        _ => Expect::Allowed,
    }
}

impl<S> Matrix<S> {
    /// The matrix of `access`'s policy over `registrations` (`SecureBuilder::table()`,
    /// taken before `build`).
    pub fn new(access: &Access, registrations: &[Registration]) -> Matrix<S> {
        Matrix { access_table: access.policy_table(), registrations: registrations.to_vec(), principals: Vec::new(), probes: Vec::new(), create: None }
    }

    /// Adds a test principal (signed in through the app's sign-in route when the matrix runs).
    pub fn principal(mut self, p: Principal) -> Matrix<S> {
        self.principals.push(p);
        self
    }

    /// How to make a fresh object for object probes.
    pub fn objects(mut self, create: Create<S>) -> Matrix<S> {
        self.create = Some(create);
        self
    }

    /// The probe for the registration whose method and path are `key` (`"POST /_cascabel/rpc/card_delete"`,
    /// `"GET /"`, `"STREAM cards"`).
    pub fn probe(mut self, key: &str, probe: Probe) -> Matrix<S> {
        self.probes.push((key.to_string(), probe));
        self
    }

    /// Every guarded registration, as `METHOD path`, with its rule.
    pub fn guarded(&self) -> Vec<(String, String)> {
        self.registrations
            .iter()
            .filter(|r| r.rule != "public")
            .map(|r| (format!("{} {}", r.method, r.path), r.rule.clone()))
            .collect()
    }

    /// Runs every case, adding one report case per matrix row, one per unprobed guarded
    /// registration, and one for the policy table's consistency with the compiled policy.
    pub fn run(&self, client: &TestClient<S>, sign_in: &SignIn, report: &mut Report) -> Vec<MatrixRow> {
        let access = match client.router().access() {
            Some(a) => a.clone(),
            None => {
                report.fail("matrix: the router has no access control", Failure::new(KitError::Policy, "Router::secure was not used".to_string()));
                return Vec::new();
            }
        };
        let (roles, cells) = numbering(&self.access_table);
        let policy = access.policy();
        // The review table and the compiled policy say the same thing, cell by cell.
        let mut table_issues = Vec::new();
        for (res, act, r, a, row) in cells.iter() {
            for (k, role_name) in roles.iter().enumerate() {
                let role = match access.role(role_name) {
                    Some(x) => x,
                    None => continue,
                };
                let me = Principal { user: "", role: "", account: 1, principal: 1 };
                let s = match subject_of(&me, role) {
                    Some(s) => s,
                    None => continue,
                };
                let own = decide(policy, &s, &Target { resource: *r, action: *a, object: 1, account: 1, owner: 1 });
                let other = decide(policy, &s, &Target { resource: *r, action: *a, object: 1, account: 1, owner: 2 });
                let cell = match (own, other) {
                    (true, true) => "yes",
                    (true, false) => "own",
                    (false, false) => "",
                    (false, true) => "other-only",
                };
                let shown = row.get(k).map(|c| c.as_str()).unwrap_or("");
                if cell != shown {
                    table_issues.push(format!("{}.{} for {}: table says {:?}, the decision gives {:?}", res, act, role_name, shown, cell));
                }
            }
        }
        report.case("matrix: the policy table equals the compiled policy, cell by cell", || {
            if table_issues.is_empty() { Ok(()) } else { Err(Failure::new(KitError::PolicyTable, table_issues.join("; "))) }
        });
        // Sign every principal in.
        let mut sessions: Vec<(Principal, Session, Subject)> = Vec::new();
        for p in self.principals.iter() {
            let role = match access.role(p.role) {
                Some(r) => r,
                None => {
                    report.fail(&format!("matrix: principal {}", p.user), Failure::new(KitError::SignIn, format!("role {} is not declared", p.role)));
                    continue;
                }
            };
            match (client.sign_in(sign_in, p.user), subject_of(p, role)) {
                (Ok(s), Some(subject)) => sessions.push((*p, s, subject)),
                (Err(f), _) => report.fail(&format!("matrix: {} signs in", p.user), f),
                (_, None) => report.fail(&format!("matrix: {} oracle subject", p.user), Failure::new(KitError::SignIn, "open_session refused the kit's own cookie".to_string())),
            }
        }
        let mut rows = Vec::new();
        let mut seed: u64 = 1000;
        for (key, rule) in self.guarded().iter() {
            let probe = match self.probes.iter().find(|(k, _)| k == key) {
                Some((_, p)) => p,
                None => {
                    report.skip(&format!("matrix: {} ({})", key, rule), KitError::Unprobed, "no probe declared for this guarded registration");
                    continue;
                }
            };
            let (res, act, on_object) = match parse_rule(rule) {
                Some(x) => x,
                None => continue,
            };
            let (r, a) = match cells.iter().find(|c| c.0 == res && c.1 == act) {
                Some(c) => (c.2, c.3),
                None => {
                    report.fail(&format!("matrix: {}", key), Failure::new(KitError::Policy, format!("rule {}.{} is not in the policy table", res, act)));
                    continue;
                }
            };
            // (subject index or None for anonymous, owner index or None for collection)
            let mut plan: Vec<(Option<usize>, Option<usize>)> = Vec::new();
            for si in 0..sessions.len() {
                if on_object {
                    for oi in 0..sessions.len() {
                        plan.push((Some(si), Some(oi)));
                    }
                } else {
                    plan.push((Some(si), None));
                }
            }
            if !sessions.is_empty() {
                plan.push((None, if on_object { Some(0) } else { None }));
            }
            for (si, oi) in plan.into_iter() {
                seed += 1;
                let mut object: i64 = 0;
                let mut owner: Option<&Principal> = None;
                if let Some(oi) = oi {
                    let create = match &self.create {
                        Some(c) => c,
                        None => {
                            report.skip(&format!("matrix: {}", key), KitError::Unprobed, "object probe without `objects`");
                            break;
                        }
                    };
                    match create(client, &sessions[oi].1, seed) {
                        Ok(id) => object = id,
                        Err(f) => {
                            report.fail(&format!("matrix: {} make an object for {}", key, sessions[oi].0.user), f);
                            continue;
                        }
                    }
                    owner = Some(&sessions[oi].0);
                }
                let who = match si {
                    Some(i) => client.as_(&sessions[i].1),
                    None => client.anonymous(),
                };
                let response = match probe {
                    Probe::Page { href } => Ok(who.get(href)),
                    Probe::Collection { sig, args } => who.call(sig, &args(seed)),
                    Probe::Object { sig, args } => who.call(sig, &args(object, seed)),
                    Probe::Stream { chan } => Ok(who.open_stream(chan)),
                };
                let response = match response {
                    Ok(r) => r,
                    Err(f) => {
                        report.fail(&format!("matrix: {} arguments", key), f);
                        continue;
                    }
                };
                let (subject_name, relation, expected) = match si {
                    None => ("(no session)".to_string(), Relation::Anonymous, expect(false, false, false)),
                    Some(i) => {
                        let (p, _, subject) = &sessions[i];
                        let (relation, target) = match owner {
                            None => (Relation::Collection, Target { resource: r, action: a, object: 0, account: p.account, owner: 0 }),
                            Some(o) => {
                                let rel = if o.account != p.account {
                                    Relation::OtherAccount
                                } else if o.principal == p.principal {
                                    Relation::Own
                                } else {
                                    Relation::SameAccount
                                };
                                (rel, Target { resource: r, action: a, object: object as u64, account: o.account, owner: o.principal })
                            }
                        };
                        let same = subject.account() == target.account;
                        (p.user.to_string(), relation, expect(true, same, decide(policy, subject, &target)))
                    }
                };
                let mut observed = observe(probe, &response);
                if let (Probe::Stream { .. }, None) = (probe, si) {
                    // A stream refuses an anonymous listener in-band, like a forbidden one.
                    if observed == Expect::Forbidden {
                        observed = Expect::Unauthenticated;
                    }
                }
                let row = MatrixRow { registration: key.clone(), rule: rule.clone(), subject: subject_name, relation, expected, observed, status: response.status() };
                let name = format!("matrix: {} as {} ({}) expects {}", row.registration, row.subject, relation.code(), expected.code());
                let detail = format!("{} as {} on a {} object: the policy says {}, the router answered {} ({})", row.registration, row.subject, relation.code(), expected.code(), observed.code(), row.status);
                let agrees = row.agrees();
                report.case(&name, || if agrees { Ok(()) } else { Err(Failure::new(KitError::Policy, detail)) });
                rows.push(row);
            }
        }
        rows
    }

    /// The matrix's declaration as a Markdown table: every guarded registration, its rule,
    /// and whether it is probed; then the principals.
    pub fn table(&self) -> String {
        let mut out = String::from("| registration | rule | probe |\n|---|---|---|\n");
        for (key, rule) in self.guarded().iter() {
            let probe = match self.probes.iter().find(|(k, _)| k == key) {
                Some((_, Probe::Page { .. })) => "page",
                Some((_, Probe::Collection { .. })) => "collection call",
                Some((_, Probe::Object { .. })) => "object call",
                Some((_, Probe::Stream { .. })) => "stream",
                None => "**none: not tested**",
            };
            out.push_str(&format!("| `{}` | {} | {} |\n", key, rule, probe));
        }
        out.push_str("\n| principal | role | account |\n|---|---|---|\n");
        for p in self.principals.iter() {
            out.push_str(&format!("| {} | {} | {} |\n", p.user, p.role, p.account));
        }
        out
    }

    pub fn principals(&self) -> &[Principal] {
        &self.principals
    }

    /// `(registration, rule, probe kind)` for `describe`.
    pub fn coverage(&self) -> Vec<(String, String, bool)> {
        self.guarded().into_iter().map(|(k, r)| {
            let probed = self.probes.iter().any(|(p, _)| *p == k);
            (k, r, probed)
        }).collect()
    }
}
