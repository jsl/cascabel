//! cascabel_richtext, minimal: a comment box. Declare the policy once, render each comment,
//! and show its one-line preview. Built and run by `tools/agent/check richtext`
//! (`richtext_example --demo`).

use cascabel_core::Html;
use cascabel_richtext::{describe_markdown, plain_line, to_html, Error, Policy};

/// The app's one declaration: what a comment may contain.
fn comment_policy() -> Result<Policy, Error> {
    // Links (same-origin only), lists, quotes and code; no headings, no rules; 16 KiB, 4000
    // nodes, nesting 8. Tighten it, never loosen past the hard limits:
    Policy::comment().with_limits(8192, 2000, 6)
}

fn show(policy: &Policy, comment: &[u8]) -> Result<(), Error> {
    let html: Html = to_html(policy, comment)?;
    let preview = plain_line(policy, comment, 40)?;
    println!("{}", String::from_utf8_lossy(html.as_bytes()));
    println!("  preview: {}", String::from_utf8_lossy(&preview));
    Ok(())
}

fn main() {
    let demo = std::env::args().any(|a| a == "--demo");
    let policy = match comment_policy() {
        Ok(p) => p,
        Err(e) => {
            println!("bad policy: {}", e.code());
            std::process::exit(1);
        }
    };
    let comments: [&[u8]; 4] = [
        b"Thanks, this works.",
        b"See [the guide](/docs/guide#setup), *step 2*:\n\n```sh\nmake install\n```",
        b"<script>alert(1)</script> and [x](javascript:alert(1))",
        b"> quoted\n\n- one\n- two",
    ];
    for c in comments.iter() {
        if let Err(e) = show(&policy, c) {
            println!("refused: {} ({})", e.code(), e.message());
        }
    }
    let too_big = vec![b'a'; 9000];
    let refused = to_html(&policy, &too_big).err().map(|e| e.code());
    println!("9000 bytes: {:?}", refused);
    if !demo {
        println!("{}", String::from_utf8_lossy(&describe_markdown(&policy)));
    }
    let ok = refused == Some("too_large");
    println!("richtext example: {}", if ok { "ok" } else { "FAILED" });
}
