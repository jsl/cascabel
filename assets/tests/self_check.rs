//! Self-checks for `cascabel_assets` (pure crate).

use cascabel_assets::{
    etag_matches, fingerprint_path, format_etag, format_etag_from_sha256,
    format_unsatisfiable_content_range, is_clean_asset_path, is_compressible, is_valid_asset_url,
    mime_for_ext, mime_for_path, parse_single_range, select_cache_control, select_encoding,
    AssetError, AssetManifest, AssetPath, Encoding, RangeOutcome,
};
use cascabel_crypto::{hex_encode, sha256};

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

fn test_paths_and_fingerprinting(r: &mut Runner) {
    r.check("clean /app.css", is_clean_asset_path(b"/app.css"));
    r.check("clean /css/v1/site.css", is_clean_asset_path(b"/css/v1/site.css"));
    r.check("clean /dir.v1/LICENSE", is_clean_asset_path(b"/dir.v1/LICENSE"));
    r.check("reject empty", !is_clean_asset_path(b""));
    r.check("reject root /", !is_clean_asset_path(b"/"));
    r.check("reject no leading /", !is_clean_asset_path(b"app.css"));
    r.check("reject trailing /", !is_clean_asset_path(b"/assets/"));
    r.check("reject empty segment //", !is_clean_asset_path(b"/assets//app.css"));
    r.check("reject dot seg .", !is_clean_asset_path(b"/assets/./app.css"));
    r.check("reject trailing .", !is_clean_asset_path(b"/assets/."));
    r.check("reject traversal ..", !is_clean_asset_path(b"/assets/../secret"));
    r.check("reject trailing ..", !is_clean_asset_path(b"/assets/.."));
    r.check("reject backslash", !is_clean_asset_path(b"/assets\\app.css"));
    r.check("reject query ?", !is_clean_asset_path(b"/assets/app.css?v=1"));
    r.check("reject fragment #", !is_clean_asset_path(b"/assets/app.css#top"));
    r.check("reject percent %", !is_clean_asset_path(b"/assets/%2e%2e/x"));
    r.check("reject space", !is_clean_asset_path(b"/assets/app file.css"));
    r.check("reject control byte", !is_clean_asset_path(b"/assets/app\n.css"));

    r.check(
        "AssetPath::parse ok",
        AssetPath::parse(b"/app.css").is_ok(),
    );
    r.check(
        "AssetPath::parse err",
        AssetPath::parse(b"/../etc/passwd") == Err(AssetError::InvalidPath),
    );

    let digest = sha256(b"body { color: black; }");
    let hex16 = hex_encode(&digest[0..8]);
    let fp = fingerprint_path(b"/assets", b"/app.css", &digest).ok().unwrap();
    let mut want = b"/assets/app-".to_vec();
    want.extend_from_slice(&hex16);
    want.extend_from_slice(b".css");
    r.check("fingerprint /assets + /app.css", fp.as_bytes() == want.as_slice());
    r.check(
        "is_valid_asset_url accepts fingerprinted",
        is_valid_asset_url(b"/assets", fp.as_bytes()),
    );

    // Root prefix "/"
    let fp_root = fingerprint_path(b"/", b"/app.css", &digest).ok().unwrap();
    let mut want_root = b"/app-".to_vec();
    want_root.extend_from_slice(&hex16);
    want_root.extend_from_slice(b".css");
    r.check("fingerprint / + /app.css", fp_root.as_bytes() == want_root.as_slice());
    r.check(
        "is_valid_asset_url accepts root-prefixed",
        is_valid_asset_url(b"/", fp_root.as_bytes()),
    );

    // Extensionless file inside dotted directory
    let fp_noext = fingerprint_path(b"/assets", b"/dir.v1/LICENSE", &digest).ok().unwrap();
    let mut want_noext = b"/assets/dir.v1/LICENSE-".to_vec();
    want_noext.extend_from_slice(&hex16);
    r.check("fingerprint extensionless", fp_noext.as_bytes() == want_noext.as_slice());

    // Prefix boundary check
    r.check(
        "prefix boundary rejects /assets2/app.css",
        !is_valid_asset_url(b"/assets", b"/assets2/app.css"),
    );
    r.check(
        "is_valid_asset_url rejects traversal",
        !is_valid_asset_url(b"/assets", b"/assets/../etc/passwd"),
    );
    r.check(
        "is_valid_asset_url rejects query",
        !is_valid_asset_url(b"/assets", b"/assets/app.css?x=1"),
    );
    r.check(
        "fingerprint bad digest len",
        fingerprint_path(b"/assets", b"/app.css", b"short") == Err(AssetError::InvalidDigest),
    );
    r.check(
        "fingerprint bad prefix",
        fingerprint_path(b"/assets/", b"/app.css", &digest) == Err(AssetError::InvalidPrefix),
    );
}

