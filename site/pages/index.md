# Cascabel docs

Cascabel is an experimental web server and framework built with the experimental language [Rattle](https://github.com/rattle-foundation/rattle).
Define a route once, use it to serve a page and link to it from a typed view.
Validate forms, push updates over WebSockets and compile interactive components to WebAssembly or JavaScript.

**New in 0.2.2** · Database workers replace broken PostgreSQL connections, connecting to a mail server has a time limit, and a service that keeps crashing after it was ready restarts more slowly instead of stopping.

[Hello World](https://cascabel.dev/#start) · [Run the 0.2.2 notes app](quickstart.md) · [Read the release notes](release-notes.md) · [Build the current sources](building.md)

<div class="status-note">

**The release verification run proved 109 of 121 Bazel targets.** The [verification report](status.md)
lists the remaining twelve. [Guarantees](guarantees.md) explains which
properties are checked, which rely on foreign code and which are tested.

</div>

## What it does

| | |
|---|---|
| **Server pages** | Typed constructors escape text and validate links and headers. |
| **Typed routes** | Registration and links share the same declaration and parameter types. |
| **Read and write handlers** | Read handlers receive `&S`. Write handlers receive `&mut S`. Secure routes also check request authority. |
| **Procedures and push** | Declared once; the server handler, client call and wire codec all come from the declaration. Push runs over WebSockets. |
| **Client islands** | Written as Rattle values and compiled, to JavaScript or to WebAssembly modules run by a fixed 200-line shim. |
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

The first clause specifies the exact output. The second rules out raw angle brackets.
When the implementation changes, the verified build checks both clauses again. See [Writing contracts](contracts.md).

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

AI contributions are welcome. See the [contribution guide](contributing.md)
for bug reports, optional design proposals and pull request evidence. The [model credits](models.md)
describe how agents helped build the first release.

Cascabel turns typed components into JavaScript. Help us prove the generated code behaves like the original.
New to proofs? [Bound the size of a JavaScript string literal](https://github.com/jsl/cascabel/issues/89).
Know Rattle? [Connect the JavaScript compiler to the checked client model](https://github.com/jsl/cascabel/issues/90).
You can also [browse all open tasks that need help](https://github.com/jsl/cascabel/issues?q=is%3Aissue%20state%3Aopen%20label%3A%22help%20wanted%22). Comment on the issue you choose.
