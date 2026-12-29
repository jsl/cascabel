# Contract tools

Five small scripts in [`tools/contracts/`](../tools/contracts/) that help a person review
contracts and check that they say enough. They read Rattle's own artifacts (`src/`, `specs/`,
`BUILD.bazel`) as text. There is no change to the language and no macro. Python 3, standard
library only, run from the repository root.

**These tools read text. They are not the proof checker.** Only a verified build
(`bazel build`, see [building.md](building.md)) is evidence that a contract holds. `mutate`
is the one tool that runs that build.

| Tool | What it answers | Sample output |
|---|---|---|
| `surface` | What does this crate promise? | [samples/surface](../tools/contracts/samples/surface/) |
| `lock` | Did any contract change, including through a constant or spec it cites? | [samples/lock](../tools/contracts/samples/lock/) |
| `diff` | What changed in the contracts between two revisions, and does any of it look like weakening? | [samples/diff](../tools/contracts/samples/diff/) |
| `mutate` | Does the verified build refuse a broken body? | [samples/mutate](../tools/contracts/samples/mutate/): superseded, do not quote their counts: the script did not check that the refused proof was the named target's ([more](../tools/contracts/samples/README.md#mutate-is-superseded)) |
| `lint` | Does any clause have a form that says less than it seems? | [samples/lint](../tools/contracts/samples/lint/) |

They follow recommendations 1, 3 and 4 of
[the report on rewriting code against contracts](reports/rewrite-all-the-code-and-rattle-contracts.md):
a separate, hashed contract surface; mechanical checks of contract strength; a review
surface that shows contract changes apart from code changes.

## surface

```sh
python3 tools/contracts/surface.py core json db/schema examples/board --out tools/contracts/samples/surface
python3 tools/contracts/surface.py core          # to stdout
```

One Markdown file per crate, with no implementation bodies:

- every public item: marks (`#[total]`, `#[never_panics]`, `#[partial]`), signature,
  `requires` and `ensures` clauses, ghost invariants of structs, ghost models in trait impls;
  with the module's status (listed `unproved`, Rust dialect, no build file) and the item's doc
  comment, quoted and marked as unchecked;
- every spec definition those clauses cite, followed transitively through `specs/`, as written;
- the crate constants and types they cite (`types.MAX_PAIRS`), with their values;
- what `BUILD.bazel` takes on trust: axioms, unproved modules, `proved = False`,
  `proves_on_build = False`, plus crate attributes and `specs/Allows.antt`;
