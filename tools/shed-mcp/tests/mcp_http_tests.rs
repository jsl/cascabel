//! Integration tests for the stateless Streamable HTTP MCP server (`shed-mcp`).
//!
//! Spins up a real `axum` TCP listener on a free loopback port inside `39200..=39299`
//! and speaks raw HTTP/1.1 to test protocol negotiation, all 7 read-only tools,
//! 100% byte-for-byte parity with `shed::catalog::*`, security negative cases,
//! non-leakage invariants, and snapshot validation.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use shed::catalog::{
    query_compare, query_evidence, query_example, query_explain, query_inspect, query_plan,
    query_search, render_query_response_json, render_snapshot_json, CompareEndpoint, CompareQuery,
    EvidenceQuery, ExampleQuery, ExplainQuery, InspectQuery, PlanQuery, ReviewLevel, SearchQuery,
};
use shed::catalog_fixtures::builtin_catalog_snapshot;
use shed_mcp::server::{build_router, ServerOptions, MAX_REQUEST_BODY_BYTES, MAX_RESPONSE_BYTES};
use shed_mcp::snapshot::LoadedSnapshot;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, RwLock};

const PORT_RANGE_START: u16 = 39200;
const PORT_RANGE_END: u16 = 39299;
const REF_IMPL: &str = "anthropics/rattle@3237c1496bb7";
const SYNTH_IMPL: &str = "synth/rattle-alt-llvm@0.1.0-synth";

// The binary test releases each probe socket before the child can bind.
// In-process servers may start together, but must not claim a probed port.
static PORT_SELECTION: RwLock<()> = RwLock::const_new(());

struct TestServer {
    addr: String,
    shutdown: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    async fn start() -> Self {
        let _port_guard = PORT_SELECTION.read().await;
        let mut listener = None;
        for port in PORT_RANGE_START..=PORT_RANGE_END {
            if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
                listener = Some(l);
                break;
            }
        }
        let listener = listener.expect("no free loopback port in 39200..=39299");
        let addr = listener.local_addr().unwrap().to_string();
        let snapshot = Arc::new(LoadedSnapshot::from_embedded().expect("embedded snapshot valid"));
        let app = build_router(snapshot, ServerOptions::default());
        let (tx, rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            shutdown: Some(tx),
            handle: Some(handle),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

async fn http_request(
    addr: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to test server");
    let has_host = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body.as_bytes()).await.unwrap();
    }
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf).to_string();
    let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let body = decode_chunked_if_needed(&headers, resp_body);
    HttpResponse {
        status,
        headers,
        body,
    }
}

fn decode_chunked_if_needed(headers: &HashMap<String, String>, body: &str) -> String {
    if !headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        return body.to_string();
    }
    let mut out = String::new();
    let mut rest = body;
    loop {
        let Some((len_line, after)) = rest.split_once("\r\n") else {
            break;
        };
        let len = usize::from_str_radix(len_line.trim(), 16).unwrap_or(0);
        if len == 0 || after.len() < len {
            break;
        }
        out.push_str(&after[..len]);
        rest = after[len..].strip_prefix("\r\n").unwrap_or(&after[len..]);
    }
    out
}

async fn mcp_post(addr: &str, protocol_version: Option<&str>, payload: &Value) -> HttpResponse {
    let body = serde_json::to_string(payload).unwrap();
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    if let Some(pv) = protocol_version {
        headers.push(("MCP-Protocol-Version", pv));
    }
    http_request(addr, "POST", "/mcp", &headers, &body).await
}

async fn call_tool_raw(addr: &str, id: u64, name: &str, args: Value) -> (HttpResponse, String, Value) {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": args
        }
    });
    let resp = mcp_post(addr, Some("2025-11-25"), &req).await;
    assert_eq!(resp.status, 200, "tool {name} HTTP status: {}", resp.body);
    assert!(
        resp.body.len() <= MAX_RESPONSE_BYTES,
        "tool {name} exceeded 64 KiB cap: {} bytes",
        resp.body.len()
    );
    // Guarantee zero local paths, private recipes, or credentials in every response.
    assert!(!resp.body.contains("/data/"), "leaked /data/ path in {name}");
    assert!(!resp.body.contains("/home/"), "leaked /home/ path in {name}");
    assert!(
        !resp.body.contains("private_recipe"),
        "leaked private recipe marker in {name}"
    );
    let rpc: Value = serde_json::from_str(&resp.body).expect("valid JSON-RPC response");
    assert!(
        rpc.get("error").is_none(),
        "unexpected JSON-RPC error in {name}: {rpc}"
    );
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text payload")
        .to_string();
    let wire_len = serde_json::to_string(&text).unwrap().len();
    assert!(
        text.len() <= MAX_RESPONSE_BYTES && wire_len <= MAX_RESPONSE_BYTES,
        "tool {name} exceeded 64 KiB cap (inner={}, wire={wire_len})",
        text.len()
    );
    let parsed: Value = serde_json::from_str(&text).expect("tool JSON text");
    (resp, text, parsed)
}

async fn call_tool(addr: &str, id: u64, name: &str, args: Value) -> (HttpResponse, Value) {
    let (resp, _raw, parsed) = call_tool_raw(addr, id, name, args).await;
    (resp, parsed)
}

