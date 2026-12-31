# tools/agent: the agent kit

External tooling for agents building with Cascabel. It reads Rattle's own artifacts and
output (compiler diagnostics, the theorem step's goals, `antt`, `verify.sh`, self-check
lines, `tools/contracts`); there is no change to the language and no macro. Python 3,
standard library only. The guide an agent reads first is [`AGENTS-APP.md`](../../AGENTS-APP.md).

| Command | What it does |
|---|---|
| `tools/agent/check DIR` | Unproved build, self-checks, must-not-compile demos, verified build (root `verify.sh`), contract tools; one JSON report ([REPORT.md](REPORT.md), [schema](report.schema.json)); exit status is the gate |
| `tools/agent/check DIR --fast` | Unproved build, self-checks and demos only (about a second warm) |
| `tools/agent/check DIR --planted --write-status` | Also the planted bugs of `planted.json`, and writes `DIR/status.json` from the run |
| `tools/agent/status [--json] [DIR...]` | Every crate's `status.json` (or what is known without one) in one table |
| `tools/agent/new crate NAME` | A crate in the house layout that builds and proves as generated |
| `tools/agent/new app NAME` | A minimal app on the secure router that builds and passes its self-check |
| `tools/agent/build DIR` | Just the unproved build of DIR, as `build.sh` would do it |

Other flags of `check`: `--only NAME` (a crate or binary, repeatable), `--md`, `--out FILE`,
`--strict-lint`, `--bazel-shutdown`. Builds and logs go to `CASCABEL_AGENT_OUT` (default
`ROOT/build/agent`, git-ignored; `/tmp` is refused). `RATTLE`, `RATTLE_CHECKOUT` and
`RATTLE_FLAGS` mean what they mean to `build.sh`; without `.bazelrc.user`, `check` passes
`RATTLE_CHECKOUT` (default `~/src/rattle/rattle`) to `verify.sh`.

## What a folder declares for the tools

- **`crates.txt`**: the lines the root `build.sh` would need, one per line, so a new crate or
  app is checked before an integrator merges it: `crate NAME PATH DEP...` and
  `bin NAME PATH DEP...` (paths from the repository root; without the keyword, a path ending
  in `src/lib.rt`/`src/lib.rs` is a crate). Two lines of one file with the same NAME are an error. Tool directives: `#! selfcheck NAME ARG...`
  (arguments; `skip` to only build), `#! expect NAME TEXT` (the self-check must print TEXT).
  Folders already in `build.sh` need none, unless a binary's self-check needs arguments: repeat
  its `bin` line and add `#! selfcheck` (`server/crates.txt` does this for `server_check`; a
  directive for a binary without a `bin` line in the same file has no effect).
  Such a line, a malformed `#! selfcheck` or `#! expect`, and an unknown directive (`#! links`) do not fail
  the check; the report names each as a next action, `ignored-line`. The directives of
  [`cascabel`](../cli/README.md), such as `#! run`, are known and passed over.
  Four more are for binaries that need more than `rattle build` and a plain run (`tls/crates.txt`
  uses them all); a malformed one, or one that names a binary without a `bin` line in the same file, is an error:
  - `#! link NAME SCRIPT`: NAME joins foreign code, so `SCRIPT NAME...` builds it into `$OUT` (one
    run for all binaries of a script, from the root of the checkout). Any exit status but 0, also a script's own
    "skipped", fails the build step.
  - `#! fixture NAME SCRIPT`: `SCRIPT DIR` fills a new folder for one run, for example with
    certificates; `{fixture}` in the self-check's arguments is that folder. It is removed after the run.
  - `#! count-lines NAME`: NAME prints no total that the tool reads, so its lines that start with
    `ok ` and its `FAIL` lines are counted. A run with nothing to count fails.
  - `#! left-out WHAT: WHY`: checks of the folder that this command does not run, such as those that
    need a server. The report names them as skipped; they do not fail the gate.

  **The scripts that `#! link` lines name are run by `check`, `build` and `cascabel build`, `test`, `check`, `dev` and
  `migrate`, and those of `#! fixture` lines by `check` and `cascabel test` and `check`**, with your rights and your
  environment, so read the `crates.txt` of a folder that you do not trust before you check or build it. Only the folder's
  own `crates.txt` counts, not those of the crates it uses. SCRIPT is one word: a path from the root of the checkout like
  every other PATH, or from `$app`, the folder of the `crates.txt`. It must be a file inside the checkout or, for an
  application outside it, inside the application's own folder. Links and `..` are followed first; a script that is
  anywhere else, or is no file, is refused with a message, and nothing is built or run. A script is started with a list
  of arguments, never through a shell. The rule is about where the script is, not about what it does.

  The order of the lines does not matter: `check` steps dependencies first, and a dependency cycle is an error.