fn test_mime_and_compression(r: &mut Runner) {
    r.check("css mime", mime_for_ext(b".css") == b"text/css; charset=utf-8");
    r.check("CSS mime (no dot, upper)", mime_for_ext(b"CSS") == b"text/css; charset=utf-8");
    r.check("js mime", mime_for_ext(b".js") == b"text/javascript; charset=utf-8");
    r.check("mjs mime", mime_for_ext(b".mjs") == b"text/javascript; charset=utf-8");
    r.check("wasm mime", mime_for_ext(b".wasm") == b"application/wasm");
    r.check("svg mime", mime_for_ext(b".svg") == b"image/svg+xml");
    r.check("png mime", mime_for_ext(b".png") == b"image/png");
    r.check("jpg mime", mime_for_ext(b".jpg") == b"image/jpeg");
    r.check("jpeg mime", mime_for_ext(b".jpeg") == b"image/jpeg");
    r.check("webp mime", mime_for_ext(b".webp") == b"image/webp");
    r.check("woff2 mime", mime_for_ext(b".woff2") == b"font/woff2");
    r.check("ico mime", mime_for_ext(b".ico") == b"image/x-icon");
    r.check("txt mime", mime_for_ext(b".txt") == b"text/plain; charset=utf-8");
    r.check("json mime", mime_for_ext(b".json") == b"application/json");
    r.check("map mime", mime_for_ext(b".map") == b"application/json");

    r.check("html -> octet-stream", mime_for_ext(b".html") == b"application/octet-stream");
    r.check("unknown -> octet-stream", mime_for_ext(b".xyz") == b"application/octet-stream");
    r.check("path no ext -> octet-stream", mime_for_path(b"/assets/LICENSE") == b"application/octet-stream");
    r.check("path .wasm", mime_for_path(b"/assets/app.wasm") == b"application/wasm");

    r.check("css compressible", is_compressible(mime_for_ext(b".css")));
    r.check("js compressible", is_compressible(mime_for_ext(b".js")));
    r.check("wasm compressible", is_compressible(mime_for_ext(b".wasm")));
    r.check("svg compressible", is_compressible(mime_for_ext(b".svg")));
    r.check("txt compressible", is_compressible(mime_for_ext(b".txt")));
    r.check("json compressible", is_compressible(mime_for_ext(b".json")));

    r.check("png NOT compressible", !is_compressible(mime_for_ext(b".png")));
    r.check("jpg NOT compressible", !is_compressible(mime_for_ext(b".jpg")));
    r.check("webp NOT compressible", !is_compressible(mime_for_ext(b".webp")));
    r.check("woff2 NOT compressible", !is_compressible(mime_for_ext(b".woff2")));
    r.check("ico NOT compressible", !is_compressible(mime_for_ext(b".ico")));
    r.check("octet-stream NOT compressible", !is_compressible(b"application/octet-stream"));
}

