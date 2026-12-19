# cascabel_flash: usage for app authors

**For:** one-shot messages after a redirect ("Saved.", "That link has expired.") and the pages
an app answers errors with (404, 403, 405, 413, 422, 429, 500, 503), as HTML or JSON.
**Not for:** messages that carry request data (a name, a count): put those on the page you
redirect to. Wired into `server/`: see [In the server](#in-the-server).

## What you declare

| Declaration | Value | What you get |
|---|---|---|
| Messages | `Catalogue::new(&[Entry::new(name, Level, text), ...])` | start-up refusal of a bad name, a duplicate, an empty or over-200-byte text, more than 256 entries; a `MessageKey` per name (`catalogue.key("saved")?`, once, at start-up) |
| Flash key | crypto's `KeyDecl::sign_tokens("flash messages", "FLASH_KEY")`, then `FlashKey::new(hmac)`; or `FlashKey::derive(&master_prk)` | HMAC-SHA-256 signing; the key is never readable |
| Error pages | `ErrorPages::defaults()`, optionally `.with(ErrorKind::NotFound, your_html)` | one page per kind, the status from the kind |

Levels are `Info`, `Success` (ARIA `status`), `Warning`, `Error` (ARIA `alert`); each renders
as `<p class="flash flash-LEVEL" role="...">`. Index = position: **append entries, never
reorder or remove one**, or a flash sealed just before a deploy names another message just
after it (for at most `FLASH_TTL_SECONDS`, 300 s).

## Complete minimal example

This is `examples/minimal.rs` (shortened at the marked line); `tools/agent/check flash` builds
it and runs `--demo`.

```rust
use cascabel_crypto::{random, HmacKey, KeyDecl};
use cascabel_flash::{
    describe_json, describe_markdown, set_cookie, take, Binding, Catalogue, Entry, ErrorKind, ErrorPages,
    FlashError, FlashKey, InternalError, Level,
};

fn messages() -> Result<Catalogue, FlashError> {
    Catalogue::new(&[
        Entry::new("saved", Level::Success, "Saved."),
        Entry::new("link_expired", Level::Error, "That link has expired. Ask for a new one."),
        Entry::new("signed_out", Level::Info, "You are signed out."),
    ])
}

fn error_pages() -> ErrorPages {
    ErrorPages::defaults()
}

fn flash_key_decl() -> KeyDecl<HmacKey> {
    KeyDecl::sign_tokens("flash messages", "FLASH_KEY")
}

fn run(key: FlashKey, catalogue: Catalogue) -> Result<(), FlashError> {
    let saved = catalogue.key("saved")?; // resolved once, at start-up: a typo fails here
    let now = 1766000000;
    let session = Binding::session(b"the session nonce Access::identify gave");

    // POST /notes: the write succeeded; redirect with "Saved." for the next request.
    let flash = catalogue.one(now, saved)?;
    let cookie = set_cookie(&key, &flash, &session);
    println!("POST /notes -> 303, Set-Cookie: {}", String::from_utf8_lossy(cookie.as_bytes()));

    // GET /notes: the browser sends the cookie back. Read it, show it, clear it.
    let header = format!("theme=dark; {}", String::from_utf8_lossy(cookie.as_bytes()).split(';').next().unwrap_or(""));
    let taken = take(&key, &catalogue, Some(header.as_bytes()), &session, now + 1);
    let html = catalogue.render(taken.flash().as_ref());
    println!("GET /notes -> 200, shows: {}", String::from_utf8_lossy(html.as_bytes()));
    match taken.clearing() {
        Some(clear) => println!("GET /notes -> Set-Cookie: {}", String::from_utf8_lossy(clear.as_bytes())),
        None => println!("GET /notes -> nothing to clear"),
    }
    // ... (the file goes on: the same cookie in another session, an internal error, a 404)
    Ok(())
}
// main: --review prints describe_markdown/describe_json; --demo uses a random key; otherwise
// the key comes from FLASH_KEY (missing: `crypto.missing_setting`, exit 1).
```

Its output (`flash_example --demo`; the key is random, so the hex differs per run):

```
POST /notes -> 303, Set-Cookie: __Host-flash=0100000000694306ac00a36acf44c300f3ebadff0e3ddf314457d96cb516692b4bf2613a29db99a7623c; Max-Age=300; Path=/; Secure; HttpOnly; SameSite=Lax
GET /notes -> 200, shows: <div class="flashes"><p class="flash flash-success" role="status">Saved.</p></div>
GET /notes -> Set-Cookie: __Host-flash=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax
same cookie, other session -> shows 0 message(s)
internal error -> 500 309 bytes, detail on the page: false
no route -> 404
flash example: ok
```

The review tables (`flash_example --review`; the JSON follows them):

```
| message | level | text |
|---|---|---|
| saved | success | Saved. |
| link_expired | error | That link has expired. Ask for a new one. |
| signed_out | info | You are signed out. |

| flash cookie | value |
|---|---|
| name | `__Host-flash` |
| attributes | `Max-Age=300; Path=/; Secure; HttpOnly; SameSite=Lax` (fixed) |
| carries | catalogue indices and an expiry, no text |
| signed | HMAC-SHA-256 over the payload and the reader's session |
| messages per flash | at most 4 |
| Set-Cookie size | at most 156 bytes |

| error | status | code | page |
|---|---|---|---|
| Page not found | 404 | not_found | default |
| Not allowed | 403 | forbidden | default |
| Method not allowed | 405 | method_not_allowed | default |
| Too large | 413 | payload_too_large | default |
| Could not process this request | 422 | unprocessable | default |
| Too many requests | 429 | too_many_requests | default |
| Something went wrong | 500 | internal | default |
| Temporarily unavailable | 503 | unavailable | default |
```

## The flow

1. A write succeeds: `let f = catalogue.one(now, saved)?` (or `catalogue.flash(now)?` and up
   to four `f.push(key)?`), then `set_cookie(&key, &f, &binding)` on the redirect.
2. The next request: `let taken = take(&key, &catalogue, cookie_header, &binding, now)`.
   `taken.flash()` is the flash or `None`; `catalogue.render(taken.flash().as_ref())` is the
   markup (none when there is nothing).
3. The same response carries `taken.clearing()` (the cookie expired) or
   `taken.replace(new_set_cookie)`. `Taken` has no `Drop`: forgetting this does not compile.

`binding` is the session that will **read** the flash: `Binding::session(nonce)` for a signed-in
visitor (the nonce `Access::identify` returns), `Binding::anonymous()` otherwise. After sign-in,
bind to the new session; after sign-out, anonymous.

## Decisions, and why

- **Catalogue keys only, no free text.** The cookie carries one byte per message. So no user
  text, PII or secret ever sits in a client-held cookie (cookies end up in proxy logs and
  browser stores), the size bound is small and fixed, the texts are reviewed in one table, and
  the only text shown is the app's own, escaped anyway. A message that needs data ("Invoice 42
  sent") belongs on the destination page. Bounded text was considered and left out for these
  reasons; it can be added as a second kind of message if a real need appears.
- **Bound to the session.** The tag covers `SHA-256("session:" ++ nonce)`, so a flash cookie
  copied from one browser into another session opens to nothing there. Cost: the integrator
  binds to the session that reads it (sign-in and sign-out above).
- **Signed, not encrypted.** The payload (version, expiry, indices) is readable by the client.
  It holds nothing secret: which catalogue message is shown.
- **Expires.** The signed payload carries an expiry (`now + 300 s`); a cookie replayed later
  opens to nothing even if the browser kept it.
- **Error pages are chosen by kind only.** `ErrorKind` has no fields; `ErrorPages::respond`
  takes only a kind. Request data and an `InternalError`'s detail have no path to a page.

## In the server

The router does the flow above for you. Declare the catalogue and key once on the builder;
handlers set and show messages through `Cx`:

```rust
let catalogue = messages()?;
let saved = catalogue.key("saved")?;                    // keep it in your state or a const fn
Router::secure(access)
    .flash_messages(catalogue, FlashKey::new(hmac))     // the key from crypto's KeyDecl
    .error_page(ErrorKind::NotFound, my_404_html)       // optional: override any page
    ...

fn create(cx: &Cx, app: &mut App, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    /* write */
    cx.flash_next(app.saved)?;                          // sealed into the 303's flash cookie
    Ok(Response::see_other(&routes::notes().href()))
}
fn notes(cx: &Cx, app: &App, allowed: &Allowed) -> Result<Html, Error> {
    let mut page = cx.flash_html();                     // "Saved." once; the cookie is cleared
    /* ... */
}
```

What the router does (`server/src/router.rs`, `server/src/flashes.rs`):

- Around classic handlers (pages, `get_for`/`post_for`, public GET/POST; not procedures or
  event streams) it calls `take` with the request's `Cookie` header and the binding of the
  request's live session (`Binding::session(nonce)`, else anonymous), and hands the flash to
  `Cx`. `Taken` is linear, so every path discharges it.
- After the handler: a flash set with `cx.flash_next` is sealed with `set_cookie`, bound to
  the session that will read it (the new one when the handler called `start_session`,
  anonymous after `end_session`); otherwise, if the handler read the flash (`cx.flash()` or
  `cx.flash_html()`), the cookie is cleared. A handler that reads nothing (an asset, a JSON
  GET) leaves it for the page. On an error the flash is kept. A response that sets or clears
  the flash cookie is `Cache-Control: no-store`; the value goes in `Response.flash`.
- Every error answer is `Response::for_error`: for 403, 404, 405, 413, 422, 429 and every
  status from 500 up, the declared page of the kind (`ErrorPages::respond`) or
  `respond_json(kind)` when the request is a procedure call, has a JSON body, or accepts JSON
  and not HTML; the response keeps the error's own status. For other client statuses (400,
  401, 409, 415, 421...) the error's client text. The detail of an internal error
  (`Error::internal`, `Error::new(5xx, ..)`) goes to the log with the method and path only;
  it is a private field of the server's `Error`, so no code outside the server can read it
  (`broken/server_error_detail.rs`, `broken/server_error_literal.rs`).