- **`broken/*.rs`, `broken/*.rt`**: must-not-compile demos, each with a header saying which
  error must refuse it; see [Must-not-compile demos](#must-not-compile-demos-the--expect-header)
  below. Every demo is built or counted; none is passed over.
- **`planted.json`**: `[{"name", "file", "old", "new", "refused_by"}]`, each a bug the verified
  build must refuse. `old` must occur exactly once in `file`. The unchanged copy must be proved
  first. A bug counts as refused only if a proof of this crate fails; with the optional
  `refused_by`, only if that one does. It names a function with an open goal, or gives `FILE: LINE`: a refused
  line in `proofs/` or `lemmas/`, or in a `specs/` file other than `file`; the line of a function whose goals
  `proofs/` does not answer; or the line of a static whose value breaks an invariant.
- **`BUILD.bazel`**: every `rattle_*` rule is a target for `verify.sh`.

### What `--planted` counts as refused

**What this guards against.** A planted entry that is counted by accident: a syntax error, a file that is missing, a
mismatch in ordinary proof text that has nothing to do with a claim. It does not guard against proof text that is written
to fool it: a planted list and the proof text that it stands on are reviewed like every other change, with the logs of the
refusals. The tool reads proof text by patterns, and no such reader can hold against text that is made to mislead it.

A refused proof is itself an ill-typed term, so neither the checker's words nor the names of the types tell a
refused proof from ordinary code that does not type-check. The step therefore goes by two things: position
decides proof against code, and wording decides refused against not refused. The unchanged copy was proved, so
what counts is that something which was accepted before is refused now. An error of the target's own contracts
or theorem step counts in three positions:

1. **Open goals, wherever they point**: the compiler's own message that a function, a derived function
   (`#[derive(..)]`), a static or a constant has goals that are not proved.
2. **A file under `proofs/` or `lemmas/`** of the target's crate, if the error says that the checker refused a
   proof: a tactic found no proof of its goal; `rw` or `simp` leaves an equation whose sides differ; or a proof of one
   thing stands where another is stated ("expected type `a ≤ 4`, but this has type `a ≤ 3`", or a constructor at another
   index). Such a mismatch of two types counts only if the tool finds that **each of the two** is a type or a claim that a
   crate of this repository defines, a function, a pair or a sum with one of those as a part, or a relation of the
   language's own between two terms (see "What the tool reads").
3. **A file under `specs/`** of the target's crate **that the bug did not edit** (its `file` is another one), if
   the error says that a tactic found no proof of its goal. Crates prove theorems in `specs/` too (for example
   `money/specs/Facts.antt` and `http/body/specs/Theorems.antt`), and a bug in `src/` can reach them through a
   constant or a type that `specs/` imports, as can a bug in another `specs/` file. A mismatch of two types does
   not count there: ordinary code in `specs/` fails with the same words.

**A syntax error makes the bug `invalid` as a whole.** If an error of the build says that a file under `proofs/`,
`lemmas/` or `specs/` of the target's crate cannot be read (a broken token, an open bracket, a line at the wrong
column, a missing operand, a signature without its definition or a definition without its signature), nothing counts, not
even the open goals beside it. The unchanged copy was read, so the bug's edit is the cause, and the goals can be open only because the
broken text no longer answers them: that shows a broken proof text, not a bug that was caught. The compiler prints no
kind of error, so the tool knows these errors by a list of their words, `_SYNTAX` in `agentkit/diag.py`. A file that is cut
short or damaged so that what is left can still be read (cut between two declarations, or inside a list of imports) has no
syntax error: the goals that it leaves open count. An operator with no fixity in scope is none either.

