# cascabel (server) and examples/hello with real Rattle

Date: 2026-12-18. Compilers used:

- `$RATTLE_CHECKOUT/build/stage2/rattle`
- `$RATTLE_CHECKOUT/build/rattle` (the final compiler; it appeared during this lane)

The build is unproved only. No proofs were run and no verdict was given.

## Result

The `cascabel` crate (server/src/lib.rs, Rust dialect) and `examples/hello`
compiled unproved **on the first try, with no source change**. The same holds for
the crates beneath them: cascabel_core, cascabel_json and the 7 std crates,
which are compiled from source in the same command.

```
RATTLE=$RATTLE_CHECKOUT/build/rattle RATTLE_LIBRARY=$RATTLE_CHECKOUT/library \
OUT=$CASCABEL_SCRATCH/compile/server/final RATTLE_FLAGS="--threads 8" ./build.sh hello
== rattle build --unproved hello
note: this build checks no proof, so no theorem covers it
built $CASCABEL_SCRATCH/compile/server/final/hello
```

`server/scripts/smoke-with-rattle.sh [PORT]` repeats the whole lane. It builds
hello and runs `hello --self-check`. Then it starts the server on
127.0.0.1:PORT, makes 25 curl or raw-socket checks, and stops the server by its
PID. Its output was "smoke: all passed" for both the dev build and the -O3 build.

## What ran

- **`hello --self-check`** printed `self-check: all passed`, exit 0, for the
  dev, -O3 and stage2 builds. It runs `cascabel::tests::self_check()`
  (router, forms, routes, views, HTTP parsing, JSON, about 80 checks) plus the
  app's own checks.
  - Negative control: a copy of main.rs with one wrong expected string printed
    `FAILED: app: note page not escaped as expected` and exited 1.
- **Live server**, `PORT=4817 hello`, checked with curl:
  - `GET /` returns 200 with the full document. It carries the CSP, X-Frame-Options,
    nosniff and Vary headers, and has the typed link `/hello/world`.
  - `POST /notes` with `title=<script>alert(1)</script>` and `body="x" & <y>`
    returns 303 with `Location: /notes/1`.
  - `GET /notes/1` shows the title and body escaped:
    `<h1>&lt;script&gt;alert(1)&lt;/script&gt;</h1><pre>"x" &amp; &lt;y&gt;</pre>`.
  - A POST with `X-Cascabel-Fragment: 1` returns 200 with just the `<table class="notes">`,
    plus `X-Cascabel-Location: /notes/2`.
  - `GET /api/notes` returns JSON with `<`, `>` and `&` written as `\u003C`, `\u003E` and `\u0026`.
  - `GET /hello/%3Cimg%20src%3Dx%3E` returns `<h1>Hello, &lt;img src=x&gt;!</h1>`.
  - Origin checks:
    - `Origin: http://evil.example` returns 403 with "cross-origin request refused".
    - `Sec-Fetch-Site: cross-site` returns 403.
    - The same Origin returns 303.
  - Size limits:
    - A 3,000,006-byte body returns 413.
    - A header-only `Content-Length: 99999999999` returns 413.
    - A Content-Length of 184467440737095516160 returns 400.
    - A duplicate Content-Length returns 400.
    - Note that a 2,000,006-byte body is under the 2 MiB limit, so it returns 400 from the title length check.
  - Malformed requests:
    - Chunked encoding returns 501.
    - Garbage returns 400.
    - `HTTP/2.0` returns 505.
    - A head over 100 KB returns 431.
  - Paths, methods and content types:
    - `/nope` returns 404 and `/notes/abc` returns 404.
    - A GET on a POST route returns 405, and so does a POST on a page.
    - `/../etc/passwd` returns 400, and so does `/notes/%2e%2e`.
    - `/hello/a%2Fb` returns 400.
    - `text/plain` returns 415.
    - An invalid UTF-8 form returns 400, and a missing title returns 400.
    - HEAD returns 200.
  - An idle connection gets 408 after 10.2 s, so `set_read_timeout` works in Rattle std.
    A partial body also gets 408.
  - Load:
    - 2,000 GETs, 64 at a time: all 200.
    - 500 parallel POSTs: all 303, and all 504 notes are present (no lost
      update under the RwLock).
    - The thread count went back to 1 afterwards.
  - RSS:
    - 5.0 MB idle and 12.7 MB after the 500 notes.
    - It then grew by about 300 KB per further 9,000 GETs (16.4, 16.7, 17.1, 17.4 MB).
    - The rustc-proxy build under the same load grew by about 90 KB per 9,000
      (11.08, 11.14, 11.24, 11.32 MB).
    - This is not conclusive (it may be allocator fragmentation), but it is noted as a possible small per-request leak to look into.