## Errors

`FlashError`, each with `code()` and `message()`: `flash.full`, `flash.unknown_key`,
`flash.bad_name`, `flash.duplicate_name`, `flash.empty_text`, `flash.text_too_long`,
`flash.catalogue_full`, `flash.empty_catalogue`, `flash.bad_clock`. Reading a flash has no
error: a missing, truncated, tampered, expired, re-bound or foreign cookie is "no flash" (and
is still cleared).

## What the compiler refuses (`broken/`, checked by `tools/agent/check flash`)

| You write | Rattle says |
|---|---|
| read with `take` and never call `clearing`/`replace` | `a value that can't be dropped is lost here` |
| `taken.clearing()`, then use `taken` again | `this value may have been moved` |
| `flash.push("Saved <script>...")` | ``expected `MessageKey`, found `&str` `` |
| `MessageKey { index: 200 }` | `` `MessageKey` has no visible field `index` `` |
| `SetCookie { bytes: b"flash=00; Path=/".to_vec() }` | `` `SetCookie` has no visible field `bytes` `` |
| `pages.respond(internal_error)` | ``expected `ErrorKind`, found `InternalError` `` |
| `response.status = 200` | `` `ErrorResponse` has no visible field `status` `` |
| `cascabel::Error::internal(..).detail` (read a 5xx detail back) | `` `Error` has no visible field `detail` `` |
| `cascabel::Error { status: 500, text: .., detail: None }` | `` `Error` has no visible field `status` `` |

What is proved, tested and trusted: [PROOF-STATUS.md](PROOF-STATUS.md).