fn test_cache_etag_encoding(r: &mut Runner) {
    r.check(
        "cc fingerprinted immutable",
        select_cache_control(true) == b"public, max-age=31536000, immutable",
    );
    r.check(
        "cc unfingerprinted revalidate",
        select_cache_control(false) == b"public, max-age=60, must-revalidate",
    );

    let etag = format_etag(b"a1b2c3d4e5f60708").ok().unwrap();
    r.check("format_etag quoted", etag.as_slice() == b"\"a1b2c3d4e5f60708\"");
    r.check(
        "format_etag rejects uppercase",
        format_etag(b"A1B2C3D4E5F60708") == Err(AssetError::InvalidEtag),
    );
    r.check(
        "format_etag rejects wrong len",
        format_etag(b"abcd") == Err(AssetError::InvalidEtag),
    );

    let digest = sha256(b"hello");
    let etag2 = format_etag_from_sha256(&digest).ok().unwrap();
    r.check("format_etag_from_sha256 len 18", etag2.len() == 18);

    r.check("If-None-Match *", etag_matches(b"*", &etag));
    r.check("If-None-Match trimmed *", etag_matches(b"  * \t", &etag));
    r.check("If-None-Match exact", etag_matches(b"\"a1b2c3d4e5f60708\"", &etag));
    r.check("If-None-Match weak W/", etag_matches(b"W/\"a1b2c3d4e5f60708\"", &etag));
    r.check("If-None-Match rejects lowercase w/", !etag_matches(b"w/\"a1b2c3d4e5f60708\"", &etag));
    r.check(
        "If-None-Match comma list",
        etag_matches(b"\"0000000000000000\", W/\"a1b2c3d4e5f60708\", \"1111111111111111\"", &etag),
    );
    r.check(
        "If-None-Match comma inside quotes",
        etag_matches(b"\"a,b\", \"a1b2c3d4e5f60708\"", &etag),
    );
    r.check("If-None-Match mismatch", !etag_matches(b"\"deadbeef00000000\"", &etag));
    r.check("If-None-Match unclosed quote", !etag_matches(b"\"a1b2c3d4e5f60708", &etag));
    r.check("If-None-Match empty", !etag_matches(b"", &etag));

    r.check(
        "encoding gzip accepted",
        select_encoding(Some(b"gzip, deflate, br"), true, true) == Encoding::Gzip,
    );
    r.check(
        "encoding gzip;q=0.5 accepted",
        select_encoding(Some(b"br;q=1.0, gzip;q=0.5"), true, true) == Encoding::Gzip,
    );
    r.check(
        "encoding * accepted",
        select_encoding(Some(b"*"), true, true) == Encoding::Gzip,
    );
    r.check(
        "encoding gzip;q=0 refused",
        select_encoding(Some(b"gzip;q=0"), true, true) == Encoding::Identity,
    );
    r.check(
        "encoding gzip;q=0.000 overrides *",
        select_encoding(Some(b"gzip; q=0.000, *;q=1.0"), true, true) == Encoding::Identity,
    );
    r.check(
        "encoding *;q=0 refused",
        select_encoding(Some(b"*;q=0"), true, true) == Encoding::Identity,
    );
    r.check(
        "encoding br only -> identity",
        select_encoding(Some(b"br, deflate"), true, true) == Encoding::Identity,
    );
    r.check(
        "encoding malformed q -> identity",
        select_encoding(Some(b"gzip;q=nope"), true, true) == Encoding::Identity,
    );
    r.check(
        "encoding !has_gzip -> identity",
        select_encoding(Some(b"gzip"), false, true) == Encoding::Identity,
    );
    r.check(
        "encoding !compressible -> identity",
        select_encoding(Some(b"gzip"), true, false) == Encoding::Identity,
    );
    r.check(
        "encoding None -> identity",
        select_encoding(None, true, true) == Encoding::Identity,
    );
}

