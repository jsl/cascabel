# Fixtures: real output, captured 2026-12-18

Compiler `/workspace/rattle/rattle/build/rattle` (Rattle `3237c1496`), Bazel 9.3.1,
`antt` from the same checkout. Nothing here is hand-written. Scratch paths
(`/workspace/scratch/lanes/lib-agentkit/...`) are normalized examples.
The `bazel-*` logs dated below were captured later with the same versions; each is the whole log of one
`bazel build`, with only the path of the module's folder replaced by `/workspace/mod`.

| File | How it was made |
|---|---|
| `bazel-theorem-returns.log` | `verify.sh //ws:cascabel_ws` on a copy of `ws/` with `close_code_ok` accepting 1004..1005 (goal `returns`, with values that break it) |
| `bazel-theorem-overflow.log` | the same with `unmask`'s key index left unbounded (`i = i + 1`): goal `loop-b-preserved` |
| `bazel-contracts-unknown-name.log` | `specs.b64_char` misspelt `specs.b64_chr` in an `ensures`: the contracts step |
| `bazel-antt-unknown-name.log` | `base64-length` misspelt in `ws/proofs/Lib.antt`'s rule set: the theorem step |
| `bazel-contracts-does-not-follow.log` | a copy of `money/` whose `specs/Core.antt` sends half-up ties down: `grind` refuses a theorem in `specs/Facts.antt`, a file that the edit left alone (2026-12-28) |
| `bazel-contracts-theorem-added.log` | the same crate with a false theorem added to `specs/Facts.antt`, by `grind`: refused in the very file that was edited, so not counted (2026-12-29) |
| `bazel-contracts-constant-in-src.log` | a copy of `http/body/` whose `src/lib.rt` sets `MAX_CAPACITY` to 0: `grind` refuses three lines of theorems in `specs/Theorems.antt` (2026-12-29) |
| `bazel-contracts-refl-and-grind.log` | the same crate with `CEILING` 0: theorems in `specs/Theorems.antt` by `refl`, whose types differ now, which do not count there, and one line by `grind`, which does (2026-12-29) |
| `bazel-theorem-types-first-differ.log` | a copy of `ratelimit/` whose `sw_hist` in `specs/Lib.antt` records the raw clock: `SwInv a` for `SwInv b` in `proofs/` (2026-12-28) |
| `bazel-theorem-types-are.log` | a copy of `ratelimit/` with 3000 for 4000 in `ex-backoff`, a false `refl` (2026-12-28) |
| `bazel-theorem-types-short.log` | a copy of `core/` whose `bytes_equal` ends in `false` for `true`: a `refl` in `proofs/` whose two short types are all that the checker says (2026-12-28) |
| `bazel-theorem-types-short-relations.log` | a copy of `ratelimit/` with four more theorems in `proofs/`, each proved by a hypothesis that says less: `≢`, `>`, `≥` (2026-12-28) |
| `bazel-theorem-ill-typed-short.log` | the same crate with seven more definitions in `proofs/` that give a number for a list, a function for an equation and the like: ill typed; nothing counts, since six have a plain value on one side and one lacks an argument (2026-12-28) |
| `bazel-theorem-types-short-open.log` | the same crate with a `_` in `proofs/` that no term can fill: the types differ only at the unknown `?0` (2026-12-28) |
| `bazel-contracts-types-short-in-src.log` | the same crate with a false `refl` inside an `ensures` of `src/lib.rt`: the same words, in the code and not in a proof (2026-12-28) |
| `bazel-theorem-claims.log` | the same crate with ten wrong proofs in `proofs/` of well-formed claims, each a hypothesis that says something else: very long types, whose middles the checker cuts, so that they are not counted, a named invariant, a comparison for an equation (2026-12-28) |
| `bazel-theorem-shapes.log` | the same crate with eleven more wrong proofs in `proofs/`: a constructor at another index, `omega` and `grind` at a record, `rw` alone, and claims under `→`, `×` and `⊎`; the four whose types are printed as a function, a pair or a sum of relations are not counted (2026-12-28) |
| `bazel-theorem-ill-typed-long.log` | the same crate with seventeen ill-typed definitions in `proofs/`, most with a clause on what the two types compute to: five count by definition, three equations and two types of the crate; the others do not: an argument is missing, or a type is one of plain values or a pair or a function of relations (2026-12-28) |
| `bazel-theorem-equivalent-and-signed.log` | the same crate with six more wrong proofs in `proofs/`: claims with `↔`, short, long, under `→` and in a pair, which are not counted, and the signed `<ℤ` and `≤ℤ`, which are (2026-12-28) |
| `bazel-theorem-ill-typed-more.log` | the same crate with three ill-typed definitions in `proofs/` and four wrong proofs: predicates at another constructor, which count; an equivalence, a comparison that "had to wait for a metavariable" and an integer given for a signed bound, which do not (2026-12-28) |
| `bazel-contracts-types-of-submodule.log` | a copy of `api/` with seven ill-typed definitions in `specs/Lib.antt`, ordinary code: types of a submodule, `openapi-FieldDecl` for `openapi-EndpointDecl`, alone, in an abbreviation, as an argument and as an index; nothing refused (2026-12-28) |
| `bazel-theorem-static-invariant.log` | a copy of `civil/tz/` whose static `UTC` in `src/data.rt` holds `biased: 0` for `biased: 86400`: the goals of a static, not of a function (2026-12-28) |
| `bazel-theorem-derived-function.log` | the same `ratelimit/` whose `RetryAfter` in `src/lib.rt` also derives `Default`, which breaks its invariant: an open goal of a derived function, printed without a line (2026-12-28) |
| `bazel-contracts-types-as-arguments.log` | the same crate with fourteen ill-typed definitions in `specs/Lib.antt`, ordinary code: `Rep true` for `Rep false`, `Slot (3 < 4)` for `Slot State`, `Fin 4` for `Fin 3` behind abbreviations and the like; nothing refused (2026-12-28) |
| `bazel-contracts-data-by-tactics.log` | the same crate with thirty definitions in `specs/Lib.antt`, ordinary code, most given by a tactic: `grind`, `search`, `cc` and the others find no value of a type of data; 26 errors, nothing refused (2026-12-29) |
| `bazel-contracts-data-named-path.log` | the same crate with a type of data `Path` in `specs/Lib.antt`, `Path 1 2 3` given for `Path 1 2 4`: ordinary code (2026-12-29) |
| `bazel-contracts-data-by-an-operator.log` | the same with a type of data written `a ~> b` (2026-12-29) |
| `bazel-contracts-data-by-search.log` | the same with `search` at a type of data `Ticket-pair n` (2026-12-29) |
| `bazel-contracts-data-named-either.log` | the same with `grind` at a type of data `Either (Ticket 3) (Ticket 4)` (2026-12-29) |
| `bazel-contracts-text-with-a-backquote.log` | the same with a type of data indexed by the text "` does not follow `" (2026-12-29) |
| `bazel-theorem-data-in-proofs.log` | the same crate with a buffer of 4 given for one of 3 in `proofs/Trace.antt`: counted by definition (2026-12-29) |
| `bazel-theorem-data-by-grind-in-proofs.log` | the same with `grind` at a type of data `Ticket 3` (2026-12-29) |
| `bazel-contracts-lemmas.log` | the same crate with a false `refl` in a new file of `lemmas/` (2026-12-28) |
| `bazel-contracts-number-for-alias.log` | the same crate whose `sw_log` in `specs/Lib.antt` returns a number for a `Log`, an abbreviation of `List ℕ`: ordinary code, nothing refused (2026-12-28) |
| `bazel-theorem-number-for-proof.log` | the same crate with a number for the proof of `a < s + w` in `proofs/Trace.antt`: an argument that is a plain value, not counted (2026-12-28) |
| `bazel-theorem-missing-arguments.log` | the same crate with a lemma short of its arguments for a `<` in `proofs/Trace.antt`: nothing refused (2026-12-28) |
| `bazel-theorem-arguments-in-another-order.log` | the same crate whose `windowed` in `specs/Lib.antt` takes its arguments in another order, with the same meaning: the unchanged proof text no longer fits, nothing refused (2026-12-29) |
| `bazel-theorem-one-argument-less.log` | the same with `windowed` short of one argument (2026-12-29) |
| `bazel-theorem-one-argument-more.log` | the same crate whose `count-below` in `proofs/Lemmas.antt` takes one argument more, in front and unused: nothing refused (2026-12-29) |
| `bazel-theorem-omega-product-too-large.log` | the same crate with two more theorems by `omega`, and `side` in `specs/Lib.antt` a sum of nine lengths for two: the statement stays true, and `omega` does not multiply it out (2026-12-29) |
| `bazel-theorem-omega-too-many-cases.log` | the same two theorems, and `pick` in `specs/Lib.antt` one of two cases: the statement stays true, and `omega` stops at its own bound of case splits (2026-12-29) |
| `bazel-theorem-omega-forgotten-piece.log` | the same two theorems, and `side_rest` in `specs/Lib.antt` 0 for the second piece: false, and refused (2026-12-29) |
| `bazel-theorem-omega-field-product.log` | the case of `bazel-theorem-omega-product-too-large.log` with the claim in a named field: still true, and Rattle prints only that `omega` can't prove the field; not counted (2026-12-29) |
| `bazel-theorem-cc-instances.log` | the same crate with `wrap xs ≡ xs` proved by `cc (nil-right)`, and `wrap` in `specs/Lib.antt` appends `[]` 17 times for twice: still true, and `cc` takes only the first 16 instances of its lemma; not counted (2026-12-29) |
| `bazel-theorem-cc-false.log` | the same theorem, and `wrap` appends a `0`: false, and refused (2026-12-29) |
| `bazel-theorem-poll-for-key.log` | the same crate with a lemma in `proofs/Trace.antt` that takes its `Poll ℕ` behind its `Key`, and a caller that was left alone: nothing refused (2026-12-29) |
| `bazel-theorem-pair-with-a-list.log` | the same with a `List Key × ℕ` behind the `Key`: nothing refused (2026-12-29) |
| `bazel-theorem-sum-with-an-option.log` | the same with an `Option Key ⊎ ℕ` (2026-12-29) |
| `bazel-theorem-value-types-renamed.log` | the same with a lemma in `proofs/Lemmas.antt` that takes its `Rows`, an `abbrev` for `List Key × ℕ`, last; the caller stands in a file whose imports say `ℕ as Count, List as Seq`, so the checker prints `Seq Key × Count` (2026-12-29) |
| `bazel-theorem-value-type-of-a-module.log` | the same with an `ℕ`, which one caller has as `Count` from another file, and two as `P.ℕ`, since their file imports the prelude as `P` (2026-12-29) |
| `bazel-theorem-value-type-renamed-twice.log` | the same with an `ℕ` that a file of `proofs/` exports as `Count` and the caller imports as `Tally` (2026-12-29) |
| `bazel-theorem-list-renamed-twice.log` | the same with a `List`, by way of `Seq` to `Row` (2026-12-29) |
| `bazel-theorem-universe-for-key.log` | the same with a lemma in `proofs/` that takes its `Type 0` last: the unchanged caller gives `ℕ`, of `Type 0`, for a `Key`; nothing refused (2026-12-29) |
| `bazel-theorem-pair-with-a-universe.log` | the same with a `List Key × Type 0` (2026-12-29) |
| `bazel-theorem-unit-for-key.log` | the same with a `⊤` (2026-12-29) |
| `bazel-theorem-claim-renamed-twice.log` | a copy of `ratelimit/` with a predicate `Fits` in `specs/` that `proofs/` renames twice, to `Fine`; a lemma swaps its two hypotheses, so `Fine n` is given for `Fine m`: counted by definition (2026-12-29) |
| `bazel-theorem-variable-in-a-where.log` | a copy of `ratelimit/` with a lemma in `proofs/` that takes a value of any type `A` behind its `Key`; the unchanged caller calls that type `State`, like a struct of the crate, in a clause under `where`: nothing refused (2026-12-29) |
| `bazel-theorem-variable-in-a-block.log` | the same with the variable in a clause of a `mod _ where` block (2026-12-29) |
| `bazel-theorem-variable-before-an-operator.log` | the same with the variable first in the clause of an operator, `State ⊙ p = ..` (2026-12-29) |
| `bazel-theorem-variable-in-a-type.log` | the same crate; two functions change places whose printed types bind the variable, `(State : U) → State → ℕ` (2026-12-29) |
| `bazel-theorem-name-hidden-in-a-block.log` | the same crate; a `mod _ where` block says `Fits = ℕ`, which hides a `data Fits` that a `from .. use *` brings, and a `ℕ × Fits` is given for a `Key` (2026-12-29) |
| `bazel-theorem-pair-with-a-named-universe.log` | the same crate; a `Key × U` is given for a `Key`, with `U = Type 0` (2026-12-29) |
| `bazel-theorem-function-into-a-named-universe.log` | the same crate; a `Key → U` is given for a `State → U` (2026-12-29) |
| `bazel-theorem-variable-called-as-a-relation.log` | the same crate (`proofs/` changed as before); a lemma that any relation can be given to takes its arguments in another order, and the unchanged caller calls the relation `◌≤◌`: a `◌≤◌ 0 1` is given for a `Key`, nothing refused (2026-12-29) |
| `bazel-theorem-section-over-a-relation.log` | the same with `◌≤◌` a parameter of a `mod _ (◌≤◌ : ..) where` block: `0 ≤ 1` (2026-12-29) |
| `bazel-theorem-variable-called-path.log` | the same with a variable called `Path`: `Path 1 2 3` (2026-12-29) |
| `bazel-theorem-type-by-an-operator.log` | the same crate; a `ℕ given 0 ≤ 1` is given for a `Key`, with an operator of the crate, `A given B = A` (2026-12-29) |
| `bazel-theorem-pair-with-an-operator-of-a-glob.log` | the same with a `ℕ × Key of ℕ`, which is `ℕ × ℕ`, and `A of B = B` from a `from .. use *` (2026-12-29) |
| `bazel-theorem-older-import-form.log` | the same with a `Fits` that `use M.{ℕ as Fits}` names, over a `from .. use *` that brings a `data Fits` (2026-12-29) |
| `bazel-theorem-escaped-name.log` | the same with `from M use ℕ as «Fits»` (2026-12-29) |
| `bazel-theorem-import-by-a-path.log` | the same with `from M use Al.Fits`, where `Fits = ℕ`: a `ℕ × Fits` (2026-12-29) |
| `bazel-theorem-private-name-behind-a-glob.log` | the same with the `Unit` of the language; a file that `use *` names has a `data Unit` of its own without `pub` (2026-12-29) |
| `bazel-theorem-field-of-a-variable.log` | the same with the field `Fits` of a variable `Sub`, beside a module `Sub` that has a `data Fits` (2026-12-29) |
| `bazel-theorem-grind-values-cut.log` | the same crate with a false claim beside twelve lists of 60 numbers in `proofs/Trace.antt`: `grind` shows values that break it, and the checker cuts the message at 4096 bytes; counts (2026-12-29) |
| `bazel-contracts-grind-values-cut.log` | the same with the claim in a new file of `specs/`, true until the bug changes a constant in `src/lib.rt`; counts (2026-12-29) |
| `bazel-theorem-hole-by-omega.log` | the same crate with a proof in `proofs/Trace.antt` that is a hole, `{! omega only !}`: nothing refused (2026-12-29) |
| `bazel-theorem-long-texts-by-grind.log` | the same crate with a false claim in `proofs/Trace.antt` whose values are two texts of 1500 letters: `grind` refuses it, and prints them cut, with no closing quote (2026-12-29) |
| `bazel-theorem-long-text-for-another.log` | the same with a proof about one such text given for the other (2026-12-29) |
| `bazel-theorem-syntax-open-bracket.log` | the same crate with a `)` left out in `proofs/Answers.antt`: a syntax error, and the goals of two functions that the file answered are open; nothing counts (2026-12-29) |
| `bazel-theorem-syntax-cut-file.log` | the same with `proofs/Answers.antt` cut inside a call of `grind` (2026-12-29) |
| `bazel-theorem-syntax-below-the-source-line.log` | the same with a `λ` that binds nothing: the message goes on below the source line (2026-12-29) |
| `bazel-theorem-syntax-signature-lost.log` | the same with one signature left out in `proofs/Answers.antt`, its definition kept: a goal is open, and nothing counts (2026-12-29) |
| `bazel-theorem-cut-in-the-imports.log` | the same with `proofs/Answers.antt` cut inside its list of imports: what is left can be read, so the open goals of two functions count (2026-12-29) |
| `bazel-contracts-syntax-in-lemmas.log` | the same crate with a new file `lemmas/Sums.antt`, a `)` left out in it (2026-12-29) |
| `bazel-contracts-syntax-cut-in-a-signature.log` | the same with that file cut in its last signature: "is declared but not defined" (2026-12-29) |
| `bazel-contracts-syntax-in-specs.log` | the same with a `)` left out in `specs/Lib.antt` (2026-12-29) |
| `bazel-theorem-function-for-less.log` | a copy of `jobs/` whose digit loop in `src/` tests `k != 0` for `k > 0`, the same condition: the checker calls the hypothesis a function that lacks an argument (2026-12-28) |
| `bazel-theorem-predicate-short.log` | a copy of `core/` whose `fieldset` swaps the legend and the items: a proof of `IsMarkup` of other bytes (2026-12-28) |
| `bazel-theorem-index-short.log` | a copy of `core/` whose `script_src` has `<` as its body: a constructor of `IsMarkup` at another index (2026-12-28) |
| `bazel-theorem-index-long.log` | `richtext/planted.json`'s "a top-level heading renders as h1": the same with long terms (2026-12-28) |
| `bazel-theorem-omega-field.log` | a copy of `civil/` whose `Date` ends a day early in its invariant: `omega` at the named field `in_range`, which does not count, beside three open goals, which do (2026-12-28) |
| `bazel-theorem-continuation.log` | `bazel build` of a copy of `money/` (with its allocation contracts) whose `Money::allocate` drops the sign of every part: "found no proof" stands below the source line (2026-12-25) |
| `bazel-theorem-types-differ.log` | `crypto/planted.json`'s "chacha20 xor reuses block 0's key stream" (2026-12-26) |
| `bazel-theorem-does-not-follow.log` | `ratelimit/scripts/mutate.py`'s "the spec itself allows n + 1": three failed lines in `proofs/` (2026-12-26) |
| `bazel-theorem-omega.log` | `civil/planted.json`'s "day_number is off by one" (2026-12-26) |
| `bazel-theorem-stopped.log` | the same `money/`, without a bug, with `steps 1` at the end of a `grind` in `proofs/`: the tactic stops at its limit (2026-12-28) |
| `bazel-theorem-step-limit.log` | the same `money/` with one more theorem in `proofs/`, true and by `refl`, that takes too long to compute: the checker stops at its limit (2026-12-28) |
| `bazel-theorem-killed.log` | the same `money/`, its theorem step ended by `kill -9` (2026-12-28) |
| `bazel-compile-error.log` | the same `money/` with `let q: bool = n / d` in `src/lib.rt` (2026-12-28) |
| `bazel-not-analysed.log` | `verify.sh //examples/board:board` (a historical visibility error) |
| `dev-two-functions.log` | `bazel run //ws:cascabel_ws.dev -- --threads 8` with both `ws` bugs above |
| `verify-table.txt` | `verify.sh` on ws, json, board, server and client/runtime: proved, FAILS, not analysed, blocked |
| `build-linearity.txt`, `build-private-field.txt` | `rattle build --unproved` of a probe crate: a lost linear value; a private field set from a `.rs` main |
| `bodies-types.txt`, `interface-layout.txt` | `rattle bodies` (type mismatch, unknown name) and `rattle interface` (multi-line contract) of a probe crate |
| `antt-check.txt` | `antt check` of a scratch project (a false `refl`, an unknown name, a hole); the standard library's own summary lines removed |
| `selfcheck-*.txt` | `ws_check`, `authz_check`, `board --self-check`, and `ws_check` built from the two-bug `ws` copy; `selfcheck-crypto.txt`, `-ratelimit.txt`, `-testkit.txt`: the last lines of `crypto_check`, `ratelimit_check`, `testkit_check` (2026-12-19, `tools/agent/check DIR --fast`) |
