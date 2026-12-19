// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel::{Method, Request};
use cascabel_assets_shell::{AssetBundle, AssetSource};

fn main() {
    let css = b"body { margin: 0 }";
    let css_gz = b"\x1f\x8b\x08\x00gz-css";
    let bundle = AssetBundle::from_entries(
        "/assets",
        &[
            AssetSource::new("/app.css", css).with_gzip(css_gz),
            AssetSource::new("/logo.png", b"\x89PNG\r\n\x1a\n"),
        ],
    )
    .ok()
    .unwrap();

    let href = bundle.href("/app.css").unwrap();
    let url = String::from_utf8_lossy(href.as_bytes()).to_string();

    let full = bundle.serve(&Request::new(Method::Get, &url)).unwrap();
    let etag = full.header_named("ETag").unwrap();
    let cc_fp = full.header_named("Cache-Control").unwrap();

    let cond = bundle
        .serve(&Request::new(Method::Get, &url).with_header("If-None-Match", &etag))
        .unwrap();
    let gz = bundle
        .serve(&Request::new(Method::Get, &url).with_header("Accept-Encoding", "gzip"))
        .unwrap();
    let ranged = bundle
        .serve(&Request::new(Method::Get, &url).with_header("Range", "bytes=0-5"))
        .unwrap();

    println!("fingerprinted={}", url);
    println!("cc_fp={}", cc_fp);
    println!("cond_status={}", cond.status);
    println!(
        "gzip_enc={}",
        gz.header_named("Content-Encoding").unwrap_or_else(|| "-".to_string())
    );
    println!(
        "range_status={} content_range={}",
        ranged.status,
        ranged.header_named("Content-Range").unwrap_or_else(|| "-".to_string())
    );
}
