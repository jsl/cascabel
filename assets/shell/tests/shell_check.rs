//! Shell self-checks for `cascabel_assets_shell` (`AssetBundle`).

use cascabel::{Method, Request};
use cascabel_assets_shell::{AssetBundle, AssetSource};
use std::fs;
use std::path::PathBuf;

struct Runner {
    checks: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { checks: 0, failed: 0 }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks += 1;
        if !ok {
            self.failed += 1;
            eprintln!("FAIL: {}", name);
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::current_dir().unwrap();
    p.push(format!("assets-shell-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn test_from_entries_and_serve(r: &mut Runner) {
    let css = b"body { margin: 0; color: #111; }";
    let css_gz = b"\x1f\x8b\x08\x00fake-gzip-css";
    let png = b"\x89PNG\r\n\x1a\nfake-png-bytes";
    let png_gz = b"\x1f\x8b\x08\x00fake-gzip-png";

    let bundle = AssetBundle::from_entries(
        "/assets",
        &[
            AssetSource::new("/app.css", css).with_gzip(css_gz),
            AssetSource::new("/img/logo.png", png).with_gzip(png_gz),
            AssetSource::new("/notes.html", b"<script>alert(1)</script>"),
        ],
    )
    .ok()
    .unwrap();

    r.check("bundle len == 3", bundle.len() == 3);
    let css_href = bundle.href("/app.css").unwrap();
    let css_url = String::from_utf8_lossy(css_href.as_bytes()).to_string();
    r.check("href starts with /assets/app-", css_url.starts_with("/assets/app-") && css_url.ends_with(".css"));
    r.check("href missing -> None", bundle.href("/missing.css").is_none());

    // 1. Fingerprinted GET -> 200, immutable, ETag, Vary, Accept-Ranges, nosniff, Content-Type
    let resp = bundle.serve(&Request::new(Method::Get, &css_url)).unwrap();
    r.check("fp GET status 200", resp.status == 200);
    r.check("fp GET body matches", resp.body == css);
    r.check(
        "fp GET Cache-Control immutable",
        resp.header_named("Cache-Control").as_deref() == Some("public, max-age=31536000, immutable"),
    );
    r.check("fp GET Vary Accept-Encoding", resp.header_named("Vary").as_deref() == Some("Accept-Encoding"));
    r.check("fp GET Accept-Ranges bytes", resp.header_named("Accept-Ranges").as_deref() == Some("bytes"));
    r.check("fp GET X-Content-Type-Options nosniff", resp.header_named("X-Content-Type-Options").as_deref() == Some("nosniff"));
    r.check("fp GET Content-Type css", resp.header_named("Content-Type").as_deref() == Some("text/css; charset=utf-8"));
    let etag = resp.header_named("ETag").unwrap();
    r.check("fp GET ETag quoted", etag.starts_with('"') && etag.ends_with('"'));
    r.check("fp GET no Content-Encoding without Accept-Encoding", resp.header_named("Content-Encoding").is_none());

    // 2. Un-fingerprinted GET -> 200, must-revalidate (NEVER immutable!)
    let unfp_resp = bundle.serve(&Request::new(Method::Get, "/assets/app.css")).unwrap();
    r.check("unfp GET status 200", unfp_resp.status == 200);
    r.check(
        "unfp GET Cache-Control must-revalidate",
        unfp_resp.header_named("Cache-Control").as_deref() == Some("public, max-age=60, must-revalidate"),
    );

    // 3. Conditional GET If-None-Match (exact & weak W/ & *) -> 304 empty body
    let inm_exact = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("If-None-Match", &etag))
        .unwrap();
    r.check("304 exact status", inm_exact.status == 304);
    r.check("304 exact empty body", inm_exact.body.is_empty());
    r.check("304 keeps ETag", inm_exact.header_named("ETag").as_deref() == Some(etag.as_str()));
    r.check(
        "304 keeps Cache-Control",
        inm_exact.header_named("Cache-Control").as_deref() == Some("public, max-age=31536000, immutable"),
    );

    let weak_tag = format!("W/{}", etag);
    let inm_weak = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("If-None-Match", &weak_tag))
        .unwrap();
    r.check("304 weak W/ status", inm_weak.status == 304);

    // 4. HEAD -> 200 with empty body
    let head_resp = bundle.serve(&Request::new(Method::Head, &css_url)).unwrap();
    r.check("HEAD status 200", head_resp.status == 200);
    r.check("HEAD empty body", head_resp.body.is_empty());
    r.check("HEAD keeps ETag", head_resp.header_named("ETag").as_deref() == Some(etag.as_str()));

    // 5. Accept-Encoding: gzip on compressible CSS -> gzip
    let gz_resp = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Accept-Encoding", "gzip, br"))
        .unwrap();
    r.check("gzip css status 200", gz_resp.status == 200);
    r.check("gzip css Content-Encoding gzip", gz_resp.header_named("Content-Encoding").as_deref() == Some("gzip"));
    r.check("gzip css body is gz sidecar", gz_resp.body == css_gz);

    // 6. Accept-Encoding: gzip;q=0 -> identity
    let no_gz_resp = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Accept-Encoding", "gzip;q=0, *;q=1"))
        .unwrap();
    r.check("gzip;q=0 refuses gzip", no_gz_resp.header_named("Content-Encoding").is_none());
    r.check("gzip;q=0 serves raw css", no_gz_resp.body == css);

    // 7. Accept-Encoding: gzip on PNG (even with .gz sidecar present!) -> NEVER gzip
    let png_href = bundle.href("/img/logo.png").unwrap();
    let png_url = String::from_utf8_lossy(png_href.as_bytes()).to_string();
    let png_resp = bundle
        .serve(&Request::new(Method::Get, &png_url).with_header("Accept-Encoding", "gzip"))
        .unwrap();
    r.check("png never double-compressed", png_resp.header_named("Content-Encoding").is_none());
    r.check("png serves raw png", png_resp.body == png);
    r.check("png Content-Type", png_resp.header_named("Content-Type").as_deref() == Some("image/png"));

    // 8. Unknown / .html asset NEVER served as text/html
    let html_href = bundle.href("/notes.html").unwrap();
    let html_url = String::from_utf8_lossy(html_href.as_bytes()).to_string();
    let html_resp = bundle.serve(&Request::new(Method::Get, &html_url)).unwrap();
    r.check(
        ".html served as application/octet-stream",
        html_resp.header_named("Content-Type").as_deref() == Some("application/octet-stream"),
    );

    // 9. Range requests -> 206 Partial Content and 416 Range Not Satisfiable
    let r206 = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Range", "bytes=0-3"))
        .unwrap();
    r.check("Range 0-3 status 206", r206.status == 206);
    r.check("Range 0-3 body == b\"body\"", r206.body == b"body");
    r.check(
        "Range 0-3 Content-Range",
        r206.header_named("Content-Range").as_deref() == Some(&format!("bytes 0-3/{}", css.len())),
    );

    let r_suffix = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Range", "bytes=-2"))
        .unwrap();
    r.check("Range -2 status 206", r_suffix.status == 206);
    r.check("Range -2 body == b\"}\"", r_suffix.body == b" }");

    let r416 = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Range", "bytes=999-"))
        .unwrap();
    r.check("Range 999- status 416", r416.status == 416);
    r.check("Range 999- empty body", r416.body.is_empty());
    r.check(
        "Range 416 Content-Range */N",
        r416.header_named("Content-Range").as_deref() == Some(&format!("bytes */{}", css.len())),
    );

    // 10. Traversal & non-GET/HEAD -> None
    r.check("traversal .. -> None", bundle.serve(&Request::new(Method::Get, "/assets/../etc/passwd")).is_none());
    r.check("traversal %2e%2e -> None", bundle.serve(&Request::new(Method::Get, "/assets/%2e%2e/app.css")).is_none());
    r.check("POST -> None", bundle.serve(&Request::new(Method::Post, &css_url)).is_none());
}

fn test_from_dir(r: &mut Runner) {
    let dir = temp_dir("from-dir");
    let sub = dir.join("css");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("app.css"), b"h1 { font-size: 2rem; }").unwrap();
    fs::write(sub.join("app.css.gz"), b"\x1f\x8b\x08\x00gzdata").unwrap();
    fs::write(dir.join("app.js"), b"console.log(1);").unwrap();

    let bundle = AssetBundle::from_dir("/static", &dir).ok().unwrap();
    r.check("from_dir loaded 2 entries (skipped .gz sidecar)", bundle.len() == 2);
    let css_href = bundle.href("/css/app.css").unwrap();
    let css_url = String::from_utf8_lossy(css_href.as_bytes()).to_string();
    r.check("from_dir nested href", css_url.starts_with("/static/css/app-") && css_url.ends_with(".css"));

    let resp = bundle
        .serve(&Request::new(Method::Get, &css_url).with_header("Accept-Encoding", "gzip"))
        .unwrap();
    r.check("from_dir .gz sidecar detected", resp.header_named("Content-Encoding").as_deref() == Some("gzip"));
    r.check("from_dir .gz body", resp.body == b"\x1f\x8b\x08\x00gzdata");

    let _ = fs::remove_dir_all(&dir);
}

fn main() {
    let mut r = Runner::new();
    test_from_entries_and_serve(&mut r);
    test_from_dir(&mut r);
    println!("assets_shell self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed > 0 {
        std::process::exit(1);
    }
}
