# cascabel_json

A JSON decoder and its matching encoder, over byte slices. The decoder doesn't recurse, limits depth, size and
number length, refuses duplicate keys unless told otherwise, and keeps numbers as their exact text.

From [Cascabel](https://github.com/jsl/cascabel), an experimental web framework and set of libraries for
Rattle. This package works without the framework.

Start with `decode(input)` or `decode_with(input, limits)`, and `encode(&value)`.
[DEVELOPMENT.md](DEVELOPMENT.md) describes the design, the API and the limits.

## Proved

- When `decode` returns a value, the grammar in `specs/Grammar.antt` accepts the input as that value within the limits. When it returns an error, the grammar accepts no value for that input within the limits.
- `encode` writes exactly what its spec defines.
- The functions marked `#[total]` end, with no overflow, out-of-bounds index or panic, for inputs that their `requires` allow.

## Not proved

- That `specs/Grammar.antt` says what RFC 8259 means. It was written from the RFC, and people have to read it.

The project's verified build recorded these proofs with Rattle `3237c1496bb7` and no added axioms.
[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts. For a new build, use the Rattle revision
pinned in [MODULE.bazel](../MODULE.bazel).

## License

MIT or Apache-2.0, as you choose. See [LICENSE-MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE).