#[tokio::test]
async fn healthz_and_protocol_negotiation() {
    let server = TestServer::start().await;

    // Health check returns ok + immutable snapshot digest.
    let hz = http_request(&server.addr, "GET", "/healthz", &[], "").await;
    assert_eq!(hz.status, 200);
    let hz_json: Value = serde_json::from_str(&hz.body).unwrap();
    assert_eq!(hz_json["status"], "ok");
    assert_eq!(hz_json["snapshot_sha256"].as_str().unwrap().len(), 64);

    // Negotiate 2025-11-25.
    let init_2025_11 = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "0.1.0" }
        }
    });
    let r1 = mcp_post(&server.addr, None, &init_2025_11).await;
    assert_eq!(r1.status, 200, "init 2025-11-25 failed: {}", r1.body);
    assert!(
        r1.headers.get("mcp-session-id").is_none(),
        "stateless mode must not emit Mcp-Session-Id"
    );
    let j1: Value = serde_json::from_str(&r1.body).unwrap();
    assert_eq!(j1["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(j1["result"]["serverInfo"]["name"], "shed-mcp");
    assert_eq!(j1["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));

    // notifications/initialized -> 202 Accepted.
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let rn = mcp_post(&server.addr, Some("2025-11-25"), &notif).await;
    assert_eq!(rn.status, 202);

    // Negotiate 2025-03-26 as well.
    let init_2025_03 = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-client-legacy", "version": "0.1.0" }
        }
    });
    let r2 = mcp_post(&server.addr, None, &init_2025_03).await;
    assert_eq!(r2.status, 200, "init 2025-03-26 failed: {}", r2.body);
    let j2: Value = serde_json::from_str(&r2.body).unwrap();
    assert_eq!(j2["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(j2["result"]["serverInfo"]["name"], "shed-mcp");
    assert_eq!(j2["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));

    // tools/list returns exact 7 read-only tools.
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/list",
        "params": {}
    });
    let rl = mcp_post(&server.addr, Some("2025-11-25"), &list_req).await;
    assert_eq!(rl.status, 200);
    let jl: Value = serde_json::from_str(&rl.body).unwrap();
    let mut names: Vec<&str> = jl["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "compare",
            "evidence",
            "example",
            "explain",
            "inspect",
            "plan",
            "search",
            "shed_compare_contracts",
            "shed_contracts",
            "shed_gaps"
        ]
    );
}

#[tokio::test]
async fn all_seven_tools_positive_and_negative_matrix() {
    let server = TestServer::start().await;

    // 1. search: csv-export Linux match
    let (_, s_ok) = call_tool(
        &server.addr,
        10,
        "search",
        json!({ "capability": "csv-export", "target_platform": "x86_64-linux" }),
    )
    .await;
    assert_eq!(s_ok["outcome"], "ok");
    assert_eq!(s_ok["data"]["results"][0]["package_id"], "shed/csv");
    assert_eq!(s_ok["proof_scope"]["approved_for_use"], false);

    // 1b. search: csv-import unsupported_capability
    let (_, s_unsup) = call_tool(
        &server.addr,
        11,
        "search",
        json!({ "capability": "csv-import" }),
    )
    .await;
    assert_eq!(s_unsup["outcome"], "no_match");
    assert_eq!(s_unsup["reason"], "unsupported_capability");
    assert_eq!(
        s_unsup["data"]["rejected_candidates"][0]["package_id"],
        "shed/csv"
    );

    // 1c. search: parquet-import unknown_capability
    let (_, s_unk) = call_tool(
        &server.addr,
        12,
        "search",
        json!({ "capability": "parquet-import" }),
    )
    .await;
    assert_eq!(s_unk["outcome"], "no_match");
    assert_eq!(s_unk["reason"], "unknown_capability");
    assert_eq!(
        s_unk["data"]["rejected_candidates"].as_array().unwrap().len(),
        0
    );

    // 1d. search: csv-export Windows platform_gap (no inheritance from Linux!)
    let (_, s_win) = call_tool(
        &server.addr,
        13,
        "search",
        json!({ "capability": "csv-export", "target_platform": "x86_64-windows" }),
    )
    .await;
    assert_eq!(s_win["outcome"], "blocked");
    assert_eq!(s_win["reason"], "missing_evidence");
    assert_eq!(s_win["data"]["platform_gap"], true);

    // 1e. search: shed/civil never appears in public search
    let (_, s_civ) = call_tool(&server.addr, 14, "search", json!({ "query": "civil" })).await;
    assert_eq!(s_civ["data"]["results"].as_array().unwrap().len(), 0);

    // 2. inspect: shed/csv, demo/mini-report, shed/nonexistent, and unlisted shed/civil (identical!)
    let (_, i_csv) =
        call_tool(&server.addr, 20, "inspect", json!({ "package_id": "shed/csv" })).await;
    assert_eq!(i_csv["outcome"], "ok");
    assert_eq!(i_csv["catalog_mode"], "fixture-demo");
    assert_eq!(i_csv["admission_authoritative"], false);
    assert!(i_csv["data"]["review_level"].is_null());
    assert_eq!(i_csv["data"]["illustrative_review_level"], "Tested");
    assert_eq!(i_csv["data"]["admitted"], false);
    assert_eq!(i_csv["data"]["listed"], false);
    assert_eq!(i_csv["data"]["fixture"], true);
    assert_eq!(i_csv["data"]["grounded_in_real_inputs"], true);
    assert_eq!(i_csv["data"]["source_pin"]["contract_items"], 14);

    let (_, i_mini) = call_tool(
        &server.addr,
        21,
        "inspect",
        json!({ "package_id": "demo/mini-report", "version": "0.1.0", "include_synthetic": true }),
    )
    .await;
    assert_eq!(i_mini["outcome"], "ok");
    assert_eq!(i_mini["data"]["synthetic"], true);
    assert_eq!(i_mini["data"]["private_helper_count"], 4);

    let (_, raw_none, i_none) = call_tool_raw(
        &server.addr,
        22,
        "inspect",
        json!({ "package_id": "shed/nonexistent" }),
    )
    .await;
    let (_, raw_civil, i_civil) = call_tool_raw(
        &server.addr,
        23,
        "inspect",
        json!({ "package_id": "shed/civil" }),
    )
    .await;
    assert_eq!(i_none["outcome"], "not_found");
    assert_eq!(i_civil, i_none);
    assert_eq!(
        raw_civil, raw_none,
        "unlisted and nonexistent must be byte-identical"
    );

    // 3. example: shed/csv 107 B checked example + formula handling
    let (_, ex_csv) = call_tool(
        &server.addr,
        30,
        "example",
        json!({ "package_id": "shed/csv", "version": "0.1.0", "export": "csv" }),
    )
    .await;
    assert_eq!(ex_csv["outcome"], "ok");
    assert_eq!(ex_csv["data"]["expected_output_bytes_len"], 107);
    assert_eq!(
        ex_csv["data"]["expected_output_sha256"],
        "13b0d3a90d2e2710807c5a3e572b0be46642a579aae37ad76a25141973b89a61"
    );
    assert!(ex_csv["data"]["source_code"]
        .as_str()
        .unwrap()
        .contains("formula_risk"));

    // 3b. example: private helper blocked (requires explicit include_synthetic=true for demo/mini-report)
    let (_, ex_priv) = call_tool(
        &server.addr,
        31,
        "example",
        json!({ "package_id": "demo/mini-report", "version": "0.1.0", "export": "shared_fmt", "include_synthetic": true }),
    )
    .await;
    assert_eq!(ex_priv["outcome"], "blocked");
    assert_eq!(ex_priv["reason"], "private_export");

    // 4. evidence: shed/csv, demo/mini-report private helpers visible, synth compile-only & missing checker
    let (_, ev_csv) =
        call_tool(&server.addr, 40, "evidence", json!({ "package_id": "shed/csv" })).await;
    assert_eq!(ev_csv["outcome"], "ok");
    assert_eq!(ev_csv["data"]["verdicts"]["contract_check"], "pass");

    let (_, ev_mini) = call_tool(
        &server.addr,
        41,
        "evidence",
        json!({ "package_id": "demo/mini-report", "version": "0.1.0", "include_synthetic": true }),
    )
    .await;
    assert_eq!(
        ev_mini["data"]["private_helper_closure"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    let (_, ev_synth) = call_tool(
        &server.addr,
        42,
        "evidence",
        json!({ "package_id": "shed/csv", "version": "0.1.0", "impl_id": SYNTH_IMPL, "target_platform": "x86_64-linux", "include_synthetic": true }),
    )
    .await;
    assert_eq!(ev_synth["data"]["missing_checker"], true);
    assert_eq!(ev_synth["data"]["verdicts"]["parse_build"], "pass");
    assert_eq!(ev_synth["data"]["verdicts"]["contract_check"], "unsupported");
    assert!(ev_synth["data"]["checker_id"].is_null());

    // 5. compare: demo/mini-report 0.1.0 -> 0.1.1 helper invalidation
    let (_, cmp_helper) = call_tool(
        &server.addr,
        50,
        "compare",
        json!({ "package_id": "demo/mini-report", "from_version": "0.1.0", "to_version": "0.1.1", "include_synthetic": true }),
    )
    .await;
    assert_eq!(cmp_helper["outcome"], "ok");
    assert_eq!(cmp_helper["data"]["helper_only_invalidation"], true);
    assert_eq!(cmp_helper["data"]["changed_private_helpers"], json!(["shared_fmt"]));

    // 5b. compare: shed/money reference vs synth behavioral diff
    let (_, cmp_impl) = call_tool(
        &server.addr,
        51,
        "compare",
        json!({
            "package_id": "shed/money",
            "from_version": "0.1.0",
            "impl_a": REF_IMPL,
            "impl_b": SYNTH_IMPL,
            "target_platform": "x86_64-linux",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(cmp_impl["data"]["behavioral_divergence"], true);
    assert_eq!(cmp_impl["data"]["missing_checker_right"], true);
    assert_eq!(cmp_impl["data"]["verdict_diffs"]["contract_check"]["left"], "pass");
    assert_eq!(cmp_impl["data"]["verdict_diffs"]["contract_check"]["right"], "unsupported");
    assert_eq!(cmp_impl["data"]["verdict_diffs"]["behavioral_parity"]["right"], "fail");

    // 6. plan: shed/csv ok, shed/xlsx blocked on shed/civil
    let (_, p_csv) = call_tool(&server.addr, 60, "plan", json!({ "package_id": "shed/csv" })).await;
    assert_eq!(p_csv["outcome"], "ok");
    assert_eq!(p_csv["proof_scope"]["approved_for_use"], false);

    let (_, p_xlsx) =
        call_tool(&server.addr, 61, "plan", json!({ "package_id": "shed/xlsx" })).await;
    assert_eq!(p_xlsx["outcome"], "blocked");
    assert_eq!(p_xlsx["reason"], "human_review_required");
    assert_eq!(
        p_xlsx["data"]["shortest_path"],
        json!(["shed/xlsx", "shed/civil"])
    );

    // 7. explain: shed/xlsx -> shed/civil hold, shed/csv Windows gap, direct shed/civil not_found
    let (_, ex_xlsx) =
        call_tool(&server.addr, 70, "explain", json!({ "package_id": "shed/xlsx" })).await;
    assert_eq!(ex_xlsx["outcome"], "blocked");
    assert_eq!(ex_xlsx["reason"], "human_review_required");
    assert_eq!(
        ex_xlsx["data"]["shortest_path"],
        json!(["shed/xlsx", "shed/civil"])
    );
    assert_eq!(ex_xlsx["next_action"]["requires_human"], true);

    let (_, ex_win) = call_tool(
        &server.addr,
        71,
        "explain",
        json!({ "package_id": "shed/csv", "target_platform": "x86_64-windows" }),
    )
    .await;
    assert_eq!(ex_win["outcome"], "blocked");
    assert_eq!(ex_win["data"]["platform_gap"], true);

    let (_, ex_civ) =
        call_tool(&server.addr, 72, "explain", json!({ "package_id": "shed/civil" })).await;
    assert_eq!(ex_civ["outcome"], "not_found");
    assert_eq!(ex_civ["reason"], "not_found");
}

#[tokio::test]
async fn cli_engine_vs_mcp_byte_for_byte_parity_all_seven_tools() {
    let server = TestServer::start().await;
    let snap = builtin_catalog_snapshot();
    snap.validate().expect("built-in snapshot valid");

    let cases: Vec<(&str, &str, Value, String)> = vec![
        // search
        (
            "search_csv_export_linux",
            "search",
            json!({ "capability": "csv-export", "target_platform": "x86_64-linux" }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    capability: Some("csv-export".into()),
                    target_platform: Some("x86_64-linux".into()),
                    ..SearchQuery::default()
                },
            )),
        ),
        (
            "search_csv_export_windows_gap",
            "search",
            json!({ "capability": "csv-export", "target_platform": "x86_64-windows" }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    capability: Some("csv-export".into()),
                    target_platform: Some("x86_64-windows".into()),
                    ..SearchQuery::default()
                },
            )),
        ),
        (
            "search_csv_import_unsupported",
            "search",
            json!({ "capability": "csv-import" }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    capability: Some("csv-import".into()),
                    ..SearchQuery::default()
                },
            )),
        ),
        (
            "search_parquet_import_unknown",
            "search",
            json!({ "capability": "parquet-import" }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    capability: Some("parquet-import".into()),
                    ..SearchQuery::default()
                },
            )),
        ),
        (
            "search_civil_hidden",
            "search",
            json!({ "query": "civil", "include_synthetic": true }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    query: Some("civil".into()),
                    include_synthetic: true,
                    ..SearchQuery::default()
                },
            )),
        ),
        (
            "search_default_excludes_synthetic",
            "search",
            json!({ "query": "mini-report" }),
            render_query_response_json(&query_search(
                &snap,
                &SearchQuery {
                    query: Some("mini-report".into()),
                    include_synthetic: false,
                    ..SearchQuery::default()
                },
            )),
        ),
        // inspect
        (
            "inspect_csv",
            "inspect",
            json!({ "package_id": "shed/csv", "version": "0.1.0" }),
            render_query_response_json(&query_inspect(
                &snap,
                &InspectQuery {
                    package_id: "shed/csv".into(),
                    version: Some("0.1.0".into()),
                    include_synthetic: false,
                },
            )),
        ),
        (
            "inspect_xlsx",
            "inspect",
            json!({ "package_id": "shed/xlsx" }),
            render_query_response_json(&query_inspect(
                &snap,
                &InspectQuery {
                    package_id: "shed/xlsx".into(),
                    version: None,
                    include_synthetic: false,
                },
            )),
        ),
        (
            "inspect_civil_unlisted",
            "inspect",
            json!({ "package_id": "shed/civil" }),
            render_query_response_json(&query_inspect(
                &snap,
                &InspectQuery {
                    package_id: "shed/civil".into(),
                    version: None,
                    include_synthetic: false,
                },
            )),
        ),
        (
            "inspect_nonexistent",
            "inspect",
            json!({ "package_id": "shed/nonexistent" }),
            render_query_response_json(&query_inspect(
                &snap,
                &InspectQuery {
                    package_id: "shed/nonexistent".into(),
                    version: None,
                    include_synthetic: false,
                },
            )),
        ),
        // example
        (
            "example_csv_107b",
            "example",
            json!({ "package_id": "shed/csv", "version": "0.1.0", "export": "csv" }),
            render_query_response_json(&query_example(
                &snap,
                &ExampleQuery {
                    package_id: "shed/csv".into(),
                    version: Some("0.1.0".into()),
                    export: Some("csv".into()),
                    include_synthetic: false,
                },
            )),
        ),
        (
            "example_private_helper_blocked",
            "example",
            json!({ "package_id": "demo/mini-report", "version": "0.1.0", "export": "shared_fmt", "include_synthetic": true }),
            render_query_response_json(&query_example(
                &snap,
                &ExampleQuery {
                    package_id: "demo/mini-report".into(),
                    version: Some("0.1.0".into()),
                    export: Some("shared_fmt".into()),
                    include_synthetic: true,
                },
            )),
        ),
        (
            "example_xlsx_missing",
            "example",
            json!({ "package_id": "shed/xlsx" }),
            render_query_response_json(&query_example(
                &snap,
                &ExampleQuery {
                    package_id: "shed/xlsx".into(),
                    version: None,
                    export: None,
                    include_synthetic: false,
                },
            )),
        ),
        // evidence
        (
            "evidence_mini_report",
            "evidence",
            json!({ "package_id": "demo/mini-report", "version": "0.1.0", "include_synthetic": true }),
            render_query_response_json(&query_evidence(
                &snap,
                &EvidenceQuery {
                    package_id: "demo/mini-report".into(),
                    version: Some("0.1.0".into()),
                    impl_id: None,
                    target_platform: None,
                    include_synthetic: true,
                },
            )),
        ),
        (
            "evidence_synth_compile_only",
            "evidence",
            json!({ "package_id": "shed/csv", "version": "0.1.0", "impl_id": SYNTH_IMPL, "target_platform": "x86_64-linux", "include_synthetic": true }),
            render_query_response_json(&query_evidence(
                &snap,
                &EvidenceQuery {
                    package_id: "shed/csv".into(),
                    version: Some("0.1.0".into()),
                    impl_id: Some(SYNTH_IMPL.into()),
                    target_platform: Some("x86_64-linux".into()),
                    include_synthetic: true,
                },
            )),
        ),
        (
            "evidence_csv_windows_gap",
            "evidence",
            json!({ "package_id": "shed/csv", "target_platform": "x86_64-windows" }),
            render_query_response_json(&query_evidence(
                &snap,
                &EvidenceQuery {
                    package_id: "shed/csv".into(),
                    version: None,
                    impl_id: None,
                    target_platform: Some("x86_64-windows".into()),
                    include_synthetic: false,
                },
            )),
        ),
        // compare (version diff & impl diff)
        (
            "compare_mini_report_version_diff",
            "compare",
            json!({ "package_id": "demo/mini-report", "from_version": "0.1.0", "to_version": "0.1.1", "include_synthetic": true }),
            render_query_response_json(&query_compare(
                &snap,
                &CompareQuery::VersionDiff {
                    package_id: "demo/mini-report".into(),
                    from_version: "0.1.0".into(),
                    to_version: "0.1.1".into(),
                    include_synthetic: true,
                },
            )),
        ),
        (
            "compare_money_impl_diff",
            "compare",
            json!({
                "package_id": "shed/money",
                "from_version": "0.1.0",
                "impl_a": REF_IMPL,
                "impl_b": SYNTH_IMPL,
                "target_platform": "x86_64-linux",
                "include_synthetic": true
            }),
            render_query_response_json(&query_compare(
                &snap,
                &CompareQuery::ImplDiff {
                    left: CompareEndpoint {
                        package_id: "shed/money".into(),
                        version: Some("0.1.0".into()),
                        impl_id: Some(REF_IMPL.into()),
                        target_platform: Some("x86_64-linux".into()),
                    },
                    right: CompareEndpoint {
                        package_id: "shed/money".into(),
                        version: Some("0.1.0".into()),
                        impl_id: Some(SYNTH_IMPL.into()),
                        target_platform: Some("x86_64-linux".into()),
                    },
                    include_synthetic: true,
                },
            )),
        ),
        // plan
        (
            "plan_csv_ok",
            "plan",
            json!({ "package_id": "shed/csv" }),
            render_query_response_json(&query_plan(
                &snap,
                &PlanQuery {
                    package_id: "shed/csv".into(),
                    version: None,
                    target_platform: None,
                    impl_id: None,
                    include_synthetic: false,
                },
            )),
        ),
        (
            "plan_xlsx_blocked_civil",
            "plan",
            json!({ "package_id": "shed/xlsx" }),
            render_query_response_json(&query_plan(
                &snap,
                &PlanQuery {
                    package_id: "shed/xlsx".into(),
                    version: None,
                    target_platform: None,
                    impl_id: None,
                    include_synthetic: false,
                },
            )),
        ),
        // explain
        (
            "explain_xlsx_blocked_civil",
            "explain",
            json!({ "package_id": "shed/xlsx" }),
            render_query_response_json(&query_explain(
                &snap,
                &ExplainQuery {
                    package_id: "shed/xlsx".into(),
                    version: None,
                    target_platform: None,
                    impl_id: None,
                    include_synthetic: false,
                },
            )),
        ),
        (
            "explain_csv_windows_gap",
            "explain",
            json!({ "package_id": "shed/csv", "target_platform": "x86_64-windows" }),
            render_query_response_json(&query_explain(
                &snap,
                &ExplainQuery {
                    package_id: "shed/csv".into(),
                    version: None,
                    target_platform: Some("x86_64-windows".into()),
                    impl_id: None,
                    include_synthetic: false,
                },
            )),
        ),
        (
            "explain_money_synth_divergence",
            "explain",
            json!({ "package_id": "shed/money", "version": "0.1.0", "impl_id": SYNTH_IMPL, "target_platform": "x86_64-linux", "include_synthetic": true }),
            render_query_response_json(&query_explain(
                &snap,
                &ExplainQuery {
                    package_id: "shed/money".into(),
                    version: Some("0.1.0".into()),
                    target_platform: Some("x86_64-linux".into()),
                    impl_id: Some(SYNTH_IMPL.into()),
                    include_synthetic: true,
                },
            )),
        ),
        (
            "explain_civil_not_found",
            "explain",
            json!({ "package_id": "shed/civil" }),
            render_query_response_json(&query_explain(
                &snap,
                &ExplainQuery {
                    package_id: "shed/civil".into(),
                    version: None,
                    target_platform: None,
                    impl_id: None,
                    include_synthetic: false,
                },
            )),
        ),
    ];

    for (idx, (label, tool, args, expected_json)) in cases.into_iter().enumerate() {
        let (_resp, actual_text, parsed) =
            call_tool_raw(&server.addr, 200 + idx as u64, tool, args).await;
        assert_eq!(
            actual_text, expected_json,
            "CLI <-> MCP byte-for-byte parity mismatch on case '{label}' (tool '{tool}')"
        );
        assert_synthetic_truthfulness(label, &parsed);
    }
}

