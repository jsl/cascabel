# files/ for agents: uploads, content-addressed storage, safe downloads

Two crates. `cascabel_files` (plain Rattle, proved) parses multipart/form-data, sniffs
kinds from magic bytes, sanitises names, builds storage paths from a `Digest` and builds
download headers. `cascabel_files_store` (Rust dialect, tested) stores blobs on disk or in
memory and keeps one tenant-scoped reference row per upload.

## The lines an app writes

From `files/examples/receipts/main.rs`, which `check-with-rattle.sh` builds and runs:

```rust
// once, at start-up
let uploads = Uploads::new(&[UploadDecl::private(b"receipt", &[Kind::Pdf, Kind::Png, Kind::Jpeg], 5 * MB)])?;
let schema = Schema::new(vec![/* your entities */ reference_def("upload")])?;   // + migrate
let files = Files::new(db, def_of_upload, upload_index, DiskStore::open(Root::new(b"/srv/app/files")?)?)?;

// in the handler: raw Content-Type and body from the server
let received = receive(&uploads, content_type, body)?;      // Err(e) -> 400 with e.code()
for f in received.files() { let blob = files.save(&allowed_create, f)?; /* keep blob.id() */ }

// download: object evidence from the router's guard
let blob = files.open(&allowed_read)?.ok_or(NotFound)?;
let (headers, bytes) = files.download(&blob, /* want_inline */ true)?;
// send every header: content_type, disposition, content_type_options, content_security_policy,
// resource_policy, cache_control
```

Output of the example (client filename `C:\tmp\march.pdf`, client Content-Type `text/html`):

```
saved #1 march.pdf as pdf (22 bytes)
Content-Type: application/pdf
Content-Disposition: attachment; filename="march.pdf"
X-Content-Type-Options: nosniff
```

`describe_markdown(&uploads)` / `describe_json(&uploads)` print what the form accepts.

## What the compiler refuses (files/broken/, each checked by check-with-rattle.sh)

| You write | Error |
|---|---|
| `Digest { bytes: ... }` | `` `Digest` has no visible field `bytes` `` |
| `blob_path(root, client_name)` | ``expected `&Digest`, found `&[u8]` `` |
| `Accepted { ... }` (skip sniffing) | `` `Accepted` has no visible field `field` `` |
| `Kind::Html` | ``this type or trait has no member `Html` `` |
| `store.read(&digest)` | ``expected `&Blob`, found `&Digest` `` |
| `Blob { ... }` | `` `Blob` has no visible field `id` `` |

## Proved, tested, trusted

| Claim | Status |
|---|---|
| No part body contains the delimiter; part spans in bounds; the delimiter is at each part's end | proved (`next_part`) |
| `parse` returns at most `max_parts`; headers at most `max_header_bytes`; body at most `max_total` checked first | proved / by construction |
| No out-of-bounds read, no overflow anywhere in `src/` | proved (verified build) |
| Display name: 1..100 bytes of `[A-Za-z0-9._-]`, no leading dot, basename only | proved (`safe_name`) |
| Field names: 1..64 bytes of the same set | proved |
| `blob_path` = root ++ `/aa/bb/<64 hex>`; stays under the root; tail only `[0-9a-f/]` | proved |
| `Root` is absolute, no `.`/`..` segments, no trailing `/` | proved |
| `sniff` = the spec's magic-byte table (PNG, JPEG, GIF, WebP, PDF, ZIP, UTF-8 text) | proved |
| Disposition is `attachment` unless inline was asked **and** the kind is an image | proved |
| An `Accepted` file's sniffed kind is allowed and its size is within the declaration | proved (ghost invariant) |
| Round trip encode -> parse; agreement with an independent reference reader; fuzz; streaming prefixes; 64 MiB upload | tested (`files_check`, 86,214 checks) |
| Atomic write, dedupe, digest-checked reads, tenant scoping, refcounted delete; eight `Files` handles on split write handles saving identical and distinct content, deleting, and saving/deleting the same content interleaved (a saved upload always reads back; no orphaned blob, no temp file); handles without a shared critical section converge; a delete under a save, held at a fixed point (deterministic); a removal that errors after taking effect still recounts; crash leftovers (`collect`, `clear_temp`) | tested (`files_store_check`, 112 checks) |
| SHA-256 (`cascabel_authz::sha256`), UTF-8 validity (`cascabel_ws::is_utf8`) | proved in their crates |
| The OS: `rename` is atomic, `fsync` persists, `getrandom` is random | trusted |

## Several handles (workers, threads)

Each writer needs its own write capability, so a second writer (a job worker, another thread)
gets its own handle: `let worker_files = files.handle(db.split())?;` with the store shared as
`Arc<DiskStore>` (`impl BlobStore for Arc<T>`). Handles save and delete at the same time:
blob writes (temp file, fsync, rename) run in parallel; only "blob there, insert the
reference" and "delete the reference, count, remove the blob" are serialised, by a section
the handles share. So a committed reference always has its blob.