**What the tool reads** to know the two types of a mismatch (`agentkit/claims.py`), in the sources of the changed copy and
of the crates that its `BUILD.bazel` leads to, never from how a name looks:

- *types that a crate defines*, in the `.antt` files of `specs/`, `proofs/` and `lemmas/`: `data NAME` and `record NAME`, with
  or without `pub`, at the start of a line or in a `mutual` block. In `src/`: `struct NAME` and `enum NAME`, with or without
  `pub`, at the start of a line of the file of the module that `Rattle.CRATE.types` names;
- *claims that a crate defines*, in the same `.antt` files and places: `NAME : ..`, with or without `abbrev`, `pub` and
  `unfoldable`, and its clauses `NAME .. = ..`, if the right side of one of them **is** a type of this list or a relation of the
  language's own, or a function, a pair or a sum with one of them as a part (`Within a b = (a ≤ b) × ..`);
- *relations of the language's own*: `≡`, `≢`, `≤`, `<`, `≥`, `>`, `≤ℤ`, `<ℤ`, `≥ℤ`, `>ℤ`, between two terms or in front of them
  (`◌≤◌ a b`), and `Path` with three arguments, as the checker writes `≡` where it says what a type computes to;
- *functions, pairs and sums*, by `→`, `×`, `⊎` and `↔` outside brackets: one part of the kinds above is enough, whatever the other
  parts are, but for a universe (`Type 0`, also by a definition) and an operator that a crate defines or that the file binds. If
  one of these stands outside all brackets, or in a part in the same way, the whole type is unknown; inside the arguments of
  another type (`Key × List (Type 0)`) it changes nothing. A `λ`, `let`, `do`, `unfold` or `where` outside all brackets makes the
  whole type unknown too. A relation is enough as a part only in a definition, and in what the checker says that a type computes
  to;
- *names*, as the file of the error has them. The tool follows a name to its declaration, also where it is renamed more than
  once, by the lines `from M use a, b as c`, `from M use *`, `use M as N` and `mod N`, each with or without `pub`, and by the line
  "to paste this, add: .." of the error. `from M use *` brings what M declares or passes on with a `pub`, and is asked only for a
  name that the file does not declare or import itself; a name that only a `mod` line of the file has is asked too. The
  parts of a name with dots have to be modules;
