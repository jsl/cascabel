# Input safety in Cascabel

An application can inherit a proof by using the usual framework operation. Every proof we add should make the next application easier to write.

We land reviewed changes on `main`. Start a branch there and send a focused pull request back to `main`. The [first proof walkthrough](#your-first-proof) needs only the core library. You can work through it without a database or a running server.

## Follow one field

A customer enters the name `O'Brien & "Co"`. The apostrophe belongs in the name. Save the original value and encode it when you know where it will appear. Even a form that fails validation may have to redisplay that name.

| Destination | Representation of the name |
| --- | --- |
| Database query | One bound value containing the original name |
| HTML text | `O'Brien &amp; "Co"` |
| Double-quoted HTML attribute content | `O&#39;Brien &amp; &quot;Co&quot;` |
| JSON string including quotes | `"O'Brien \u0026 \"Co\""` |

The [core self-check](../core/check/main.rs) exercises the three output encodings. The [query self-check](../db/query/src/selfcheck.rs) compares SQL text and parameter lists separately.

## What an application inherits

| Use this path | Checked property | What the application still owns |
| --- | --- | --- |
| [Changeset validation](../db/schema/src/changeset.rt) | A successful `validate` returns a `ValidRow` whose values conform to its schema. | Choose the intended schema. Derive ownership from the authenticated context. Pass the list of editable field indices as `allowed` to `cast_form` and `cast_json`. Avoid `valid_from_json` for partial permissions because it allows every field, including server-owned fields. |
| [Data statement renderer](../db/query/PROOF-STATUS.md) | For a fixed schema and statement structure, changing bound values leaves SQL text unchanged (Q2). The renderer returns those values in the specified order (Q3). | Use the rendered statement and parameters together. Map sort and column choices to declared alternatives. Driver execution needs separate evidence. |
| [HTML and JSON constructors](../core/PROOF-STATUS.md) | The text and attribute encoders produce their specified escapes. The JSON string helper appends a quoted encoding whose content has no literal angle brackets or ampersands for byte input. | Choose the constructor for the destination. HTML text escaping alone cannot establish that a URL is local. Use `Href` for local links. |
| [Scoped writes](../scope/rule/PROOF-STATUS.md) | On an owned table, `tenant_row` returns the exact row if its declared account column matches and refuses a mismatch. | Supply the authorized account and database. Pass the row's own table as `entity`. The write path is exercised separately from the rule. |

Use server-side validation even when a client form checks the same fields. See the [guarantee inventory](guarantees.md) for proof coverage, exclusions and test evidence. None of these properties establishes that arbitrary application code can safely run a command constructed from a field.

## Your first proof

How large can a display name get when rendered as HTML text? An ampersand becomes `&amp;`, five bytes. The other text escapes are shorter. Even a name made entirely of ampersands fits within five times its input byte length.

Read [the byte mapping](../core/specs/Lib.antt), [the function contract](../core/src/lib.rt) and [the proof](../core/proofs/Safety.antt). Search for `escape_text-bound`. The proof first bounds one byte, then uses the length of concatenated lists to extend the bound to any input. The function's exact-output contract connects the theorem to the implementation. This bounds the encoded content alone. Tags, enclosing markup and the rest of the response cost additional bytes.

Use the current Cascabel sources. The [quickstart](quickstart.md) uses an older compiler and a release that predates this theorem. On x86-64 Linux, check the [build requirements](building.md#requirements), including Python 3.11 or later, a C compiler and Bazel 9.3.1.

```sh
git clone --branch main https://github.com/jsl/cascabel.git cascabel-input
cd cascabel-input
```

From that directory, [install the pinned Rattle tools](building.md#install-rattle) and [set the environment](building.md#environment). Keep the same shell so both checks use the exported `RATTLE_CHECKOUT`.

```sh
tools/agent/check core --fast
VERIFY_STRICT=1 ./verify.sh //core:cascabel_core
```

The fast check runs the core self-check in an unproved build. The strict check verifies the theorem. In a disposable branch, try changing the final factor from five to four. A single ampersand disproves that claim. Check that the theorem step rejects the change, restore five and rerun. An environment or syntax error tells you nothing about the bound.

> **Earlier run.** Both checks passed at Cascabel `3c7e383` with Rattle `3237c149`. To repeat that run in a separate directory, follow [quickstart steps 1–3](quickstart.md#steps) and clone Cascabel as above beside `rattle/`. After `cd cascabel-input`, run `git checkout --detach 3c7e383`, `unset RATTLE` and `export RATTLE_CHECKOUT="$(cd ../rattle/rattle && pwd)"` before the two checks.

Two small extensions are available to contributors.

- **HTML attributes.** Prove an upper bound for `escape_attribute`. A double quote becomes `&quot;`. Check empty input and a string of quotes.
- **JSON strings.** Prove an upper bound for `json_escape`. An ampersand becomes `\u0026`. Distinguish the content from the two surrounding quotes added by `push_json_string`.

Browse [good first issues](https://github.com/jsl/cascabel/labels/good%20first%20issue) or propose a different small theorem. Follow [Contributing](../CONTRIBUTING.md) and [AGENTS.md](../AGENTS.md). Include the property, one example that reaches the bound, a deliberately false variant, the verifier result and any skipped checks. Keep the reviewed specification and trust assumptions intact. AI-assisted contributions are welcome. Tell reviewers which tool and model helped and what you checked yourself.

## Future proof proposals

These are proposals for discussion. Start with a small property that two unrelated applications could use.

| Question | A useful first result |
| --- | --- |
| Can an external field change a server-owned value? | Connect the field allowlist to the exact assembled row. Cover defaults on creation, omitted fields on update and explicit nulls separately. |
| Does the driver execute the checked request? | Connect rendered SQL, parameter order and values to one selected backend call. Include two same-typed values exchanged by mistake. |
| What can a handler do? | Describe a restricted handler interface with explicit authority for storage, network calls and jobs. Account for dependencies and foreign calls before making process-execution claims. |
| Can data leave through another channel? | Check path confinement, response size bounds and which fields public errors or live events may disclose. Include rejected requests. |

## Design references

[Ur/Web](https://adam.chlipala.net/papers/UrWebPOPL15/) makes SQL and markup structured parts of the language. [Yesod forms](https://www.yesodweb.com/book/forms) compose typed fields with checks, while [Hamlet](https://www.yesodweb.com/book/shakespearean-templates) distinguishes ordinary escaped text from trusted markup. [Servant](https://docs.servant.dev/en/latest/cookbook/custom-errors/CustomErrors.html) handles request parsing failures at the API boundary. Together these examples suggest a practical division of work. Parse at entry, keep the original data, and let the destination API choose its representation.
