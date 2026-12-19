# Configuration: for an agent building an app

Crate `cascabel_config` (Rust dialect; tested, not proved). You declare every setting the app
reads at start-up, once, with its type, default and help; the framework loads them all
together, refuses to start on any problem (listing names and reasons, never values), and prints
the declaration as a table for review. The design is
[docs/access-control.md §6](../docs/access-control.md#6-configuration-is-a-declaration).

## What to declare

| Call on `ConfigDecl` | Declares | Returns |
|---|---|---|
| `text(name, default: Option<&str>, max_len, help)` | printable ASCII (0x20..0x7e), 1 to `max_len` bytes | `TextKey` |
| `int(name, min, max, default: Option<i64>, help)` | a decimal integer in `min..=max` | `IntKey` |
| `flag(name, default: bool, help)` | `true`/`false`/`1`/`0`; always has a default | `FlagKey` |
| `hosts(name, default: Option<&str>, help)` | comma-separated `host` / `host:port` entries, lowercase-normalized; refuses schemes, paths, queries, `@`, `*`, whitespace, control bytes, invalid ports | `HostsKey` |
| `secret(name, min_bytes, help)` | lower-case hex of at least `min_bytes` bytes; **no default parameter**, so always required | `SecretKey` |

A default of `None` makes the setting required. Names are upper-case letters, digits and `_`
(checked by `load`). Values are read back from the loaded `Config` only through the key the
declaration returned: `cfg.text(TextKey) -> &str`, `cfg.int(IntKey) -> i64`,
`cfg.flag(FlagKey) -> bool`, `cfg.hosts(HostsKey) -> &[String]` (`cfg.host_strs(HostsKey) -> Vec<&str>`
for `SecureBuilder::allowed_hosts`), and `cfg.take_secret(SecretKey) -> Secret`, which moves the secret
out once (a second take panics). `parse_host_list(raw: &str)` exposes the host-list validator directly.
`decl.table()` renders the declaration as Markdown;
`decl.settings()` gives the same as values (`Setting { name, kind, default, help }`).

Loading: `decl.load_env(app)` reads the process environment; on any problem it prints
`APP: configuration refused, N problem(s); not starting:` and one `  NAME: reason` line per
problem to standard error, and exits 1, before the server binds. `decl.load(&lookup)` is the
same with any `Fn(&str) -> Option<String>` (a test's table) and returns the problems instead.

## A complete example

`config/usage/minimal.rs`, built against the repository's unproved build and run (2026-12-19):

```rust
// The example in ../USAGE.md (which shows exactly this file). Build: see USAGE.md.
use cascabel_authz::Hmac;
use cascabel_config::ConfigDecl;

fn main() {
    // 1. Declare every setting once. Each call returns the typed key the value is read by.
    let mut decl = ConfigDecl::new();
    let host = decl.text("HOST", Some("127.0.0.1"), 64, "address to listen on");
    let port = decl.int("PORT", 1, 65535, Some(4731), "TCP port");
    let insecure = decl.flag("DANGEROUSLY_INSECURE_COOKIES", false, "drop Secure and __Host- (local http only)");
    let key = decl.secret("SESSION_KEY", 32, "HMAC-SHA-256 key for session cookies");

    // 2. The reviewer reads this table, not the code.
    print!("{}", decl.table());

    // 3. Load. A real app calls `decl.load_env("app")`, which reads the environment, prints
    //    every problem and exits 1 before binding. Here: a lookup table, as a test would.
    let env = |table: Vec<(&'static str, &'static str)>| {
        move |name: &str| table.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    };
    let bad = env(vec![("PORT", "70000")]);
    match decl.load(&bad) {
        Ok(_) => println!("unexpected: loaded"),
        Err(issues) => {
            for i in issues.iter() {
                println!("refused {}: {}", i.name, i.reason);
            }
        }
    }
    let good = env(vec![("SESSION_KEY", "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff")]);
    let mut cfg = match decl.load(&good) {
        Ok(cfg) => cfg,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("{}: {}", i.name, i.reason);
            }
            std::process::exit(1);
        }
    };

    // 4. Read values by key; move the secret into its one consumer.
    println!("listen on {}:{}, insecure cookies: {}", cfg.text(host), cfg.int(port), cfg.flag(insecure));
    let sessions = Hmac::from_secret(cfg.take_secret(key));
    println!("session key ready (an HMAC tag is {} bytes)", sessions.tag(b"x").len());
}
```

It prints the review table, then:

```
| setting | type | default | required | help |
|---|---|---|---|---|
| `HOST` | text, at most 64 bytes | `127.0.0.1` | no | address to listen on |
| `PORT` | integer 1..=65535 | `4731` | no | TCP port |
| `DANGEROUSLY_INSECURE_COOKIES` | flag | `false` | no | drop Secure and __Host- (local http only) |
| `SESSION_KEY` | **secret**, hex, at least 32 bytes | none | yes | HMAC-SHA-256 key for session cookies |
refused PORT: must be in 1..=65535
refused SESSION_KEY: required secret is not set
listen on 127.0.0.1:4731, insecure cookies: false
session key ready (an HMAC tag is 32 bytes)
```

To build it yourself: `config` has no `crates.txt`, so link it like a `build.sh` binary with
direct dependencies `core std cascabel_authz cascabel_config` (the root `build.sh` builds
`cascabel_authz` and `cascabel_config`). The board (`examples/board/src/main.rs`) is the full
use: its `config_decl()` and `--review`.

## Typed errors

`load` returns `Err(Vec<ConfigIssue>)`, every problem at once, in declaration order.
`ConfigIssue { name, reason }` holds the setting's name and one of these reasons (never the
value):

| Reason | When |
|---|---|
| `declared twice` | two declarations with one name |
| `a setting's name is upper-case letters, digits and _` | a bad name |
| `required setting is not set` / `required secret is not set` | no value and no default |
| `must be 1 to N printable ASCII bytes` | text empty, too long, or not printable ASCII |
| `is not a decimal integer` / `must be in MIN..=MAX` | int |
| `must be true, false, 1 or 0` | flag |
| `must be a non-empty comma-separated list of hosts` / `contains an empty host entry` / `invalid hostname` / `contains an invalid port (must be 1..=65535)` / ... | hosts |
| `must be lowercase hex` / `must be at least N bytes (2N hex digits)` | secret |

Reading a value with a key from another `ConfigDecl` panics
(`configuration key NAME belongs to another declaration`), as does a second `take_secret`.

## What the compiler refuses

`config/` has no `broken/` folder; each line below was built against this crate on 2026-12-19
and refused with exactly that one error. The `Secret` line is also `authz/broken/show_secret.rs`.

| You write | Error |
|---|---|
| `cfg.int("PORT")` | ``expected `IntKey`, found `&str` `` |
| `cfg.int(host)` (a `TextKey`) | ``expected `IntKey`, found `TextKey` `` |
| `decl.secret("KEY", 32, Some("00"), "help")` (a default for a secret) | `this call takes 3 arguments, but has 4` |
| `println!("{}", cfg.take_secret(key))` | `` `Secret` doesn't implement `Display` `` |

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| Every missing or invalid setting is reported together, by name and reason, and no reason repeats the value | tested (`config_check`, 14 checks, run by the root `check-with-rattle.sh`) |
| Missing or invalid configuration stops start-up before the server binds | tested (`live-with-rattle.sh`, the board) |
| A value is read only through its declaration's typed key | type (does not compile, above) |
| A secret has no default and cannot be formatted, logged or cloned | type (`Secret` in `cascabel_authz`: no `Debug`, `Display`, `Clone`, accessor) |
| A secret's bytes leave only through `Hmac::from_secret` or `Secret::password_hash` | type (no other method on `Secret`) |
| Parsing (`parse_int`, hex) | tested, not proved: `cascabel_config` has no contracts and no `BUILD.bazel`; hex decoding is `cascabel_authz::hex_decode`, proved to accept only canonical lower-case hex |
| The environment itself | trusted |

## Do not

- Do not read `std::env::var` anywhere else: every setting goes through the declaration, so the
  review table is the whole configuration.
- Do not hard-code a secret or give it a default: declare it with `secret` and pass the
  environment variable at deploy time.
- Do not keep a `Secret` around or copy it into a string: `take_secret` it once, straight into
  its consumer (`Hmac::from_secret`).
- Do not turn a safety off by default: a flag that weakens security is named `DANGEROUSLY_...`
  and defaults to `false`.
- Do not load per request: load once at start-up and share the values.