- *operators*: `+`, `-`, `*`, `/`, `%`, `^`, `++`, `∷`, `&&`, `||`, `+ℤ`, `-ℤ`, `*ℤ` and the relations, where they are the language's own;
- *names that can mean something else in the file*, to rule them out: a name that a clause, a case, a `let` or a bracket
  `(NAME : ..)` binds, but for some patterns over several lines (see the end of "Not read"); that stands between a `λ` and the first
  dot behind it that ends a word, or in front of a `←` on the line of the `←`, but for some record patterns (see the end of "Not
  read"); or that the printed type itself binds; and one that indented text declares or brings.

**Everything else is unknown, and so `invalid`**: the bug does not count if either type is unknown. So is a name that leads
nowhere, in a circle, to two declarations or to a library, a type whose text the checker cut, and any type of plain values. If
the error also says what the two types compute to, those must be known too.

**Not read**, or read wrongly, as far as is known. A mismatch can be a refused proof and be missed by each of these:

- a claim of which every clause has another right side: a `cond`, a `let`, an `elim`, a `λ`, a `¬`, `⊤`, `⊥`, another definition with
  the claim as its argument (`Every (λ m. m ≤ n)`), or one with a `where`;
- a type or a claim that is declared in indented text, such as under a `where` or in a `mod .. where` block; and a `struct` or `enum`
  that is indented, has an attribute in front of it on its line, or is made by a macro or a `type` alias;
- a type with an operator that the crate defines or binds, or that it imports, but for some of a library (see the end of this list);
- `≡` where the checker prints it as `Equal {..} a b`;
- a name that such a line brings or declares, and every name of the file if the line has a `*`: `from M use N.d`, `use M.{a, b as c}`,
  `use M` without `as`, an import with arguments (`from M t use a`), with `syntax` or `unfoldable`; `open`; `instance`, `axiom`,
  `pattern`, `ruleset` and `instances`; `unfolding K = ..`; `mod N .. where`; and each name that the file writes as `«x»` anywhere;
- every name in a file that has a comment inside a comment;
- a name that a private line of a module has, behind a `from .. use *` of that module;
- a name with dots of which a part is also a name, not only a module, in its place;
- a name that the tool takes for a variable, though the file binds none of that name. That can happen to each name in a typed
  `λ` (`λ (z : Key).`); in front of a constructor in the pattern of a case (`Key.A ↦`); between an `elim` and its first `↦`, so
  also in its motive (`elim b as (λ _. Key) [`); in front of a `←` in the list of a tactic; in a type that goes on over lines in
  front of a `=`; and to the first name that a `mutual` block declares, if a clause follows. In such a file a mismatch about that
  name is missed, wherever it stands.

And read wrongly the other way. A mismatch can count that should not:

- a variable whose whole name is the bare sign of a relation, as in `λ ≤. ..`;
- a name behind the first dot after a `λ` that ends a word, if that is not the dot of this `λ`, as `State` in
  `λ (e : Same (λ w. w)) State x. ..`;
- a name in a pattern that goes on over several lines, if it stands on a line above the sign (`←`, `=` or `↦`) that ends the
  pattern: in front of a `←`; in front of a `=`, if the pattern begins behind other text on its line (a `;`, or a `where` that
  has text behind it) or if a later line of it is not indented deeper than the first, but the first pattern behind a `let` is read
  whole; and in front of a `↦`, if the pattern has a square bracket in it (`State ∷ []`), or if it is neither the first behind the
  `[` nor behind a `|`;
- a name in a record pattern, if a `;` stands behind it, in front of a `←` (`record { Carrier = State; val = x } ← p`), or in front
  of a `↦` if the pattern also has a square bracket in it; these four, if the variable is named like a type or a claim of a crate
  or like a relation;
- a type with an operator of a library that is not in the list of operators above: the tool does not see it as an operator, so
  `ℕ × (Key ∨₁ ℕ)` counts like a pair with a crate's type as a part;
- any name, in a file that has a `"` in a comment that begins right behind a bracket, a `,`, a `;` or a `.`, or that has the byte literal
  `b'"'`: the tool takes what follows, up to the next `"`, for a text, and sees nothing that is bound or declared there;
- a variable that is bound, or a name that is brought, in a way that is not named here.

Where position or words do not decide, or a type is not known, the bug is `invalid`, which fails the check. The way out:
look at the log, and aim the bug or its proof so that a goal stays open, or so that a tactic refuses the step, and name that
goal or step in `refused_by`.

Not counted, though a proof may have been refused:

- **a theorem in the `specs/` file that the bug itself edits.** Ill-typed code that the bug adds there cannot be told
  from a theorem that is refused there. A fact that is meant to catch a change of a `specs/` file belongs in another
  file of `specs/`, or under `proofs/` or `lemmas/`;
- in any other `specs/` file, a theorem that is refused in other words than a tactic's: a `refl` or a cited fact that
  no longer has the stated type, or what `rw` or `simp` leaves. Under `proofs/` or `lemmas/` these count;
- any other error in `src/`, in another crate or elsewhere, whatever it says;
- a mismatch in which either type is printed as a function, a pair, a sum or an equivalence of relations alone, such as
  `(n : ℕ) → f n ≤ 3` or `a ≡ b × b ≡ c`: name the claim (`abbrev`), or prove the step by a tactic;
- proof text that no longer fits the changed code: a name or a field that is gone, `rw` that finds nothing to
  rewrite, an argument that the checker itself calls missing, misplaced or too many (so also `a ≢ b` given for
  `a ≡ b`, since `a ≢ b` is a function);
- a tactic that cannot take the form of the goal: "`omega` does not read the goal", "`grind` builds no proof here",
  `cc` at no equation;
- a tactic or the checker that says that it stopped at a limit or that the goal may hold, a step that was killed, and a
  message or a report that was cut, since the end may say that a bound was met. One cut message counts: "`grind`: the
  goal does not follow", which ends the search, so that only the values that break the goal are cut. `omega` counts as
  stopped also where it says that the goal does not follow, but that it met a bound of its own on the way or left a
  product as it was. So a false goal beyond such a bound is missed;
- `omega` at a goal with named fields: Rattle prints only "`omega` can't prove `FIELD`" there and drops whether `omega` met
  a bound, left a product as it was or left a hypothesis out, so the words do not decide;
- a refusal that is only quoted from a trial run, and a term in a hole `{! .. !}` that does not fit;
- a comparison that "had to wait for a metavariable", a `_` that no term can fill, a law of an `impl` that
  `proofs/` does not answer, and an error that says that a proof was refused only after a text that holds a backquote.

Counted by definition, though no false claim need be behind it:

- everything under `proofs/` and `lemmas/` is taken for the proof development. If the unchanged copy proves and
  the changed copy fails there in the words of the second kind, the bug counts, also when the text that failed
  is a helper definition of data in a proof file, or when a type changed in the code, or a function no longer
  unfolds, and a proof about it no longer type-checks;
- what a tactic gave in a `specs/` file that the bug did not edit, and no longer finds, also when it is a value of
  a type of data and no proof;
- an argument of another claim type, or of another type that a crate defines (or a function, a pair or a sum with one
  as a part, as in `Key × ℕ`, whatever `ℕ` stands for there), also when a function or a lemma only takes its arguments in another order or number: a
  crate's own type given for another, or a hypothesis given for another one, reads like any wrong proof;
- a type by a definition of which only another clause holds a claim or a crate's type: with `Cell true = ℕ` and
  `Cell false = Key`, a `ℕ × Cell true` counts like a type that the crate defines, though it is a pair of numbers.
  `Cell true` alone does not count if the checker prints what it computes to;
- a proof that cites the wrong fact, also where another proof of the same statement may exist;
- a tactic that met a bound and does not say so. `omega`, for one, never reads a sum (`⊎`) of more than 16 cases, and says
  only that it passed over something that it does not read, as it says of any hypothesis that is not about numbers;
- an open goal, whatever stands beside it but a syntax error: a tactic that stopped, or a name that is gone.

`refused_by` pins a bug to one proof. Choose it from the contract that the bug breaks, before the run: a name that is copied from
the run's output shows nothing. The name must be among the proofs that failed; it need not be the only one or the first. The summary
says how many entries have none. A function's name matches **any** open goal of that function, also a true one whose answer in `proofs/`
no longer fits because the bug removed or renumbered a term. So read the log once per entry: the goal that is open has to be the
clause that the bug breaks. If it is not, aim the bug so that the hand-written proof still fits.

## Must-not-compile demos: the `// expect:` header

Each file `DIR/broken/*.rs` or `DIR/broken/*.rt` is a demo (other files in `broken/`, and
subfolders, are ignored). Its header is made of whole comment lines, anywhere in the file
(by convention at the top, after the `// Must NOT compile: why` comment):

```rust
// Must NOT compile: `Level`'s field is private, so nothing outside the crate can forge one.
// expect: has no visible field `value`
// errors: 1
// deps: core std cascabel_gauge
use cascabel_gauge::Level;
```

| Line | Count | Meaning |
|---|---|---|
| `// expect: TEXT` | one or more (required) | The compiler's output must contain TEXT, verbatim (a plain substring, not a pattern; case matters). Every `expect` line must match |
| `// errors: N` | at most one | The output must have exactly N lines starting with `error` (the refusal is that error and nothing else) |
| `// deps: CRATE...` | at most one | The demo's direct dependencies, space-separated. Default: `core std` plus every crate of the folder |

Exact form, as `check` reads it (`agentkit/check.py`, `demo_header`): the line starts at
column 0 with `//`, then optional spaces or tabs, then the keyword **in lower case**, then
`:` immediately after it, then the value; spaces and tabs around the value are trimmed,
nothing else is. The value must not be empty, and `N` is decimal digits. A `.rt` demo without
`fn main` gets an empty one appended before it is built. The demo is built as a binary with
`rattle build --unproved` against the folder's unproved build, so the folder must build first.
A crate the demo needs (its `// deps:` and all they need, from the crate table) that the folder's
own build did not step is stepped into the same output folder before the demo; nothing has to be
built by hand. `authz`, for example, is below the `server` crate its demos use, so its check
steps that too, on every run. If such a crate does not build, the demo is an `error` that names it.

Each demo ends in one status (`broken.results[].status`), counted in `broken.counts`:

| Status | When | Gate |
|---|---|---|
| `refused` | refused with every TEXT (and N errors, if given) | passes |
| `accepted` | it compiled | fails (`demo-accepted`) |
| `wrong-error` | refused, but a TEXT is missing or the error count differs | fails (`demo-wrong-error`) |
| `unchecked` | no `// expect:` line | fails (`demo-unchecked`) |
| `bad-header` | a line that looks like a header but is not in the exact form (`// EXPECT:`, `// expect :`, `// expect:` with nothing after it, `// errors: one`, two `errors`/`deps` lines, `errors`/`deps` without `expect`) | fails (`demo-bad-header`) |
| `error` | the demo could not be built (a crate it needs is not in the table, or does not build) | fails (`demo-error`) |

The `broken` step passes only when **every** demo is `refused`; it is `skipped` only when the
folder has no demo at all, or the build failed first (its summary then says how many demos
were not run). `--write-status` records `must_not_compile_refused`, `must_not_compile_total`
(demos with a valid header) and `must_not_compile_unchecked` (`unchecked` + `bad-header`).
To find the TEXT for a new demo: give it a placeholder `// expect: PLACEHOLDER`, run `check DIR --fast`,
and read its `wrong-error` result's `first_error` (the first `error` line, verbatim); copy the
distinctive part of it, the part that names the guarantee, never a file path or line number.

## Honest limits

- **Text-level parsing.** Diagnostics are parsed from what the tools print, against the
  formats in `tests/fixtures/` (captured from real runs on 2026-12-18, Rattle `3237c1496`).
  A new format falls through as kind `error` with its message kept; a changed format can
  still be misread. **The proof checker is the authority**: `proved` in a report means only
  that `bazel build` of that target exited 0 during the run, read from `verify.sh`'s table.
- **`proved` per function** is inferred when only the theorem step failed: every contracted
  function without an open goal. If any theorem error is not a goal, nothing is counted.
- **The unproved build** re-implements `build.sh`'s per-crate steps in Python (the standard
  library is still built by `build.sh` itself). If `build.sh` changes how it steps crates,
  `rattlebuild.py` must follow. The crate table is read from `build.sh` as text.
