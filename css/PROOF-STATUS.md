# cascabel_css: proof status

`css/src/*.rt` is plain Rattle (7 modules, 2,032 lines); `css/html/src/lib.rt` (35 lines) is the
seam crate. Specs are `specs/` (`Model.antt`: names, class lists, found names, membership;
`Naming.antt`: injectivity; `Policy.antt`: accepted and off-origin resource targets, ASCII
lower-casing); answers are `proofs/` (default tactic, loop invariants and
measures, recursion sizes for the selector check, list lemmas, one hand answer). There are
**no axioms, no postulates, no holes, and no module is marked unproved** (`BUILD.bazel`).
Dependencies: `cascabel_assets` and `cascabel_crypto` (both proved crates on main); the seam
also uses `cascabel_core`. `tests/self_check.rs`, `examples/*.rs` are Rust dialect, tested,
not proved. No `CONTRACTS.lock` is committed: candidates are for human review.

## What the checker accepted

Run on 2026-12-19 in `$CASCABEL_ROOT` (branch `rec/css`, after merging origin/main
`4a08936`), at commit `5e2d41a`:

```
CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/rec-css/agent tools/agent/check css --planted --write-status
  build      passed  15 crates stepped, 3 binaries linked
  selfcheck  passed  3 self-check binaries, 582 counted checks, 0 failed
  broken     passed  6 of 6 must-not-compile demos refused with the expected error
  verify     passed  1 of 1 targets proved (cascabel_css, 94 of 94, axioms: none, unproved modules: none)
  planted    passed  37 of 37 planted bugs refused by the verified build
  contracts  passed  0 lint warnings

tools/agent/check css/html --planted --write-status
  verify     passed  cascabel_css_html, 2 of 2
  planted    passed  1 of 1

VERIFY_STRICT=1 ./verify.sh //css:cascabel_css //css/html:cascabel_css_html   -> 2 of 2 proved
css/tests/browser_check.sh
  page       linked=true applied=true
  scanner    3,087 inputs, 209 found names, 0 outside Chromium's set
  policy     893 accepted inputs applied, 0 CSP violations, 0 requests under another Host,
             113 same-origin requests; 42 refused off-origin controls caused 24 violations
css/tests/policy_mutants.py   -> 19 of 19 test-only mutants caught by css_check
```

`status.json` and `html/status.json` are those runs' records.

## Each property and how it is guaranteed

**Proved** = an `ensures` or ghost invariant checked by the verified build. **Type** = the
compiler refuses the alternative (a `broken/` demo shows it). **Tested** = `css_check` or the
browser check. **Argued** = reasoning in the docs, not checked.