fn scan_synthetic_value(
    val: &Value,
    path: &str,
    found_flags: &mut Vec<String>,
    found_strs: &mut Vec<String>,
) {
    match val {
        Value::String(s) => {
            if s.contains("synth/rattle-alt-llvm") || s.contains("demo/mini-report") {
                found_strs.push(format!("{path}={s}"));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                scan_synthetic_value(item, &format!("{path}[{i}]"), found_flags, found_strs);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                let child = format!("{path}.{k}");
                if k == "synthetic" && v == &Value::Bool(true) {
                    found_flags.push(child.clone());
                }
                scan_synthetic_value(v, &child, found_flags, found_strs);
            }
        }
        _ => {}
    }
}

fn assert_synthetic_truthfulness(label: &str, parsed: &Value) {
    let synthetic_included = parsed["synthetic_included"]
        .as_bool()
        .unwrap_or_else(|| panic!("{label}: missing boolean top-level synthetic_included: {parsed}"));
    let mut found_flags = Vec::new();
    let mut found_strs = Vec::new();
    scan_synthetic_value(parsed, "$", &mut found_flags, &mut found_strs);
    if !synthetic_included {
        assert!(
            found_flags.is_empty(),
            "{label}: synthetic_included=false but nested synthetic=true at {found_flags:?}"
        );
        assert!(
            found_strs.is_empty(),
            "{label}: synthetic_included=false but synthetic identifier leaked at {found_strs:?}"
        );
    } else {
        assert!(
            !found_flags.is_empty(),
            "{label}: synthetic_included=true but no nested object labeled synthetic=true"
        );
    }
}