- **Self-checks** are recognised by name and convention (`*check*` binaries, examples with
  `--self-check`); counts come from `N checks, M failed` lines (or, failing those, the libraries'
  `NAME: N passed, M failed` lines at the start of a line). A binary that prints no
  count is judged by its exit status. What a folder's `#! left-out` lines name is not run.
- **Scaffolds are templates**, not derivations: `new crate` and `new app` copy files with
  names filled in. They are kept small and are checked end to end (tests, samples), but a
  generator that adds one declaration (an entity, a route) to an existing app does not exist.
- **The verified build needs a Bazel module** above the folder (`MODULE.bazel` and
  `verify.sh`): without one, `check` fails for a folder with `rattle_*` rules, unless `--fast` is
  given or `--only` keeps none of them. A scratch module of symlinks to the checkout works (the end-to-end test does
  this; there a `#! link` or `#! fixture` script is refused when a link leads it out of both the module and
  the checked folder, as in `tls/client`). Planted bugs are built in a copy under `MODULE/build/agent-planted/`, removed after.
- **Not covered**: `live-with-rattle.sh` (servers and browsers), Node checks, the rustc
  proxy, `tools/contracts/mutate.py` (run it yourself for a mutation score).

## Tests

```sh
python3 -m unittest discover -s tools/agent/tests -v          # 114 tests, ~10 s warm, builds ws, docs and a scratch crate with --fast
AGENTKIT_E2E=1 python3 -m unittest discover -s tools/agent/tests   # + new crate -> full check in a scratch module
```

`tests/fixtures/` are real outputs (see its README); `samples/` are real reports (see its
README for the commands that made them).