fn test_ranges_and_manifest(r: &mut Runner) {
    r.check("range None -> Ignore", parse_single_range(None, 100) == RangeOutcome::Ignore);
    r.check(
        "range non-bytes -> Ignore",
        parse_single_range(Some(b"items=0-5"), 100) == RangeOutcome::Ignore,
    );
    r.check(
        "range multi-range -> Ignore",
        parse_single_range(Some(b"bytes=0-1, 2-3"), 100) == RangeOutcome::Ignore,
    );
    r.check(
        "range start > end -> Ignore",
        parse_single_range(Some(b"bytes=5-2"), 100) == RangeOutcome::Ignore,
    );
    r.check(
        "range bytes=- -> Ignore",
        parse_single_range(Some(b"bytes=-"), 100) == RangeOutcome::Ignore,
    );
    r.check(
        "range malformed -> Ignore",
        parse_single_range(Some(b"bytes=abc-def"), 100) == RangeOutcome::Ignore,
    );

    r.check(
        "range start >= total_len -> Unsatisfiable",
        parse_single_range(Some(b"bytes=10-"), 10) == RangeOutcome::Unsatisfiable,
    );
    r.check(
        "range total_len == 0 -> Unsatisfiable",
        parse_single_range(Some(b"bytes=0-0"), 0) == RangeOutcome::Unsatisfiable,
    );
    r.check(
        "range suffix == 0 -> Unsatisfiable",
        parse_single_range(Some(b"bytes=-0"), 10) == RangeOutcome::Unsatisfiable,
    );

    match parse_single_range(Some(b"bytes=0-3"), 10) {
        RangeOutcome::Satisfiable(br) => {
            r.check("0-3 start=0 end=3 len=4", br.start() == 0 && br.end() == 3 && br.len() == 4);
            r.check("Content-Range 0-3/10", br.format_content_range() == b"bytes 0-3/10");
        }
        _ => r.check("0-3 satisfiable", false),
    }
    match parse_single_range(Some(b"bytes=5-"), 10) {
        RangeOutcome::Satisfiable(br) => {
            r.check("5- start=5 end=9", br.start() == 5 && br.end() == 9);
        }
        _ => r.check("5- satisfiable", false),
    }
    match parse_single_range(Some(b"bytes=-4"), 10) {
        RangeOutcome::Satisfiable(br) => {
            r.check("-4 start=6 end=9", br.start() == 6 && br.end() == 9);
        }
        _ => r.check("-4 satisfiable", false),
    }
    match parse_single_range(Some(b"bytes=-100"), 10) {
        RangeOutcome::Satisfiable(br) => {
            r.check("-100 clamped start=0 end=9", br.start() == 0 && br.end() == 9);
        }
        _ => r.check("-100 satisfiable", false),
    }
    match parse_single_range(Some(b"bytes=5-100"), 10) {
        RangeOutcome::Satisfiable(br) => {
            r.check("5-100 clamped start=5 end=9", br.start() == 5 && br.end() == 9);
        }
        _ => r.check("5-100 satisfiable", false),
    }
    r.check(
        "416 Content-Range */10",
        format_unsatisfiable_content_range(10) == b"bytes */10",
    );

    let mut man = AssetManifest::new(b"/assets").ok().unwrap();
    let d1 = sha256(b"body{}");
    let idx = man.register(b"/app.css", &d1, 6, true, 4).ok().unwrap();
    r.check("manifest len == 1", man.len() == 1);
    r.check(
        "duplicate logical path rejected",
        man.register(b"/app.css", &d1, 6, false, 0) == Err(AssetError::DuplicatePath),
    );
    let fp_url = man.entry(idx).fingerprinted_path().as_bytes().to_vec();
    r.check("lookup_logical", man.lookup_logical(b"/app.css") == Some(idx));
    r.check("lookup_fingerprinted", man.lookup_fingerprinted(&fp_url) == Some(idx));
    r.check(
        "lookup_unfingerprinted_url",
        man.lookup_unfingerprinted_url(b"/assets/app.css") == Some(idx),
    );
    r.check(
        "lookup_fingerprinted rejects traversal",
        man.lookup_fingerprinted(b"/assets/../etc/passwd").is_none(),
    );
}

fn main() {
    let mut r = Runner::new();
    test_paths_and_fingerprinting(&mut r);
    test_mime_and_compression(&mut r);
    test_cache_etag_encoding(&mut r);
    test_ranges_and_manifest(&mut r);
    println!("assets self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed > 0 {
        std::process::exit(1);
    }
}