#[tokio::test]
async fn mcp_recursive_synthetic_truthfulness_all_seven_tools() {
    let server = TestServer::start().await;

    let default_cases = vec![
        ("search_default", "search", json!({})),
        ("search_mini_hidden", "search", json!({ "query": "mini-report" })),
        ("inspect_csv", "inspect", json!({ "package_id": "shed/csv" })),
        ("inspect_money", "inspect", json!({ "package_id": "shed/money" })),
        ("inspect_xlsx", "inspect", json!({ "package_id": "shed/xlsx" })),
        ("inspect_mini_hidden", "inspect", json!({ "package_id": "demo/mini-report" })),
        ("example_csv", "example", json!({ "package_id": "shed/csv" })),
        ("example_mini_hidden", "example", json!({ "package_id": "demo/mini-report" })),
        ("evidence_csv", "evidence", json!({ "package_id": "shed/csv" })),
        ("evidence_money", "evidence", json!({ "package_id": "shed/money" })),
        ("evidence_xlsx", "evidence", json!({ "package_id": "shed/xlsx" })),
        ("evidence_mini_hidden", "evidence", json!({ "package_id": "demo/mini-report" })),
        ("compare_mini_hidden", "compare", json!({ "package_id": "demo/mini-report", "from_version": "0.1.0", "to_version": "0.1.1" })),
        ("plan_csv", "plan", json!({ "package_id": "shed/csv" })),
        ("plan_money", "plan", json!({ "package_id": "shed/money" })),
        ("plan_xlsx", "plan", json!({ "package_id": "shed/xlsx" })),
        ("explain_csv", "explain", json!({ "package_id": "shed/csv" })),
        ("explain_money", "explain", json!({ "package_id": "shed/money" })),
        ("explain_xlsx", "explain", json!({ "package_id": "shed/xlsx" })),
    ];
    for (idx, (label, tool, args)) in default_cases.into_iter().enumerate() {
        let (_, parsed) = call_tool(&server.addr, 300 + idx as u64, tool, args).await;
        assert_synthetic_truthfulness(label, &parsed);
        assert_eq!(parsed["synthetic_included"], false, "{label}: expected false");
    }

    // Explicit synthetic impl_id without include_synthetic=true must be refused.
    let refuse_cases = vec![
        ("refuse_search", "search", json!({ "impl_id": SYNTH_IMPL })),
        ("refuse_evidence", "evidence", json!({ "package_id": "shed/csv", "impl_id": SYNTH_IMPL })),
        ("refuse_compare", "compare", json!({ "package_id": "shed/money", "impl_a": REF_IMPL, "impl_b": SYNTH_IMPL })),
        ("refuse_plan", "plan", json!({ "package_id": "shed/csv", "impl_id": SYNTH_IMPL })),
        ("refuse_explain", "explain", json!({ "package_id": "shed/money", "impl_id": SYNTH_IMPL })),
    ];
    for (idx, (label, tool, args)) in refuse_cases.into_iter().enumerate() {
        let (_, parsed) = call_tool(&server.addr, 350 + idx as u64, tool, args).await;
        assert_eq!(parsed["outcome"], "invalid_request", "{label}: {parsed}");
        assert_eq!(parsed["reason"], "invalid_argument", "{label}: {parsed}");
        assert_synthetic_truthfulness(label, &parsed);
    }

    // Explicit opt-in sets synthetic_included=true and labels synthetic entries.
    let optin_cases = vec![
        ("inspect_csv_optin", "inspect", json!({ "package_id": "shed/csv", "include_synthetic": true })),
        ("inspect_money_optin", "inspect", json!({ "package_id": "shed/money", "include_synthetic": true })),
        ("inspect_xlsx_optin", "inspect", json!({ "package_id": "shed/xlsx", "include_synthetic": true })),
        ("inspect_mini_optin", "inspect", json!({ "package_id": "demo/mini-report", "include_synthetic": true })),
        ("evidence_synth_optin", "evidence", json!({ "package_id": "shed/csv", "impl_id": SYNTH_IMPL, "include_synthetic": true })),
        ("compare_synth_optin", "compare", json!({ "package_id": "shed/money", "impl_a": REF_IMPL, "impl_b": SYNTH_IMPL, "include_synthetic": true })),
        ("plan_synth_optin", "plan", json!({ "package_id": "shed/csv", "impl_id": SYNTH_IMPL, "include_synthetic": true })),
        ("explain_synth_optin", "explain", json!({ "package_id": "shed/money", "impl_id": SYNTH_IMPL, "include_synthetic": true })),
        ("search_synth_ok_optin", "search", json!({ "capability": "csv-export", "impl_id": SYNTH_IMPL, "include_synthetic": true })),
        ("search_synth_windows_gap_optin", "search", json!({ "capability": "csv-export", "target_platform": "x86_64-windows", "impl_id": SYNTH_IMPL, "include_synthetic": true })),
    ];
    for (idx, (label, tool, args)) in optin_cases.into_iter().enumerate() {
        let (_, parsed) = call_tool(&server.addr, 400 + idx as u64, tool, args).await;
        assert_synthetic_truthfulness(label, &parsed);
        assert_eq!(parsed["synthetic_included"], true, "{label}: expected true");
    }
}

