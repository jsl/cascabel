# cascabel_richtext: proof status

`richtext/src/*.rt` is plain Rattle (9 modules, 2,859 lines; the largest is `block.rt`, 713
lines). Specs are `specs/Lib.antt` (the `IsRich` grammar, `rich_markup`, plain-input and
plain-output predicates); the answers are `proofs/` (default tactic with seven lemmas,
loop invariants and measures in `Invariants.antt`, 30 hand answers in `Answers.antt`, eight
lemmas in `Lemmas.antt`). There are **no axioms, no postulates, no holes, and no module is
marked unproved** (`BUILD.bazel`). The only dependency is `cascabel_core`, a proved crate.
`tests/self_check.rs`, `examples/minimal.rs` and `tools/render.rs` are Rust dialect, tested,
not proved. All 132 functions of the crate are in the verified build's `proved` list.

The library is optional: no crate in the repository depends on `cascabel_richtext`, and it
asks for no change to core.

## What the checker accepted

Run on 2026-12-19 on `main` db3fc2b plus this change (worktree `$CASCABEL_ROOT`):

```
tools/agent/check richtext --planted --write-status
  build      passed  2 crates stepped, 3 binaries linked
  selfcheck  passed  344 counted checks, 0 failed; richtext_example exit 0
  broken     passed  6 of 6 must-not-compile demos refused with the expected error
  verify     passed  1 of 1 targets proved (132 of 132 functions; axioms: none, unproved modules: none)
  planted    passed  19 of 19 planted bugs refused by the verified build
  contracts  passed  1 lint warning (parse's ensures only bound its output)
```

`status.json` is that run's record. There is no `CONTRACTS.lock`: a person approves the
contracts first.

## Each property and how it is guaranteed

**Proved** = an `ensures` (or ghost invariant) checked by the verified build. **Type** = the
compiler refuses the alternative (a `broken/` demo shows it). **Tested** = `richtext_check`.

| Property | How | Where |
|---|---|---|
| Every `to_html` result is in the allow-list grammar `IsRich policy`: only `p h2 h3 h4 em strong code pre ul ol li div a br hr`, only `href`/`rel`/`class` with the fixed values | **Proved** | `render::to_html` `rich`; each builder (`wrap`, `heading`, `link`, `code_span`, `code_element`, `code_block`, `rule`, `hard_break`, `leaf`, `render_range`, `render_doc`) ensures `IsRich` |
| `IsRich` output is core `IsMarkup` (balanced, escaped text, valid names) | **Proved** | `specs.rich_markup` (a total function from `IsRich` to `IsMarkup` derivations) |
| Every `href` passed core's `href_ok` (same-origin path; no scheme, no `//host`) | **Proved** | `IsRich.link` needs `href_ok h`; `render::link` re-checks with `is_href` |
| Every link has `rel="nofollow noopener ugc"` | **Proved** | `IsRich.link` fixes the attribute bytes |
| No heading above the floor, so never `h1`; no element whose switch is off | **Proved** | `IsRich.h2/h3/h4` need `headings` and `floor ≤ level`; `quote`, `bullets`, `numbered`, `item`, `code`, `code_block`, `link`, `rule` need their switch; `Policy` ghost invariant `2 ≤ floor ≤ 4` |
| A code block's class is `language-` + a token of `[A-Za-z0-9_+.#-]` | **Proved** | `specs.CodeElement`, `render::is_lang` ensures `lang_ok` |
| A plain line renders as exactly `<p>` + `escape_text` of the input without its trailing spaces + `</p>` | **Proved** | `to_html` `plain`, `render::is_plain` ensures `plain_input`, `render::content_len` ensures `specs.content_len` |
| The plain fast path and the general parser give the same bytes | **Tested** (8,086 inputs, 4,011 on the fast path) | `richtext_check` `plain_agreement` |
| `Err(TooLarge)` exactly when the input is over `max_input`, and no other error | **Proved** | `to_html` `refused`, `only`; `parse`, `plain_text`, `plain_line` `refused` |
| A parsed `Doc` has at most `max_nodes` events, and `max_nodes ≤ HARD_MAX_NODES` | **Proved** | `Doc` ghost invariant; `Sink::finish`, `parse` `cap`; `Policy` invariant |
| Rendering recursion is bounded (depth ≤ `MAX_DEPTH`) | **Proved** | `render_range` `requires depth ≤ MAX_DEPTH`, size `MAX_DEPTH − depth` |
| Total: every function ends, no out-of-bounds index, no overflow | **Proved** | `#[total]` everywhere, loop measures in `Invariants.antt` |
| `plain_text` holds no control byte but `\n`; `plain_line` none at all and at most `max_len` bytes | **Proved** | `plain::plain_text` `clean`; `plain::plain_line` `clean`, `short` |
| Policy fields, the `Doc`'s cap, and the `Result`s cannot be bypassed | **Type** | `broken/forge_policy.rs`, `unchecked_floor.rs`, `forge_doc.rs`, `grow_doc.rs`, `unchecked_size.rs`, `text_as_markup.rs` |
| No XSS vector survives: 86 vectors × 3 policies, independent tag scanner | **Tested** | `richtext_check` `xss` |
| Only same-origin targets become links under any policy: 40 obfuscated targets × 8 link shapes × 12 policies (the list is in `docs/richtext.md`) | **Proved** (the `href_ok` row) and **tested** | `richtext_check` `restricted_links` |
| Parser agrees with CommonMark where in scope: 432/652 overall, 392/430 outside the deliberately unsupported sections | **Tested** (by hand, not in the gate: the spec is CC-BY-SA and not committed) | `scripts/differential.py` |
| Caps and termination on random and pathological input (4,000 random documents, 14 × 100 KB pathological cases, worst ≈ 10 ms) | **Tested** | `richtext_check` `fuzz`, `pathological` |
| The parser builds the right structure (CommonMark semantics) | **Tested** only | the contracts say what the output may contain, not that it is the CommonMark reading |
| Linear time | **Argued** (`docs/richtext.md`, Complexity) and **tested** | no cost contract |

## Planted bugs (19, all refused)

href not re-checked; links ignore the switch; text as raw HTML; code text unescaped; floor
dropped for h2; `h1` for a top heading; headings ignore the switch; an `id` on the quote `div`;
`rel` without `ugc`; unvalidated language class; lists ignore the switch; node cap not
enforced in `finish`; nesting one level past the policy's depth; plain fast path drops the
text; floor 1 accepted; `plain_text` keeps a control byte; `plain_line` one byte over
`max_len`; an oversized input parsed anyway; the fast path keeps a line's trailing spaces.

## Open

- The parser's structure is tested, not proved (no CommonMark model in the specs).
- `parse`'s `ensures` only bound its output (the one lint warning).
- The overflow fallback (one escaped paragraph) is in `IsRich` (proved) but its exact bytes
  are stated only by the plain-paragraph contract when the input is plain.
- That the plain fast path agrees with the general parser is tested (differential), not
  proved: the contracts state the fast path's bytes, not the parser's.

## Not supported, by decision

The library stays within core's vocabulary and asks for no core change: external links as
links (off-origin targets are text), block quotes as a `blockquote` element (they are
`<div class="blockquote">`), tables, images (alt text). See `docs/richtext.md`.