| Property | How | Where |
|---|---|---|
| Namespaces `[a-z][a-z0-9]*` ≤ 24, names `[a-z][a-z0-9-]*` ≤ 48; `parse` accepts exactly these | **Proved** | `name::is_namespace`, `is_name`, `Namespace::parse`, `Name::parse` |
| Class naming `ns_name` is injective on valid namespaces | **Proved** | `specs/Naming.antt` `class_name-injective` |
| A class cannot be declared after finalization | **Type** | `finalize(self)`; `broken/declare_after_finalize.rs` |
| Only a finalized stylesheet issues handles; no forged handle or `Linked`; no string as a class; no class of another marker | **Type** | private fields; `broken/class_before_finalize.rs`, `forge_class.rs`, `forge_linked.rs`, `string_as_class.rs`, `class_of_other_sheet.rs` |
| `Linked::class` issues a handle only for a name the finalized declaration holds, named `class_name ns name` | **Proved** | `Linked::class` `issued` |
| Every declared class of a `Linked` is among the names the scan found in the checked bytes | **Proved** | `Linked`'s ghost invariant; `link::all_found_in`; `Linked::classes` `present` |
| `finalize` lists every missing class, refuses unknown, non-CSS and changed assets | **Tested** | `css_check` finalize and regression sections |
| The checked bytes are the manifest's bytes (SHA-256 gives the entry's fingerprinted path) | **Tested** (relies on SHA-256 and the 64-bit fingerprint) | `css_check` `bytes_mismatch` |
| `scan_classes` is total, in bounds, terminates; found names are valid found names; ≤ 4096; > 2 MiB refused | **Proved** | `#[total]` and its goals; `ClassSet` ghost; `scan_classes` `names`, `too_large` |
| The selector check is total and terminates | **Proved** | `selector.rt` loop measures, recursion sizes |
| A found name occurs in the file as `.N` not followed by an identifier byte | **Tested** | 20,000 fuzz inputs |
| A found name is a class (outside parentheses) of a style rule Chromium keeps | **Tested** | `tests/browser_check.sh` differential, 3,089 inputs |
| What the scanner does and does not recognise (comments, strings, escapes, nesting, at-rules, selector subset) | **Tested** | 89 corpus cases |
| Class lists are `[a-z0-9_-]` names separated by single spaces | **Proved** | `Classes`, `ClassAttr` ghosts (`class_list_ok`, `words_ok`); `specs` `words-join`, `words-class_name` |
| `Classes::with` appends exactly ` NAME` (or `NAME` first); past 32 it adds nothing and marks full | **Proved** | `Classes::with` `added`, `over`, `kept_full` |
| A full `Classes` is refused by `attr` and `ClassAttr::with` (`class_list_full`) | **Proved** | `Classes::attr` `full`, `ClassAttr::with` `full` |
| The joined total past 32 is refused; the boundary 32 passes | **Tested** | `css_check` 32 / 33 and 20+12 / 20+13 |
| `with_classes` writes exactly ` class="NAMES"` (escaping is the identity on class lists) | **Proved** | `css/html` `with_classes`, `class_list-escape` |
| The served page applies declared classes from the served file | **Tested** | `tests/browser_check.sh` |
| **Resource policy** (stylesheets linked through `finalize` only) | | |
| `resource_policy` is total, in bounds, terminates; > 2 MiB refused | **Proved** | `#[total]`, loop measure; `resource_policy` `too_large` |
| A resource target is accepted only when `specs.local_target` holds (`is_local_target` is exactly that predicate) (1..2048 bytes of `[A-Za-z0-9-._~/%?=&#+,@]`, not starting with `//`) | **Proved** | `is_local_target`, `is_target_byte`, `all_target_bytes`, `starts_two_slashes`; `target_verdict` `accepted` |
| A target with a `:` anywhere or a leading `//` is refused as `off_origin_resource` | **Proved** | `has_colon`; `target_verdict` `off` |
| ASCII lower-casing for keyword and function names | **Proved** | `ascii_lower` |
| `finalize` makes no `Linked` without running the policy | **Type** | `PolicyChecked`'s field is private to `policy`; `Linked` holds one (a construction elsewhere in the crate does not compile; tried, not kept as a demo) |
| The pass finds every resource position: `@import` in any case, `url(`, resource functions; comments and other strings inert but hiding nothing; escapes in at-keywords and function names refused; bad strings, unterminated constructs, UTF-16 byte-order marks refused | **Tested** | 175-case corpus through `finalize` (77 accepted, 98 refused), 5,000-input fuzz, `tests/policy_mutants.py` (19 mutants, each caught) |
| `is_resource_function` names `src`, `image`, `image-set`, `cross-fade` and their `-`-suffixed forms | **Tested** | `css_check`; mutants `no-image-set`, `no-vendor-image-set` |
| Nothing the policy accepts makes Chromium request another origin | **Tested** | `tests/browser_check.sh` part 3 (CSP differential) |
| Ordinary unlinked assets are unaffected | **Tested** and by construction | `css_browser_page` (`unlinked status=200 unchanged=true finalize=import_refused`); no change to `assets/` |

## Planted bugs (`planted.json`)

`tools/agent/check css --planted` first proves an unchanged copy of the crate, then builds a copy with each of the 37
bugs. A bug counts as refused only when a goal, or a step of a proof, is one that the checker could not prove; an error
about a missing name says that a proof's text no longer fits the code, and nothing about the contract. 36 of the bugs
leave a goal of the changed function open. `bytes-equal-prefix` fails at the step `same` of the one hand answer
(`proofs/Answers.antt`): after a pass of the loop in `bytes_equal`, the bytes at `i` are equal. That step names no fact
whose name or type follows the test in the code, and `refused_by` names it, so no other failure counts for this bug.

## Not proved

- The policy's soundness, "accepted ⇒ no `@import` and no unaccepted target in a resource
  position": the main pass of `resource_policy` has only totality, bounds, termination and
  the size refusal as contracts. Stating soundness would need a model of CSS tokenization in
  the specs; there is none. It is tested (corpus, fuzz, mutants, Chromium differential).
  Proved about targets: `target_verdict` accepts only `specs.local_target` ones. That
  the pass sends every resource target to it is tested. Bugs in the pass itself would not be
  refused by the verified build, so they are test-only mutants (`tests/policy_mutants.py`),
  not planted bugs.

- That the scanner's "found" matches a browser's parse: tested only (fuzz and Chromium
  differential). The selector subset is chosen to be valid CSS; that is argued and tested.
- `finalize`'s asset checks (`unknown_asset`, `not_css`, `bytes_mismatch`) have no `ensures`;
  they are tested.
- `ClassAttr::with`'s total-count refusal: `ClassAttr`'s contract model is its bytes, so the
  count is not visible to contracts; tested at the boundary.
- `stylesheet_link` returning `Some`: depends on core's `Href::parse` accepting the
  fingerprinted path; tested for `[a-z0-9._/-]` paths.
