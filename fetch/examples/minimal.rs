//! The USAGE.md example, compiled and run by fetch/check-with-rattle.sh (`fetch_example`).
//! Everything between the `// --- usage` markers is copied into USAGE.md by
//! scripts/sync-usage.py (check-with-rattle.sh runs it with --check), so the documented code
//! is the code that runs.

use cascabel_authz::Hmac;
use cascabel_fetch_shell::{
    describe_markdown, Body, Client, Endpoint, Method, OutboundDecl, Inbound, WebhookDecl,
};

fn main() {
    // --- usage: declare
    // 1. Every host the app may call, declared once. Safe defaults: GET only, 10 s timeout,
    //    1 MiB responses, no retries, no redirects, public addresses only.
    let mut outbound = OutboundDecl::new();
    let payments = outbound
        .add(Endpoint::https(b"payments", b"api.pay.example", b"/v1").ok().unwrap()
            .allow(Method::Post)
            .retries(2).ok().unwrap())
        .ok().unwrap();

    // 2. Every webhook the app accepts: header names, signed string, tolerance.
    let pay_events = WebhookDecl::new(b"pay_events", b"Pay-Signature", b"Pay-Timestamp", 300).ok().unwrap();
    // --- usage: end declare

    // --- usage: call
    let client = Client::new(outbound.clone());
    let request = client
        .request(payments, Method::Post).ok().unwrap()   // only a declared EndpointId works
        .segment(b"charges").ok().unwrap()               // percent-encoded; "." and ".." refused
        .idempotency_key(b"order-1234").ok().unwrap()    // makes the POST safe to retry
        .body(cascabel_fetch_shell::ContentType::Json, b"{\"amount\":500}".to_vec()).ok().unwrap()
        .finish();
    match client.send(request) {
        Ok(response) => println!("status {}", response.status),
        Err(e) => println!("refused: {}", e.code()), // here: fetch.net.tls_unavailable (no TLS connector given)
    }
    // --- usage: end call

    // --- usage: webhook
    let hook = Inbound::new(pay_events, Hmac::new(b"secret from config"));
    // In a handler: the raw body goes in as an opaque Body; only a Verified comes out.
    let raw = b"{\"event\":\"paid\"}".to_vec();
    let now = 1700000000;
    let signed = cascabel_fetch_shell::sign(hook.decl(), &Hmac::new(b"secret from config"), b"", now, &raw);
    let headers = vec![
        (b"pay-signature".to_vec(), signed.signature().to_vec()),
        (b"pay-timestamp".to_vec(), signed.timestamp().to_vec()),
    ];
    match hook.verify(&headers, Body::new(raw), now) {
        Ok(verified) => println!("verified {} bytes", verified.body().len()), // parse verified.body() now
        Err(e) => println!("answer {} ({})", e.status(), e.code()),
    }
    // --- usage: end webhook

    // --- usage: review
    print!("{}", describe_markdown(&outbound, &[hook.decl()], &[]));
    // --- usage: end review
    println!("example: ok");
}
