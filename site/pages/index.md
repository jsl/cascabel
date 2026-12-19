<div class="hero">
<img src="logo/cascabel.svg" alt="Cascabel logo: a rattlesnake curled into the letter C, striking, its rattle shaking at the tail" width="168">
<div>
<h1 class="hero-title">Cascabel</h1>
<p class="hero-tagline">Web software we can trust.</p>
</div>
</div>

AI shouldn't just make web apps quick to write; it should make them fast to
run and easy to trust. Cascabel is a web framework that brings the guarantees
of [Rattle](https://github.com/anthropics/rattle) to web programming: typed
pages, routes, forms, procedures and push, compiled to small native binaries
and a WebAssembly client with no hand-written JavaScript.

**People review declarations and contracts. Agents help write the code and proofs. The proof checker checks implementations against the stated contracts.**

<div class="status-note">

**Experimental.** See [Guarantees](guarantees.md) for the exact scope of the
proofs and [Project status](status.md) for outstanding work.

</div>

## Try Cascabel 0.1.0

[Run the notes example](quickstart.md) on x86-64 Linux. The guide covers
the pinned Rattle compiler, a live request, the verified build and creating
your own application. [Release notes](release-notes.md) list the
tested configurations and open proof obligations.

## What it does

| | |
|---|---|
| **Server pages** | Typed constructors escape text and validate links and headers. |
| **Typed routes** | Declared once. Registration and links both come from the declaration, so links cannot go dead. |
| **Read and write handlers** | Read handlers receive `&S`. Write handlers receive `&mut S`. Secure routes also check request authority. |
| **Procedures and push** | Declared once; the server handler, client call and wire codec all come from the declaration. Push runs over WebSockets. |
| **Client islands** | Written as Rattle values and compiled, to JavaScript or to WebAssembly modules run by a fixed 140-line shim. |
| **Persistence** | Entity declarations drive tables, constraints, validation and form codecs. The query layer binds parameters. |
| **Access control** | Policy, route registrations and settings are declarations a reviewer reads as tables. Handlers get proof-carrying `Allowed` evidence. |

Optional extensions include [ordinary CSS with checked class names](css.md)
and [second-factor sign-in](mfa.md). Each guide lists what the types enforce,
what the build proves and what the tests cover.

## A contract is what you review

```rust
// core/src/lib.rt
#[total]
pub fn escape_text(text: &[u8]) -> Vec<u8>
    ensures { result ≡ specs.escape_text text.now }      // exactly what it returns
    ensures safe { specs.text_safe result ≡ true }       // no raw < or > survives
```

Any body that passes the verified build against this contract is acceptable,
whoever or whatever wrote it. See [Writing contracts](contracts.md).

## What is proved

| Crate | Verified build |
|---|---|
| `core/`: escaping, HTTP parsing, paths | Whole crate proved, no axioms |
| `ws/`: WebSocket codec | Whole crate proved, no axioms |
| `authz/`: access decisions, evidence, sessions | Whole crate proved, no axioms |
| `json/`: decoder | Whole crate proved, no axioms |
| `concurrency/`: lock order, linear tokens | Whole crate proved, no axioms |
| `client/expr/`: widget language | Whole crate proved, no axioms |
| `db/schema/`, `db/query/` | Schema excludes the self-check harness. Query has no module exclusions. |
| `client/wasm*` | Verified targets with open end-to-end compiler agreement obligations |
| `db/sqlite` | Two conditional binaries with 26 foreign assumptions. The production fixture is tested only. |
| `client/js` | Tested only |

See [production evidence](production-evidence.md) for the ten lifecycle scenarios.

## Start here

- [Doctrine](philosophy.md): the six rules the framework is built on.
- [API overview](api.md): router, pages, forms and a short example.
- [Guarantees](guarantees.md): each one with the kind of evidence behind it.
- [Building](building.md): build the examples with a Rattle checkout.

## Contributing

AI contributions are welcome. See the [contribution guide](https://github.com/jsl/cascabel/blob/main/CONTRIBUTING.md)
for bug reports, design proposals and pull request evidence.