#[tokio::test]
async fn negative_security_and_transport_guardrails() {
    let server = TestServer::start().await;
    let init_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "sec-test", "version": "0.1.0" }
        }
    }))
    .unwrap();

    // Disallowed Host -> 403
    let r_host = http_request(
        &server.addr,
        "POST",
        "/mcp",
        &[
            ("Host", "evil.example"),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ],
        &init_body,
    )
    .await;
    assert_eq!(r_host.status, 403, "expected 403 for evil Host");

    // Disallowed Origin -> 403
    let r_origin = http_request(
        &server.addr,
        "POST",
        "/mcp",
        &[
            ("Origin", "https://evil.example"),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ],
        &init_body,
    )
    .await;
    assert_eq!(r_origin.status, 403, "expected 403 for evil Origin");

    // GET /mcp and DELETE /mcp -> 405
    let r_get = http_request(&server.addr, "GET", "/mcp", &[], "").await;
    assert_eq!(r_get.status, 405, "expected 405 for GET /mcp");
    let r_del = http_request(&server.addr, "DELETE", "/mcp", &[], "").await;
    assert_eq!(r_del.status, 405, "expected 405 for DELETE /mcp");

    // Oversized body (> 16 KiB) -> 413
    let big_pad = "a".repeat(MAX_REQUEST_BODY_BYTES + 1024);
    let big_body = format!(
        r#"{{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{{"name":"search","arguments":{{"query":"{big_pad}"}}}}}}"#
    );
    let r_big = http_request(
        &server.addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ],
        &big_body,
    )
    .await;
    assert_eq!(r_big.status, 413, "expected 413 for >16 KiB body");

    // Path and URL injection -> structured invalid_argument
    for bad in ["/etc/passwd", "../Shed.toml", "https://evil.example/pkg"] {
        let (_, resp) = call_tool(&server.addr, 90, "inspect", json!({ "package_id": bad })).await;
        assert_eq!(resp["outcome"], "invalid_request", "bad input {bad}");
        assert_eq!(resp["reason"], "invalid_argument", "bad input {bad}");
    }

    // Unknown JSON key (deny_unknown_fields) rejected at MCP parameter layer.
    let bad_key = json!({
        "jsonrpc": "2.0",
        "id": 91,
        "method": "tools/call",
        "params": {
            "name": "inspect",
            "arguments": { "package_id": "shed/csv", "path": "/etc/passwd" }
        }
    });
    let r_key = mcp_post(&server.addr, Some("2025-11-25"), &bad_key).await;
    let j_key: Value = serde_json::from_str(&r_key.body).unwrap();
    assert!(
        j_key.get("error").is_some() || j_key["result"]["isError"] == true,
        "expected rejection for unknown field 'path': {j_key}"
    );
}

#[test]
fn snapshot_rejects_disallowed_review_badge() {
    let bad = include_str!("../fixtures/catalog-snapshot.v1.json").replace(
        "\"illustrative_review_level\": \"Tested\"",
        "\"illustrative_review_level\": \"Gold\"",
    );
    assert!(LoadedSnapshot::from_json_str(&bad).is_err());
}

fn free_loopback_port() -> u16 {
    for port in PORT_RANGE_START..=PORT_RANGE_END {
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            let p = l.local_addr().unwrap().port();
            drop(l);
            return p;
        }
    }
    panic!("no free loopback port in 39200..=39299");
}