Handles that do not share that section (two `Files::new`, two processes) are kept consistent
by order alone: a save re-checks its blob after its reference commits, and a delete that
removed a blob counts again and puts the bytes back if a save got in. A read there can see
`Missing` for a moment. After a crash, `files.collect(&digest)` removes a blob no reference
uses, and `DiskStore::clear_temp()` (at start-up) removes half-written temp files.

## Supported multipart subset (RFC 7578)

Opening delimiter at byte 0 (no preamble); epilogue empty or one CRLF; headers end with
CRLF CRLF; each header line is `token ":" value` with no control bytes; exactly one
`Content-Disposition: form-data; name=...` per part, `filename` optional, values quoted
(no escapes) or tokens; other headers (Content-Type included) are read and ignored;
`filename*` is ignored. The boundary is 1..70 bchars, from exactly one `boundary=` param.

## Do not

- Do not use the client's Content-Type or file extension for anything. The kind is `sniff`'s.
- Do not store or show `Part::filename()` bytes from somewhere else; use the `Blob`'s name.
- Do not build paths yourself. Use `blob_path(root, &digest)`; `Digest` only comes from `Digest::of`/`from_hex`.
- Do not serve a file without all six headers from `download_headers`.
- Do not add SVG or HTML kinds: they run script when served inline from your origin.
- Do not open `Db` handles to the reference entity beside `Files`; that bypasses the tenant scope.
- Do not make a second write handle with `Files::new` on the same store; use `files.handle(db.split())`,
  which shares the critical section. Two processes on one root and one database end consistent
  (see "Several handles" above) but a read can briefly see `files.store.missing`.
- Do not pass a body larger than `uploads.limits().max_total()` to `receive`; cap it in the server first: `Router::secure(access).body_limit(uploads.limits().max_total())` refuses a larger request before reading its body.

## Errors

Every error has `code() -> &'static str`: `files.multipart.*` (12), `files.upload.*` (10),
`files.decl.*` (7), `files.store.{io,corrupt,missing}`, `files.db`, `files.reference.bad`.
Codes are stable; `files_check` checks they are distinct.

## Save/delete ordering: what a `BlobStore` must do (S3 and other remote stores)

`BlobStore` is the seam (`put`, `read(&Blob)`, `remove`, `contains`). `Files` keeps a committed
reference from losing its blob by an ordering it runs over any store. Handles made with
`files.handle(..)` also share an in-process critical section; between processes (or two
`Files::new`), the ordering alone is what holds. A remote store (S3) is always in the second
case, so it must meet this contract.

What `Files` does (files/store `save` and `release`):

1. save: `put` the blob (outside the critical section); inside it, `contains`, and `put` again
   if the blob is gone; insert the reference (commit); then `contains` **again**, after the
   commit, and `put` the bytes back if the blob is gone.
2. delete: delete the reference (commit); count references to the digest; if none, `read`
   the bytes (to put back if needed), `remove` the blob, and count **again**, whether `remove`
   returned `Ok` or an error; if a reference appeared, `contains`, and `put` the bytes back if
   the blob is gone. A `remove` error is returned after this recount.
3. `collect(&digest)` (orphans after a crash) follows step 2 for a digest with no reference.

What the store must guarantee for this to work:

| the store must | why |
|---|---|
| answer `contains` from the store's state at the time of the call, never from a cache or an earlier answer | the save's re-check after its commit must see a removal that happened before it |
| return from `remove` only after the removal has taken effect, or report an error | the delete's recount must come after the removal; a removal that may still take effect later is an error, and an error still leads to the recount (step 2) |
| make `put` after a removal store the bytes again (not skip it because of a remembered "already there") | the repair in steps 1 and 2 is a `put` |
| store only the bytes whose digest is the key | two writers of one key then write the same bytes, so the order of two `put`s does not matter |
| give read-after-write order per key (a `contains`/`read` applied after a `put`/`remove` took effect sees it) | all of the above relies on it; an eventually consistent store does not meet this contract |

The references must be in one database, where a count that starts after a commit sees it.

Residual windows (all stores, unshared handles only): a reader can see `files.store.missing`
for a moment between a removal and its repair; a process that dies after a removal took effect
and before its recount, while another process's save of the same content committed in between,
leaves that reference without its blob until the same content is saved again; a removal applied
by a remote store after its recount (an abandoned request applied late) is outside what `Files`
can see; if the save's repair `put` itself fails, `save` returns the error with the reference
already committed; and a save/delete/delete race can leave an unreferenced blob (orphan, not a
dangling reference), which `collect` removes. An S3 store needs HTTPS, SigV4 signing and
credentials; it is developed in its own lane (`s3/`), against this contract.
