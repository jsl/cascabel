//! Loopback evidence fixture. The runner owns the private working directory.
//!
//! Serving, admission, `/livez`, `/readyz` and drain are owned by the canonical
//! `cascabel_production` runtime: a validated `ProductionPlan` composed with
//! `serve_supervised_production`. The fixture contributes only its router.
use cascabel::cascabel_accounts::{Account, SignInPolicy};
use cascabel::view::{href, post_form, submit};
use cascabel::{
    Access, Allowed, Cx, Error, Guard, Json, PolicyDecl, Response, Router, SessionConfig, Who,
    registration_table, root,
};
use cascabel_api::{ApiDecl, EndpointDecl, FieldDecl, FieldType, HttpMethod};
use cascabel_authz::{Hmac, Policy, Target, authorize};
use cascabel_deploy_shell::{BackupConfig, restore_backup, sqlite_backup_with};
use cascabel_files::{Boundary, Digest, Kind, UploadDecl, Uploads, receive_with_boundary};
use cascabel_production::{
    ProductionConfig, ProductionPlan, TransportMode, serve_supervised_production,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use std::{fs, io};

struct App {
    policy: Policy,
    sequence: Mutex<u64>,
}

// The harness supplies only these fixed operations. Never send a cookie, user path or SQL.
fn request(sequence: &Mutex<u64>, operation: &str) -> Result<String, Error> {
    let mut id = sequence.lock().unwrap();
    *id += 1;
    let name = format!("rpc/{}-{}", std::process::id(), *id);
    let temp = format!("{}.tmp", name);
    let failure = |_| Error::internal("fixture transport");
    fs::write(&temp, operation).map_err(failure)?;
    fs::rename(&temp, format!("{}.request", name)).map_err(failure)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Ok(value) = fs::read_to_string(format!("{}.reply", name)) {
            return Ok(value);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(Error::unavailable("storage unavailable"))
}

const BODY_LIMIT: usize = 8192;
// The supervisor owns the bound socket. The plan records the loopback address the runner
// requested through `PORT_ENV`, for both `--manifest` and the supervised worker. The runner
// requires that address to equal the port it supervises before it normalizes it for review.
const PORT_ENV: &str = "PRODUCTION_EVIDENCE_PORT";
const DEFAULT_PORT: u16 = 39264;
const MIN_PORT: u16 = 39200;
const MAX_PORT: u16 = 39299;

// Absent means the default port. A present value must be a decimal port in the reviewed
// range; anything else refuses to build a plan instead of silently binding elsewhere.
fn bind() -> io::Result<String> {
    let port = match std::env::var(PORT_ENV) {
        Ok(text) => {
            let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
            match text.parse::<u16>() {
                Ok(port) if digits && port >= MIN_PORT && port <= MAX_PORT => port,
                _ => return Err(io::Error::other("production.evidence.port")),
            }
        }
        Err(_) => DEFAULT_PORT,
    };
    Ok(format!("127.0.0.1:{}", port))
}

// Every budget is set explicitly; only the standard restart policy, empty trusted
// proxies and the `/livez` + `/readyz` probe paths are inherited from the defaults.
fn plan() -> io::Result<ProductionPlan> {
    let mut cfg = ProductionConfig::standard(&bind()?);
    cfg.transport = TransportMode::PlainTcp;
    cfg.max_connections = 16;
    cfg.max_per_peer_connections = 16;
    cfg.max_tls_handshakes = 4;
    cfg.max_request_bytes = 2 * BODY_LIMIT;
    cfg.max_aggregate_request_bytes = 8 * BODY_LIMIT;
    cfg.max_response_bytes = 65536;
    cfg.max_pending_requests = 6;
    cfg.max_pending_bytes = 8 * BODY_LIMIT;
    cfg.worker_threads = 3;
    cfg.max_db_conns = 1;
    cfg.max_outbound_conns = 1;
    cfg.max_stream_subscribers = 1;
    cfg.handshake_timeout_ms = 2000;
    cfg.read_timeout_ms = 2000;
    cfg.handler_timeout_ms = 4000;
    cfg.drain_grace_ms = 2000;
    // No dependency health source is wired; readiness reflects lifecycle only.
    cfg.readiness.require_deps_healthy = false;
    ProductionPlan::validate(cfg).map_err(|e| io::Error::other(e.code()))
}

fn api() -> ApiDecl {
    let integer = |name: &[u8]| FieldDecl::new(name, FieldType::Integer, true, name);
    ApiDecl::new(
        b"Approvals",
        b"1",
        vec![EndpointDecl::new(
            HttpMethod::Get,
            b"/api/approval",
            b"Read document approval",
            b"approvalStatus",
            0,
            vec![],
            vec![integer(b"approvals"), integer(b"receipts")],
        )],
    )
}

fn epoch(user: u64) -> Option<u64> {
    fs::read_to_string(format!("epoch-{}", user))
        .ok()?
        .parse()
        .ok()
}

fn login(cx: &Cx, _app: &App) -> Result<Response, Error> {
    let credential = cx.header("x-fixture-login").ok_or_else(Error::forbidden)?;
    for (user, tenant, role) in [
        (1, 1, "member"),
        (2, 1, "manager"),
        (3, 2, "member"),
        (4, 1, "member"),
    ] {
        let expected = std::env::var(format!("LOGIN_{}", user)).map_err(|_| Error::forbidden())?;
        if expected.len() >= 32 && credential == expected {
            let current = epoch(user).ok_or_else(Error::forbidden)?;
            let verified = Account::restore(user, true, current, 0, 0)
                .and_then(|a| a.sign_in(SignInPolicy::VerifiedOnly))
                .ok_or_else(Error::forbidden)?;
            return Ok(
                Response::new(200).with_session(cx.start_session_verified(&verified, tenant, role)?)
            );
        }
    }
    Err(Error::forbidden())
}

// Fixed document catalogue. Read is owner or manager, approval is owner-only.
fn document(app: &App, route: &Allowed, id: u64, action: u8) -> Result<Allowed, Error> {
    let (account, owner) = match id {
        41 => (1, 1),
        42 => (2, 3),
        _ => return Err(Error::not_found()),
    };
    authorize(
        &app.policy,
        route.subject(),
        Target {
            resource: 0,
            action,
            account,
            owner,
            object: id,
        },
    )
    .ok_or_else(Error::not_found)
}

fn routes() -> (Router<App>, Policy, String) {
    let decl = PolicyDecl::new()
        .roles(&["member", "manager"])
        .resource("document", &["enter", "approve", "view"])
        .allow("document", "enter", Who::Member)
        .allow("document", "view", Who::Owner)
        .allow("document", "view", Who::Role("manager"))
        .allow("document", "approve", Who::OwnerWithRole("member"));
    let key = std::env::var("SESSION_KEY").unwrap();
    assert!(key.len() >= 32 && api().validate().is_ok());
    let access = Access::new(
        decl,
        SessionConfig::new(Hmac::new(key.as_bytes()), 600).dangerously_insecure_cookies(),
    )
    .unwrap();
    let policy = Policy::new(access.policy().rules().to_vec());
    let table = access.policy_table();
    let guard = Guard::new("document", "enter");
    let path = || root().lit("documents").param::<u64>("id");
    let builder = Router::<App>::secure(access)
        .body_limit(BODY_LIMIT)
        .session_check(|_, user, supplied| epoch(user) == Some(supplied))
        .public_post_read("/login", login)
        .public_get("/openapi", |_, _| {
            Ok(cascabel_api_shell::openapi_response(&api()))
        })
        .get_for("/session", guard, |cx, _, _| {
            Ok(
                Response::plain_text(&cx.csrf_token().ok_or_else(Error::forbidden)?)
                    .cache_control("no-store"),
            )
        })
        .get_for(path(), guard, |cx, app, route| {
            let id = cx.param_u64("id")?;
            document(app, route, id, 2)?;
            if id != 41 || document(app, route, id, 1).is_err() {
                return Ok(Response::plain_text("view only"));
            }
            Ok(
                Response::html(post_form(&href("/documents/41"), vec![submit("Approve")]))
                    .cache_control("no-store"),
            )
        })
        .post_for(path(), guard, |cx, app, route, _| {
            let id = cx.param_u64("id")?;
            let grant = document(app, route, id, 1)?;
            if id != 41 || grant.subject().principal() != 1 {
                return Err(Error::not_found());
            }
            let intent = format!(
                "approve {} {} {}",
                grant.subject().principal(),
                grant.tenant().account(),
                grant.target().object
            );
            match request(&app.sequence, &intent)?.as_str() {
                "1 false" => Ok(Response::plain_text("committed 1")),
                "1 true" => Ok(Response::plain_text("replayed 1")),
                _ => Err(Error::internal("invalid receipt")),
            }
        })
        .get_for("/api/approval", guard, |_, app, route| {
            document(app, route, 41, 2)?;
            let count = match request(&app.sequence, "status")?.as_str() {
                "0 0" => 0,
                "1 1" => 1,
                _ => return Err(Error::internal("receipt mismatch")),
            };
            Ok(Response::json(
                &Json::object()
                    .field("approvals", Json::Int(count))
                    .field("receipts", Json::Int(count)),
            ))
        })
        .post_for("/attachment", guard, |cx, app, route, _| {
            document(app, route, 41, 1)?;
            let uploads = Uploads::new(&[UploadDecl::private(b"file", &[Kind::Pdf], 4096)])
                .ok()
                .unwrap();
            let boundary = cx
                .multipart_boundary()
                .and_then(Boundary::new)
                .ok_or_else(|| Error::bad_request("file"))?;
            let mut files = receive_with_boundary(&uploads, &boundary, &cx.request().body)
                .map_err(|_| Error::bad_request("file"))?
                .into_files();
            let file = files
                .pop()
                .ok_or_else(|| Error::bad_request("missing file"))?;
            let bytes = file.content();
            fs::write("attachment.tmp", bytes)
                .and_then(|_| fs::rename("attachment.tmp", "attachment"))
                .map_err(|_| Error::internal("write failed"))?;
            Ok(Response::plain_text(
                &String::from_utf8(Digest::of(bytes).hex()).unwrap(),
            ))
        })
        .get_for("/attachment", guard, |_, app, route| {
            document(app, route, 41, 2)?;
            Ok(Response::new(200).body(fs::read("attachment").map_err(|_| Error::not_found())?))
        });
    let manifest = format!("{}{}", table, registration_table(builder.table()));
    (builder.build().unwrap(), policy, manifest)
}

fn snapshot() {
    let config = BackupConfig::new(
        "snapshots",
        "app",
        cascabel_deploy::BackupPolicy::new(2).ok().unwrap(),
    )
    .ok()
    .unwrap();
    let seq = Mutex::new(0);
    let perform = |op: &str, path: &str| {
        let result = request(&seq, &format!("{} {}", op, path)).map_err(|_| "rpc".to_string())?;
        if result == "ok" {
            Ok(())
        } else {
            Err("snapshot".to_string())
        }
    };
    let report = sqlite_backup_with(
        &config,
        1000,
        |p| perform("snapshot", p),
        |p| perform("verify", p),
    )
    .ok()
    .unwrap();
    restore_backup(&report.path, "restored.sqlite3")
        .ok()
        .unwrap();
}

fn main() {
    let plan = match plan() {
        Ok(plan) => plan,
        Err(_) => std::process::exit(2),
    };
    match std::env::args().nth(1).as_deref() {
        Some("--manifest") => {
            for line in plan.manifest_lines() {
                println!("{}", line);
            }
            println!("body_limit={}", BODY_LIMIT);
            println!("41 account=1 owner=1 approve=owner view=owner+manager job=delegated");
            println!("{}", routes().2);
            return;
        }
        Some("--snapshot") => {
            snapshot();
            return;
        }
        _ => {}
    }
    let coord = plan.drain_coordinator();
    // Only launched with the supervisor's inherited listener and control descriptors.
    // Control EOF or SIGTERM closes admission; the gate keeps answering `/readyz` and
    // refusing new work with 503 while admitted requests finish within drain_grace_ms.
    let result = unsafe {
        serve_supervised_production(
            &plan,
            coord,
            || {
                let (router, policy, _) = routes();
                let app = App {
                    policy,
                    sequence: Mutex::new(0),
                };
                match request(&app.sequence, "status").ok().as_deref() {
                    Some("0 0") | Some("1 1") => (),
                    _ => return Err(io::Error::other("storage")),
                }
                Ok((router, app))
            },
            None,
            true,
            Some,
        )
    };
    if result.is_err() {
        std::process::exit(1);
    }
}