- The rustc proxy (`check-with-rustc.sh`, OUT in scratch) still passes all checks.

## Rattle findings

1. **Zero changes needed.** The Rust-dialect shell compiled unchanged.
   - It uses TcpListener, TcpStream with read timeouts, `thread::spawn`, `Arc`,
     `RwLock`, `std::env::var`, `format!`/`eprintln!`, slices, iterators,
     `eq_ignore_ascii_case` and `from_utf8_lossy`.
   - Two features it relies on worked: generic `Router<S>` with `fn` pointer
     tables, and the `S: Send + Sync + 'static` bounds.
   - The app's `const TITLE: Field = Field::new(..)`, a cross-crate `const fn`,
     works in a one-shot `build`.
   - BUILD.bazel's `const_eval = True` only matters for Bazel's step pipeline:
     it passes `--codegen-interface` for each dependency (rules.bzl:90). The
     `build` command needs no flag for it.
2. **A panic anywhere aborts the whole process, so in a server it is a whole-server DoS.**
   - A panic in a spawned thread prints `panicked at FILE:L:C: index out of bounds`
     and dies with SIGILL (exit 132). `JoinHandle::join` never returns `Err`.
   - Repro (probe/panic.rs):
     `thread::spawn(move || { let x = v[idx]; }).join()`. Under Rattle the
     process exits 132; under Rust, main survives and gets `is_err()=true`.
   - Live: a copy of hello with one handler that indexes out of bounds was
     tested. `GET /` returned 200, then `GET /boom` closed the connection and killed the server
     (exit 132). The next `GET /` got no connection.
   - Under rustc, only that connection's thread dies.
   - Consequences for cascabel:
     - The "state lock poisoned" branches in router.rs can never run.
     - Thread-per-connection gives no fault isolation.
     - Any reachable panic in a handler (app code, or the server's own `.rs`
       indexing) is a remote kill switch.
   - I audited the server's `panic!` sites. All of them are reached only with
     constants or at route-table build time:
     - http.rs `value()` is called only with constant header values.
     - route.rs and router.rs panic only on bad route patterns.
     - view.rs `href` panics only on a non-same-origin constant.
   - Its slice indexing uses offsets returned by `find`. So no panic was found that a request can reach, but nothing in an unproved
     build guarantees that.
3. **Plain-Rattle code beneath the server has no run-time checks** (see the
   core and json reports). An unproved build of the server therefore gets panics from
   the `.rs` shell (which, per finding 2, kill the process), and silent
   wraparound or out-of-bounds reads from the `.rt` core that parses the request.
4. **stage2 and final compilers produce byte-identical binaries, but final is about 17x faster.**
   - Full build of hello, from std sources up:
     - stage2 `--threads 8`: 5.2 s wall / 20.4 s CPU.
     - build/rattle `--threads 8`: 0.31 s wall / 1.2 s CPU.
     - build/rattle `--threads 1`: 0.76 s.
     - build/rattle -O3: 0.57 s.
   - `cmp` shows identical output from the two compilers.
   - The ~5 s builds in the core and json reports are a stage2 cost, not a
     language cost.
5. **Binary sizes** (static-pie, no libc):
   - hello dev: 663,504 B (588,056 B stripped).
   - hello -O3: 757,192 B.
   - rustc-proxy hello: 5,248,456 B, not stripped.
6. Nothing in this lane exercised contracts. The shell is the Rust dialect with
   no `requires`/`ensures`, so finding 1 of the core and json reports (contract
   text is not parsed unproved) does not change anything here. The dialect's
   "proved safe without handwritten proofs" claim in BUILD.bazel is untested
   (no proof run).
7. No compiler crash, internal error or warning in about 10 builds; the only
   output was the "checks no proof" note.

## Changes in this lane

- New: `server/scripts/smoke-with-rattle.sh`, which builds, self-checks and runs the live curl checks.
- New: this file.
- No change to `server/src`, `examples/hello`, or any upstream crate. No
  contract, ghost item or linearity was touched. No git writes.
- Not edited (outside this lane): the top-level `build.sh` header still says
  "NOT YET RUN". It has now been run for `hello` and works unchanged.

Scratch output: $CASCABEL_SCRATCH/compile/server/
- final, o3, stage2: the builds.
- smoke, smoke-o3: the smoke-script runs.
- proxy: the rustc proxy.
- probe/panic.rs and probe/boom.rs: the panic repros.
- neg: the negative control.