- for an app, a table of its framework declarations: schema entities (fields, bounds, nullability,
  defaults, uniques, checks), typed routes, router registrations (read-only or write, and
  the guard or `public`, and the function that builds the router: a self-check's router is listed too),
  procedures (read or write, argument and result shapes) and channels (message shape, who may
  listen). For most apps these are what a person reviews ([contracts.md](contracts.md)).

## lock

```sh
python3 tools/contracts/lock.py core                  # writes core/CONTRACTS.lock
python3 tools/contracts/lock.py core --check          # exit 1 and list what changed
python3 tools/contracts/lock.py core --lock FILE      # another path
```

`CONTRACTS.lock` holds one line per public item: the hash of its own contract text, folded
together with the hash of every spec definition and constant or type it cites (transitively).
So changing `MAX_PAIRS` from 256 to 512 changes `split_urlencoded`'s entry even though no clause
was edited. The lock also hashes each cited spec definition and constant, the build file's
trust lists, crate attributes, `specs/Allows.antt`, the `ghost { from .. use .. }` imports that
clauses resolve bare names through, and, for an app, each framework declaration.

`--check` exits 0 if nothing changed, 1 if anything was added, removed or changed, and
explains each changed item ("its own text changed", "cited type:MAX_PAIRS changed",
"now cites spec:Lib.cut"). Whitespace and `--` comments in specs are normalized away; a body
edit does not change the lock. A real run after editing a constant and a spec:
[core-check-after-edit.txt](../tools/contracts/samples/lock/core-check-after-edit.txt).

No crate has a committed `CONTRACTS.lock` yet; the sample locks live under
`tools/contracts/samples/lock/`. Adopting one is a decision for each crate.

## diff

```sh
python3 tools/contracts/diff.py main HEAD core json            # Markdown to stdout
python3 tools/contracts/diff.py main --worktree core           # against the files on disk
python3 tools/contracts/diff.py main HEAD core --exit-code     # exit 1 if anything needs approval
```

A contract-only diff between two revisions: changed, added and removed items with old and new
text, changed spec definitions and constants, changed declarations and trust. Bodies and proofs
are left out; the files that changed are only listed. Textual signs of weakening are listed
first under **Needs explicit approval**:

- an `ensures` removed, or its text changed (the tool cannot tell stronger from weaker);
- a `requires` added or changed;
- `#[total]` or `#[never_panics]` removed, `#[partial]` added;
- a ghost invariant removed or changed;
- a public item removed;
- a new axiom or unproved module, `proved = False`, `proves_on_build = False`;
- a cited spec definition or constant changed (every contract citing it may mean something else);
- the ghost imports or `Allows.antt` changed (a new import can turn a pattern variable into a match).

It is advisory, for local workflows, not a gate. The real check of "not weaker" is a proof that
the new `ensures` implies the old and the old `requires` implies the new; this tool only says
where such a proof, or a stated reason, is needed. Sample on real history:
[d0fcd8a..91fbcfd](../tools/contracts/samples/diff/d0fcd8a..91fbcfd.md), where `decode`'s
`rejected` clause was split in two; the tool flags it because it cannot see that the two new
clauses together say the same.

## mutate

```sh
# list the mutants of some functions (no build)
python3 tools/contracts/mutate.py core --fn push_text_escaped --fn split_lines --list
# build each one in a Bazel lane module
python3 tools/contracts/mutate.py core --module $CASCABEL_SCRATCH/lanes/NAME/module \
    --subdir core --target //core:cascabel_core --fn push_text_escaped --fn split_lines \
    --report report.md --log mutants.jsonl
```

For each chosen function it generates small mutants of the body: comparison and arithmetic
swaps (`<`/`<=`, `==`/`!=`, `&&`/`||`, `+`/`-`), off-by-one integer literals, a dropped `!`, a
guard whose block returns made `false`, a dropped `push`/`+=` statement, `true`/`false`, and an
early return of a default value. It copies the crate into the lane module, checks that the
unmutated copy builds, then for each mutant writes it into the copy, runs `bazel build TARGET`,
and restores the original. At the end it builds the unmutated copy once more and removes it. The
repository is never edited.

Outcomes: **killed** (Bazel ended with 1 and names an open goal in the contracts or theorem step
of TARGET itself), **survived** (the build exited 0 and names TARGET as built), **invalid**
(refused in any other way: it did not compile, a proof line in `proofs/` or `specs/` was refused
without an open goal, the existing `proofs/` no longer fit the new body, a tactic stopped, or Bazel
itself failed; it says nothing definite about the contract), **timeout**. A kill is split by the failed goals' names: by the *contract*
(`returns`, clause, callee `requires`), by *safety* (overflow, bounds), by *totality* (a loop's
termination measure, for `#[total]`), or by the *proof only* (every failed goal is a loop
invariant or other step written for the original body). A kill by the proof only is weaker
evidence: the mutant may break the contract (the invariant is just where it first shows) or
may meet it with a different proof. The report gives a strict kill rate without those; the
true rate lies between the strict and the loose one.

A survivor is either equivalent to the original (no input tells them apart) or a sign that the
contract is too weak. Each needs a person to decide. The lane module needs the setup in
`docs/building.md` §1 (a `MODULE.bazel` and the shared `.bazelrc`).

The script ends with 2 and writes no report (an older file at that path stays as it is) when a
result could be of something else than the mutant:

- `--target` is not a target of the copy in `--subdir`, or has no theorem of its own that reads
  every mutated file;
- the folder `--subdir` exists in the module, or is behind a symlink. The script does not replace
  a folder: remove it by hand, also after a run that was killed;
- another folder of the module has the name of a folder of the crate's checkout, but is neither
  that folder nor an equal copy;
- a build fails and names only other targets, or exits 0 without building the target;
- a source file of the checkout or the copy changes during the run;
- the unmutated copy does not build, before the first mutant or after the last.

`--log` names a new file: a log holds one run. Its first line has the crate, the target, the command
and the SHA-256 of every source file of the crate: the files that end in `.rt`, `.rs`, `.antt`,
`.bazel`, `.bzl`, `.c` or `.h`. Other files, such as the `.js` file of a client crate, are not in the
log, so `--from-log` does not notice a change to one. Each mutant's line has the target, the steps
that failed, what the build printed for them (without the module's path, cut at 4000 characters and
marked there) and the SHA-256 of the whole output. The last line has the number of mutants and the
exit status of the last build.

`python3 tools/contracts/mutate.py CRATE --from-log LOG` renders the report again. It takes only the
log of a complete run on CRATE, and only while the crate's source files are those of the run. So the
report of an older run can be rendered again only at its own commit. The crate's dependencies and
the compiler are not compared.

Each mutant costs one incremental verified build: about 2.5 to 3.5 s for `core` with the shared
cache warm.

## lint

```sh
python3 tools/contracts/lint.py core json db/schema
python3 tools/contracts/lint.py core --format md       # as in samples/lint
python3 tools/contracts/lint.py core --exit-code       # exit 1 on any `warn`
python3 tools/contracts/lint.py core --level warn      # hide `info`
```

Every check is a **heuristic** over text. Most come from Rattle's
`docs/THREAT_MODEL_DETAILS.md`, "Contracts that mislead"; the rest from
[contracts.md](contracts.md), "Checking that a contract is strong enough".

| Check | Level | Looks for |
|---|---|---|
| `bare-constant` | warn | An ALL_CAPS name in a clause that is not `types.X`, `specs.X`, an import or a bound variable; a capitalized unknown name after `Some`/`Ok`/`Err`. In a pattern it binds a fresh variable (`Some LIMIT` matches any `Some`). |
| `suffixed-literal` | warn | `1u8`, `-1`, `'a'` in a clause. |
| `dash-dash` | warn | `--` in a clause: AnTT reads the rest of the line as a comment. |
| `unspaced-operator` | warn | `x∷[]`, `n+1`: an operator with no spaces is part of a name. |
| `new-in-requires` | warn | `.new` in a `requires` or a ghost invariant. |
| `lookalike` | warn | Cyrillic or Greek letters that look Latin in a clause. |
| `struct-existential` | warn | `(x : types.T) ×` where `T` has a ghost invariant, which the existential ignores. |
| `io-without-always` | warn | `ensures io`/`requires io` outside `main` with no `always io`. |
| `unsatisfiable-requires` | warn | `requires { false }`, `n < 0` on an unsigned parameter, `x < x`, or two `requires` that contradict. Any body meets such a contract. |
| `bounds-only-ensures` | warn | A function named like a parser (`parse`, `decode`, `split`, `find`, ...) whose every `ensures` only bounds its output (lengths, offsets, limits, error codes). It is memory-safe and says nothing about what it parsed. |
| `placeholder-spec` | info | A clause citing a spec defined as `⊥`. |
| `no-contract` | info | A public function in a `.rt` file with no `requires`/`ensures`, whose result type carries no ghost invariant. |
| `cites-nothing` | info | No clause cites `specs/`, an import or a `types.` constant, and none pins `result` or `.new` exactly. |
| `caret` | info | `^` in a clause is a power, not xor. |
| `display-impl` | info | An `impl Display` with clauses: it can meet them by returning an error. |
| `spec-tactic` | info | `search` in a spec definition. |
| `build-trust` | info | Axioms, unproved modules or `proved = False` in BUILD. |

The test fixture `tools/contracts/tests/fixtures/weak` seeds one case of each check; the test
suite checks every one is flagged, and that the `good` fixture, `json` and `db/schema` raise no
warning. `core` raises none either: its five parsers (`split_urlencoded`, `split_lines`,
`parse_request_line`, `parse_header_line`, `parse_head`) state what they parse, as
`core/PROOF-STATUS.md` lists.

## Tests

```sh
python3 -m unittest discover -s tools/contracts/tests -v
```

The tests use the real crates (`core`, `json`, `db/schema`, `examples/board`) and the two
fixtures. They run in about fifteen seconds and never run Bazel: `mutate` gets a stand-in for it. Temporary files go under
`tools/contracts/.tmp` (or `$CONTRACT_TOOLS_TMP`), never `/tmp`.

## Limits

- **Text, not resolution.** The tools find items by bracket matching over the source with
  comments and strings blanked out. They do not resolve names the way the compiler does: a
  clause name the threat model says resolves surprisingly (a prelude name, a renamed trait,
  `types.X` inside a module) is read as written. Names they cannot find are listed as
  unresolved in the surface.
- **Specs are split into definitions by layout**: a definition starts at a line in column 0
  and runs to the next. `mutual` blocks count as one definition. Dependencies between
  definitions are found by name, so a local variable named like a definition adds a citation
  (the lock errs towards reporting a change).
- **Other crates are not followed.** A ghost import from another crate's specs is listed by
  name and not hashed.
- **Declarations are found by constructor name** (`EntityDef { .. }`, `Procedure::write(..)`,
  `Channel::new(..)`, functions returning `RouteN`, and calls chained on `Router::secure(..)`,
  `Router::public()`, `Router::<App>::secure(..)` or a variable bound to such a chain in the same
  block). One built another way, through a loop or a helper, is not found, or is shown as the
  expression written. So registrations are missed in a function that takes the builder
  (`client_runtime::routes(builder)`) and on a variable bound to what a function returned
  (`let b = admin.register(Router::secure(access))`), and nothing in the output says so. A guard is
  shown as written: for `get_for(path, guard, ..)` that is the name `guard`, not its definition.
- **Weakening flags are textual.** `diff` cannot tell a stronger `ensures` from a weaker one;
  it lists every changed clause. A clause split in two looks like a removal.
- **A mutant is only as good as its build.** `mutate` cannot see a change by another process that
  is undone before the next check, nor a folder that only the module has, except through the last
  build of the unmutated copy. A target with `proves_on_build = False` is built without its proof,
  so all its mutants would survive; no crate here has that.
- **Mutation kills depend on the proofs.** A mutant can be refused because the original loop
  invariant no longer holds, not because the contract rules it out; the report separates
  those. Survivors may be equivalent mutants.
- **Lint checks are heuristics** and cover only the threat-model items that show in text. Most
  items on that list (equality through cells, `dyn`, trait impl numbering, stale caches) cannot
  be seen this way.