async fn wait_for_healthz(addr: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(addr).await.is_ok() {
            let hz = http_request(addr, "GET", "/healthz", &[], "").await;
            if hz.status == 200 {
                return serde_json::from_str(&hz.body).expect("valid healthz JSON");
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for {addr}/healthz");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn scratch_file(name: &str, content: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join("shed-mcp-tests");
    std::fs::create_dir_all(&base).expect("create test scratch dir");
    let path = base.join(name);
    std::fs::write(&path, content).expect("write scratch snapshot");
    path
}

fn build_valid_minimal_public_snapshot_json() -> String {
    use shed::catalog::{EvidenceKind, EvidenceRecord, VerdictState};

    let demo = builtin_catalog_snapshot();
    let rules_digest = "a".repeat(64);
    let assumptions_digest = "b".repeat(64);
    let tree_sha = "c".repeat(64);
    let closure_sha = "d".repeat(64);

    let mut pub_snap = demo.to_public_projection();
    let mut ref_imp = demo.find_implementation(REF_IMPL).unwrap().clone();
    ref_imp.rules_digest = Some(rules_digest.clone());
    ref_imp.assumptions_digest = Some(assumptions_digest.clone());
    pub_snap.reference_impl_id = ref_imp.impl_id.clone();
    pub_snap.implementations = vec![ref_imp.clone()];

    // Strictly synthetic acceptance record for integration test only.
    let mut pkg = demo
        .packages
        .iter()
        .find(|p| p.package_id == "shed/csv")
        .unwrap()
        .clone();
    pkg.package_id = "acme/sample-csv".into();
    pkg.admitted = true;
    pkg.listed = true;
    pkg.demo_visible = false;
    pkg.fixture = false;
    pkg.synthetic = false;
    pkg.review_level = Some(ReviewLevel::Tested);
    pkg.illustrative_review_level = None;
    pkg.admission_evidence_ref = Some("ev-test-adm".into());
    pkg.attributes.maintainer.display = "Acme Test Maintainer".into();
    pkg.attributes.maintainer.consent_recorded = true;
    pkg.source_pin.tree_sha256 = Some(tree_sha.clone());
    pkg.source_pin.closure_sha256 = Some(closure_sha.clone());
    let archive_sha = pkg.source_pin.archive_sha256.clone().unwrap();
    pkg.evidence_summary.evidence_refs = vec!["ev-test-build".into(), "ev-test-ai".into()];
    pkg.implementations.retain(|r| !r.synthetic);
    pkg.implementations[0].rules_digest = Some(rules_digest.clone());
    pkg.implementations[0].assumptions_digest = Some(assumptions_digest.clone());
    pkg.implementations[0].verdicts.run = VerdictState::Pass;
    pkg.implementations[0].verdicts.contract_check = VerdictState::Untested;
    pkg.implementations[0].evidence_refs = vec!["ev-test-build".into()];
    pkg.examples.retain(|e| !e.synthetic);
    for ex in &mut pkg.examples {
        ex.package_id = "acme/sample-csv".into();
    }

    let make_ev = |id: &str, kind: EvidenceKind, with_impl: bool| EvidenceRecord {
        evidence_id: id.into(),
        kind,
        package_id: pkg.package_id.clone(),
        version: pkg.version.clone(),
        source_pin_revision: pkg.source_pin.revision.clone(),
        source_pin_tree_sha256: tree_sha.clone(),
        source_pin_subdir: pkg.source_pin.subdir.clone(),
        archive_sha256: archive_sha.clone(),
        closure_sha256: closure_sha.clone(),
        impl_id: if with_impl {
            Some(ref_imp.impl_id.clone())
        } else {
            None
        },
        impl_revision: if with_impl {
            Some(ref_imp.revision.clone())
        } else {
            None
        },
        impl_binary_sha256: if with_impl {
            Some(ref_imp.binary_sha256.clone())
        } else {
            None
        },
        impl_flags: if with_impl {
            ref_imp.flags.clone()
        } else {
            Vec::new()
        },
        rules_digest: if with_impl {
            Some(rules_digest.clone())
        } else {
            None
        },
        assumptions_digest: if with_impl {
            Some(assumptions_digest.clone())
        } else {
            None
        },
        target_triple: if with_impl {
            Some(ref_imp.target_triple.clone())
        } else {
            None
        },
        checker_id: None,
        checker_version: None,
        result: VerdictState::Pass,
        digest_sha256: "e".repeat(64),
        synthetic: false,
    };
    pub_snap.evidence_records = vec![
        make_ev("ev-test-adm", EvidenceKind::HumanAdmission, false),
        make_ev("ev-test-build", EvidenceKind::BuildTest, true),
        make_ev("ev-test-ai", EvidenceKind::AiReview, false),
    ];
    pub_snap.packages.push(pkg);
    pub_snap.validate().expect("valid public test snapshot");
    render_snapshot_json(&pub_snap)
}

#[tokio::test]
async fn binary_fail_closed_public_mode_vs_demo_mode() {
    use shed::catalog::{CatalogMode, ReleaseAvailability};
    use shed::catalog_io::empty_snapshot;

    let bin = env!("CARGO_BIN_EXE_shed-mcp");

    // 1. Default (public mode) with no --snapshot MUST fail closed.
    let out_missing = Command::new(bin)
        .output()
        .expect("run shed-mcp with no args");
    assert!(
        !out_missing.status.success(),
        "expected non-zero exit when public mode lacks --snapshot"
    );
    let stderr_missing = String::from_utf8_lossy(&out_missing.stderr);
    assert!(
        stderr_missing.contains("public mode requires --snapshot"),
        "unexpected stderr: {stderr_missing}"
    );

    // 2. Public mode given a fixture-demo snapshot MUST fail closed.
    let demo_path = scratch_file(
        "demo-snapshot-reject.json",
        include_str!("../fixtures/catalog-snapshot.v1.json"),
    );
    let out_demo_in_pub = Command::new(bin)
        .args(["--mode", "public", "--snapshot", demo_path.to_str().unwrap()])
        .output()
        .expect("run shed-mcp public mode with demo snapshot");
    assert!(
        !out_demo_in_pub.status.success(),
        "expected non-zero exit when public mode receives fixture-demo snapshot"
    );
    let stderr_dip = String::from_utf8_lossy(&out_demo_in_pub.stderr);
    assert!(
        stderr_dip.contains("fixture-demo"),
        "unexpected stderr: {stderr_dip}"
    );

    // 2b. Public mode given a valid empty snapshot (0 packages) serves /healthz=200
    //     and fails closed on /readyz with 503 empty_public_catalog.
    let empty_pub = empty_snapshot(
        CatalogMode::PublicDeployed,
        "empty-pub-test",
        "2026-12-20T00:00:00Z",
    );
    let empty_path = scratch_file("public-snapshot-empty.json", &render_snapshot_json(&empty_pub));
    let _port_guard = PORT_SELECTION.write().await;
    let empty_port = free_loopback_port();
    let empty_addr = format!("127.0.0.1:{empty_port}");
    let mut empty_child = Command::new(bin)
        .args([
            "--mode",
            "public",
            "--snapshot",
            empty_path.to_str().unwrap(),
            "--bind",
            &empty_addr,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shed-mcp public empty mode");

    let hz_empty = wait_for_healthz(&empty_addr).await;
    assert_eq!(hz_empty["catalog_mode"], "public-deployed");
    assert_eq!(hz_empty["evidence_graph_verified"], true);
    assert_eq!(hz_empty["origin_authenticated"], false);
    assert_eq!(hz_empty["empty_catalog"], true);
    let rz_empty = http_request(&empty_addr, "GET", "/readyz", &[], "").await;
    assert_eq!(rz_empty.status, 503, "empty public catalog must fail /readyz");
    let rz_empty_j: Value = serde_json::from_str(&rz_empty.body).unwrap();
    assert_eq!(rz_empty_j["ready"], false);
    assert_eq!(rz_empty_j["reason"], "empty_public_catalog");
    assert_eq!(rz_empty_j["empty_catalog"], true);
    assert_eq!(rz_empty_j["origin_authenticated"], false);
    let _ = empty_child.kill();
    let _ = empty_child.wait();

    // 2c. Public mode given a tampered evidence snapshot exits with code 2 and reports unresolved ref.
    let valid_pub_json = build_valid_minimal_public_snapshot_json();
    let tampered = valid_pub_json.replace(
        "\"admission_evidence_ref\": \"ev-test-adm\"",
        "\"admission_evidence_ref\": \"ev-missing-adm\"",
    );
    assert_ne!(
        tampered, valid_pub_json,
        "tamper mutation must alter admission_evidence_ref only"
    );
    let tampered_path = scratch_file("public-snapshot-tampered.json", &tampered);
    let tampered_port = free_loopback_port();
    let tampered_addr = format!("127.0.0.1:{tampered_port}");
    let out_tampered = Command::new(bin)
        .args([
            "--mode",
            "public",
            "--snapshot",
            tampered_path.to_str().unwrap(),
            "--bind",
            &tampered_addr,
        ])
        .output()
        .expect("run shed-mcp public mode with tampered snapshot");
    assert_eq!(
        out_tampered.status.code(),
        Some(2),
        "expected exit code 2 for tampered evidence graph, stderr={}",
        String::from_utf8_lossy(&out_tampered.stderr)
    );
    let stderr_tampered = String::from_utf8_lossy(&out_tampered.stderr);
    assert!(
        stderr_tampered.contains("unresolved"),
        "expected unresolved evidence error in stderr, got: {stderr_tampered}"
    );

    // 2d. Public mode given an all-yanked catalog serves /healthz=200 and /readyz=503 no_active_public_packages.
    let mut yanked_snap = shed::catalog_io::parse_catalog_snapshot_json(
        &build_valid_minimal_public_snapshot_json(),
    )
    .unwrap();
    yanked_snap.packages[0].availability = ReleaseAvailability::Yanked;
    yanked_snap.packages[0].availability_reason = Some("superseded in test".into());
    yanked_snap.validate().expect("yanked historical release stays valid");
    let yanked_path = scratch_file(
        "public-snapshot-yanked.json",
        &render_snapshot_json(&yanked_snap),
    );
    let yanked_port = free_loopback_port();
    let yanked_addr = format!("127.0.0.1:{yanked_port}");
    let mut yanked_child = Command::new(bin)
        .args([
            "--mode",
            "public",
            "--snapshot",
            yanked_path.to_str().unwrap(),
            "--bind",
            &yanked_addr,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shed-mcp public yanked mode");
    let _ = wait_for_healthz(&yanked_addr).await;
    let rz_yanked = http_request(&yanked_addr, "GET", "/readyz", &[], "").await;
    assert_eq!(rz_yanked.status, 503);
    let rz_yanked_j: Value = serde_json::from_str(&rz_yanked.body).unwrap();
    assert_eq!(rz_yanked_j["reason"], "no_active_public_packages");
    let (_, insp_yanked) = call_tool(
        &yanked_addr,
        10,
        "inspect",
        json!({ "package_id": "acme/sample-csv" }),
    )
    .await;
    assert_eq!(insp_yanked["outcome"], "ok");
    assert_eq!(insp_yanked["data"]["availability"], "yanked");
    assert_eq!(insp_yanked["data"]["available_for_new_locks"], false);
    let _ = yanked_child.kill();
    let _ = yanked_child.wait();

    // 3. Public mode given a valid minimal public-deployed snapshot succeeds with authoritative=true.
    let pub_json = build_valid_minimal_public_snapshot_json();
    let pub_path = scratch_file("public-snapshot-valid.json", &pub_json);
    let pub_port = free_loopback_port();
    let pub_addr = format!("127.0.0.1:{pub_port}");
    let mut pub_child = Command::new(bin)
        .args([
            "--mode",
            "public",
            "--snapshot",
            pub_path.to_str().unwrap(),
            "--bind",
            &pub_addr,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shed-mcp public mode");

    let hz_pub = wait_for_healthz(&pub_addr).await;
    assert_eq!(hz_pub["catalog_mode"], "public-deployed");
    assert_eq!(hz_pub["admission_authoritative"], true);
    assert_eq!(hz_pub["evidence_graph_verified"], true);
    assert_eq!(hz_pub["origin_authenticated"], false);
    let rz_pub = http_request(&pub_addr, "GET", "/readyz", &[], "").await;
    assert_eq!(rz_pub.status, 200, "valid non-empty public snapshot must be ready: {}", rz_pub.body);
    let rz_pub_j: Value = serde_json::from_str(&rz_pub.body).unwrap();
    assert_eq!(rz_pub_j["ready"], true);
    assert_eq!(rz_pub_j["evidence_graph_verified"], true);
    assert_eq!(rz_pub_j["origin_authenticated"], false);
    let (_, insp_pub) = call_tool(
        &pub_addr,
        1,
        "inspect",
        json!({ "package_id": "acme/sample-csv" }),
    )
    .await;
    assert_eq!(insp_pub["catalog_mode"], "public-deployed");
    assert_eq!(insp_pub["admission_authoritative"], true);
    assert_eq!(insp_pub["data"]["admitted"], true);
    assert_eq!(insp_pub["data"]["review_level"], "Tested");
    assert_eq!(insp_pub["data"]["available_for_new_locks"], true);
    assert_eq!(insp_pub["proof_scope"]["origin_authenticated"], false);
    assert_synthetic_truthfulness("public_inspect_csv", &insp_pub);
    let (_, insp_pub_synth) = call_tool(
        &pub_addr,
        2,
        "inspect",
        json!({ "package_id": "demo/mini-report", "include_synthetic": true }),
    )
    .await;
    assert_eq!(insp_pub_synth["outcome"], "not_found");
    let _ = pub_child.kill();
    let _ = pub_child.wait();

    // 4. --demo mode succeeds with catalog_mode="fixture-demo", admission_authoritative=false.
    let demo_port = free_loopback_port();
    let demo_addr = format!("127.0.0.1:{demo_port}");
    let mut demo_child = Command::new(bin)
        .args(["--demo", "--bind", &demo_addr])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shed-mcp demo mode");

    let hz_demo = wait_for_healthz(&demo_addr).await;
    assert_eq!(hz_demo["catalog_mode"], "fixture-demo");
    assert_eq!(hz_demo["admission_authoritative"], false);
    assert_eq!(hz_demo["evidence_graph_verified"], true);
    assert_eq!(hz_demo["origin_authenticated"], false);
    let rz_demo = http_request(&demo_addr, "GET", "/readyz", &[], "").await;
    assert_eq!(rz_demo.status, 200);
    let (_, insp_demo) = call_tool(
        &demo_addr,
        3,
        "inspect",
        json!({ "package_id": "shed/csv" }),
    )
    .await;
    assert_eq!(insp_demo["catalog_mode"], "fixture-demo");
    assert_eq!(insp_demo["admission_authoritative"], false);
    assert_eq!(insp_demo["data"]["admitted"], false);
    assert!(insp_demo["data"]["review_level"].is_null());
    assert_eq!(insp_demo["data"]["illustrative_review_level"], "Tested");
    assert_synthetic_truthfulness("demo_inspect_csv", &insp_demo);
    let _ = demo_child.kill();
    let _ = demo_child.wait();
}

#[tokio::test]
async fn contract_coverage_tools_parity_cursors_and_nondisclosure() {
    use shed::catalog::{
        query_compare_contracts, query_contracts, query_gaps, render_query_response_json,
        CompareContractsQuery, ContractsQuery, GapsQuery,
    };
    use shed::catalog_fixtures::builtin_catalog_snapshot;

    let server = TestServer::start().await;
    let snap = builtin_catalog_snapshot();

    // 1. shed_contracts: missing on shed/csv, complete + bucket + pagination on demo/mini-report@0.1.0
    let (_, raw_csv, j_csv) = call_tool_raw(
        &server.addr,
        201,
        "shed_contracts",
        json!({ "package_id": "shed/csv", "version": "0.1.0" }),
    )
    .await;
    assert_eq!(j_csv["outcome"], "blocked");
    assert_eq!(j_csv["reason"], "coverage_missing");
    assert_eq!(j_csv["data"]["coverage_status"], "missing");
    let cli_csv = render_query_response_json(&query_contracts(
        &snap,
        &ContractsQuery {
            package_id: "shed/csv".into(),
            version: Some("0.1.0".into()),
            ..ContractsQuery::default()
        },
    ));
    assert_eq!(raw_csv, cli_csv);

    let (_, raw_c1, j_c1) = call_tool_raw(
        &server.addr,
        202,
        "shed_contracts",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.0",
            "include_synthetic": true,
            "limit": 2
        }),
    )
    .await;
    assert_eq!(j_c1["outcome"], "ok");
    assert_eq!(j_c1["data"]["coverage_status"], "complete");
    assert_eq!(j_c1["data"]["functions"].as_array().unwrap().len(), 2);
    let cursor = j_c1["data"]["next_cursor"].as_str().unwrap().to_string();
    assert!(cursor.starts_with("v1:"));
    let cli_c1 = render_query_response_json(&query_contracts(
        &snap,
        &ContractsQuery {
            package_id: "demo/mini-report".into(),
            version: Some("0.1.0".into()),
            include_synthetic: true,
            limit: Some(2),
            ..ContractsQuery::default()
        },
    ));
    assert_eq!(raw_c1, cli_c1);

    // Next page traversal produces zero duplicates and terminates cleanly.
    let (_, j_c2) = call_tool(
        &server.addr,
        203,
        "shed_contracts",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.0",
            "include_synthetic": true,
            "limit": 2,
            "cursor": cursor
        }),
    )
    .await;
    assert_eq!(j_c2["outcome"], "ok");
    assert_eq!(j_c2["data"]["functions"].as_array().unwrap().len(), 2);
    assert!(j_c2["data"]["next_cursor"].is_null());
    let mut ids: Vec<&str> = j_c1["data"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .chain(j_c2["data"]["functions"].as_array().unwrap().iter())
        .map(|f| f["canonical_id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4);

    // Reusing cursor with a different filter (bucket=ensures_present) -> stale_cursor!
    let (_, j_stale) = call_tool(
        &server.addr,
        204,
        "shed_contracts",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.0",
            "bucket": "ensures_present",
            "include_synthetic": true,
            "limit": 2,
            "cursor": cursor
        }),
    )
    .await;
    assert_eq!(j_stale["outcome"], "invalid_request");
    assert_eq!(j_stale["reason"], "stale_cursor");

    // 2. shed_gaps: incomplete on demo/mini-report@0.1.1 (exact parity with CLI)
    let (_, raw_g, j_g) = call_tool_raw(
        &server.addr,
        205,
        "shed_gaps",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.1",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(j_g["outcome"], "ok");
    assert_eq!(j_g["reason"], "coverage_incomplete");
    assert_eq!(j_g["data"]["coverage_status"], "incomplete");
    assert!(!j_g["data"]["unknown_exports"].as_array().unwrap().is_empty());
    let cli_g = render_query_response_json(&query_gaps(
        &snap,
        &GapsQuery {
            package_id: "demo/mini-report".into(),
            version: Some("0.1.1".into()),
            include_synthetic: true,
            ..GapsQuery::default()
        },
    ));
    assert_eq!(raw_g, cli_g);

    // 3. shed_compare_contracts: drift 0.1.0 -> 0.1.1 (exact parity, zero 'formal weakening')
    let (_, raw_cc, j_cc) = call_tool_raw(
        &server.addr,
        206,
        "shed_compare_contracts",
        json!({
            "package_id": "demo/mini-report",
            "from_version": "0.1.0",
            "to_version": "0.1.1",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(j_cc["outcome"], "ok");
    assert_eq!(j_cc["data"]["needs_review"], true);
    assert!(!raw_cc.to_ascii_lowercase().contains("formal weakening"));
    let cli_cc = render_query_response_json(&query_compare_contracts(
        &snap,
        &CompareContractsQuery {
            package_id: "demo/mini-report".into(),
            from_version: "0.1.0".into(),
            to_version: "0.1.1".into(),
            include_synthetic: true,
            ..CompareContractsQuery::default()
        },
    ));
    assert_eq!(raw_cc, cli_cc);

    // 4. Unlisted non-disclosure across contracts, gaps, compare-contracts (byte-identical!)
    for (tool, args_unlisted, args_missing) in [
        (
            "shed_contracts",
            json!({ "package_id": "shed/civil" }),
            json!({ "package_id": "nonexistent/missing-pkg" }),
        ),
        (
            "shed_gaps",
            json!({ "package_id": "shed/civil" }),
            json!({ "package_id": "nonexistent/missing-pkg" }),
        ),
        (
            "shed_compare_contracts",
            json!({ "package_id": "shed/civil", "from_version": "0.1.0", "to_version": "0.1.1" }),
            json!({ "package_id": "nonexistent/missing-pkg", "from_version": "0.1.0", "to_version": "0.1.1" }),
        ),
    ] {
        let (_, r_u, j_u) = call_tool_raw(&server.addr, 210, tool, args_unlisted).await;
        let (_, r_m, j_m) = call_tool_raw(&server.addr, 211, tool, args_missing).await;
        assert_eq!(j_u["outcome"], "not_found", "{tool} unlisted");
        assert_eq!(j_m["outcome"], "not_found", "{tool} nonexistent");
        assert_eq!(r_u, r_m, "{tool} must not leak existence of unlisted package");
    }

    // 5. Target non-inheritance on shed_contracts (x86_64-windows -> platform_gap)
    let (_, j_win) = call_tool(
        &server.addr,
        212,
        "shed_contracts",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.0",
            "target_platform": "x86_64-windows",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(j_win["outcome"], "blocked");
    assert_eq!(j_win["reason"], "platform_gap");

    // 6. Target match + impl miss -> coverage_missing (NOT platform_gap!)
    let (_, j_imp_miss) = call_tool(
        &server.addr,
        213,
        "shed_contracts",
        json!({
            "package_id": "demo/mini-report",
            "version": "0.1.0",
            "target_platform": "x86_64-linux",
            "impl_id": "synth/rattle-alt-llvm@0.1.0-synth",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(j_imp_miss["outcome"], "blocked");
    assert_eq!(j_imp_miss["reason"], "coverage_missing");

    // 7. MCP search accepts canonical owner/name query tokens (e.g. shed/csv)
    let (_, j_q_pkg) = call_tool(
        &server.addr,
        214,
        "search",
        json!({ "query": "shed/csv" }),
    )
    .await;
    assert_eq!(j_q_pkg["outcome"], "ok");
    assert_eq!(j_q_pkg["data"]["results"][0]["package_id"], "shed/csv");

    // 8. MCP compare accepts optional version & package_b matching CLI
    let (_, j_cmp_ver) = call_tool(
        &server.addr,
        215,
        "compare",
        json!({
            "package_id": "shed/money",
            "package_b": "shed/money",
            "version": "0.1.0",
            "impl_a": "anthropics/rattle@3237c1496bb7",
            "impl_b": "synth/rattle-alt-llvm@0.1.0-synth",
            "target_platform": "x86_64-linux",
            "include_synthetic": true
        }),
    )
    .await;
    assert_eq!(j_cmp_ver["outcome"], "ok");
}
