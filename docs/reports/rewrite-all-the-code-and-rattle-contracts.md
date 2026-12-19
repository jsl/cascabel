# Rewrite All the Code, All the Time, and Rattle's Contracts

*What an AI-forward web framework on Rattle should take from Adam Chlipala's argument, and what it should not*

18 December 2026. Written for an early experiment that is building a web framework (Cascabel) and libraries on Rattle.

## Executive summary

**The article.** Adam Chlipala's "Rewrite All the Code, All the Time" appeared on his Substack *Structure and Guarantees* on 4 August 2026. Chlipala is an MIT professor and the author of Ur/Web, which the experiment already cites for its goals. He argues that production code is about to stop being scarce: code becomes "a throw-away automatic byproduct of the real long-lived artifacts", as assembly is today, and those artifacts are specifications. Organizations will compete on specifications, and every codebase can be regenerated whenever a new security concern, algorithm or performance constraint appears. His twist: neither natural language nor structured English such as EARS can carry this. It needs specifications with formal meaning and machine-checked proof that each output meets them; then "the same specification … can be handed to a succession of adversarial implementers" safely. Follow-up posts add that what persists is what makes generation predictable, that old data formats belong to the next version's specification, that testing moves to the system boundary, and that Hyrum's law and field debugging remain open.

**How it relates to Rattle.** Rattle is close to the machine his argument needs. Its threat model already treats the proof author as the adversary: "you can trust a program without reading its proofs, even if their author is careless or looking for a shortcut." Its zlib example shows three implementations proving one 500-line specification. In that sense the article's "two contractors" are Rattle's normal way of working. But Rattle protects the specification much less than the proof. Hostile `src/` and `specs/` are out of scope ("someone has to read the contracts"). Contracts sit inline in `src/`, so an agent rewriting a body can edit the contract beside it. Contracts can say less than they appear to, without warning, in dozens of documented ways. The front end is trusted and miscompiles some programs. The experiment's unproved builds have no acceptance gate: contracts are not even parsed, `requires` is unchecked, and there are no bounds checks. Time, memory, liveness, the browser, the database and data migration lie outside contracts.

So "rewrite all the code" is safe today only for proved modules with strong, pinned contracts. Everywhere else it means "rewrite and hope the tests catch it".

**Top recommendations, in priority order:**

1. **Make the contract surface a separate, hashed, human-reviewed artifact.** Put contracts on traits in contract crates and implementations in generated crates. Generate a `CONTRACTS.lock` that includes the constants the contracts cite.
2. **Make regeneration one command whose only acceptance gate is a proved build** with an unchanged contract lock and an unchanged axiom list. Prove one vertical slice end to end first, because until then the gate does not exist.
3. **Check contract strength mechanically.** Use mutation ("break the body, the build must refuse"), vacuity witnesses, a lint for misleading contracts, and a red-team "second contractor" agent that tries to write a wrong implementation that still verifies.
4. **Build a contract review surface.** Diff contracts apart from code, and require a proof that a changed contract is not weaker than the old one, or else an explicit approval of the weakening. Show a derived, non-authoritative plain-language reading.
5. **Fix the seams and the data.** Treat schema values, routes, typed procedures, push channels and island specs as the fixed points. Add migration contracts and versioned wire formats. Keep modules under about 1,000 lines so that proofs are cheap to redo.
6. **Cover what contracts cannot say with evals.** That means performance and memory budgets declared beside the contracts, browser differential tests, UX flows and stack-depth tests. Record provenance for every generated module.

**Do not adopt** English specs as the source of truth, regeneration on a calendar, free regeneration of data layouts, or an absolute "nobody reads generated code" rule while builds are unproved.

---

**Source note.** I got the article's full text from its public page. I also examined its one diagram, and I read five related posts by the same author in full or in large part. Quotations come from those copies. The Rattle side comes from the local repository and the experiment's own documents, which were read but not modified. I ran no Rattle builds for this report. Marks used: **[article]** is what Chlipala writes, **[Rattle]** is what Rattle's documents say, **[experiment]** is what the experiment observed, and **[reading]** is my own analysis.

## 1. The article, faithfully

### 1.1 Who, where, when

Adam Chlipala posted it on *Structure and Guarantees* (stng.substack.com) on 4 August 2026, subtitled "The coming economics of software engineering and an important place for formal methods". It continues his 28 July post on security. On 11 August he followed with a post on starting the rewriting cycle socially, and on 18 August with "Automatic Programming Should Be More Like SQL", which answers reader objections. Chlipala wrote Ur/Web and the Fiat refinement framework, and *Certified Programming with Dependent Types*.

### 1.2 Thesis and arguments [article]

1. **Code stops being scarce.** "We need to stop thinking of production-ready code as a scarce resource." Within a few years, "the cost of ongoing reimplementation of significant code bases drops to the levels associated with SaaS subscriptions today." Whenever security knowledge improves or a better algorithm appears, "we will be able to regenerate all of their code to comply."
2. **The strong version: code is a byproduct.** "Code as we know it will become a throw-away automatic byproduct of the real long-lived artifacts, joining formats like assembly language."
3. **Abstraction always rises.** A 1962 report said "managers can now do their own programming"; the subject was compilers.
4. **Specification versus implementation is a spectrum.** He calls the hard distinction "counterproductive" and proposes to "store the highest-level description of requirements that we can get away with". Changed non-functional requirements are folded in, and the code is regenerated. He singles out security (secrecy policies applied to newly discovered leak vectors) and performance. He is "surprised at how rare it has been for practical programming languages to support annotations that spell out performance requirements, so that it's a compile-time error if code can't be produced that is fast-enough."
5. **The acceptance criterion.** "The game is to capture requirements unambiguously enough that any program meeting them will be acceptable." The image he uses is two rival contractors: one writes the specification "defensively, assuming the least-charitable reading by an implementer", and the other writes any program that meets it. Handing the same specification "to a succession of adversarial implementers … can, in theory, be an entirely safe way to maintain a program."
6. **Economic consequence.** Codebases "shrink dramatically in value". "What matters instead is having the right specifications. We reanimate them in new circumstances just like we recompile code today."
7. **Natural language won't cut it.** He shows EARS ("WHILE inventory of product X remains, WHEN the button for X is pressed …, the vending machine SHALL dispense one X") and points out that everything outside the keywords is "freeform natural language", which a generator may misread "through either innocent misunderstanding or crafty malice". Spec-driven tools that refine English through several steps create "bottlenecks where human attention must be applied". His conclusion: "Regenerating based on new requirements should be as push-button as recompiling."
8. **The diagram.** It shows four columns: manual translation, compiler, LLM, and verified generator. Dashed red arrows are "interpretive translation", which needs a human or model to interpret. Solid blue arrows are "semantics-defined translation". The LLM column takes "structured requirements" through an interpretive LLM step. Only the fourth column takes a formal specification through a "verified generator (specification-preserving)".
9. **Formal methods are the enabler.** He calls deep learning's dominance a "historical accident", expects component libraries that AI invokes by name, and expects inference hardware to "work natively with formal logic".

**What the article leaves open.** He defers the generation method explicitly ("multiple articles worth of content"). It also does not discuss the cost of writing specifications, persistent data, debugging, or how users react when incidental behavior changes.

### 1.3 What the follow-ups add [article]

- **The SQL analogy (18 August).** You keep queries and index hints in version control, not query plans: "what persists … is exactly the information that makes remaining code generation sufficiently predictable". Generation "don't need to be deterministic", but sometimes top-level determinism is needed, for example for side channels or reproducibility.
- **Data.** "Part of the specification for the next version of a program is that it is able to begin with the old contents of a database." Generated schemas must be saved in version control.
- **Testing moves.** Proof removes the need to test internals. "The risks that remain are in the specification, perhaps most importantly in how we characterize the other systems that ours interacts with – so testing should be focused on that interface boundary", ideally against an executable specification.
- **Open problems he names himself.** Hyrum's law ("undocumented features are bad"), debugging in the field (maps from running code back to specification parts), and scaling as the world gets more complex. He prefers correct-by-construction generation (stepwise refinement, 6 October) to "generate, then verify".
- **Specification mistakes.** The 26 May and 28 July posts argue that end-to-end verification catches specification mistakes in internal components. When a new bug class appears, you strengthen a shared specification library once, and every project that uses it inherits the fix.
- **Linking (8 December).** With one expressive proof language and formal semantics for intermediate languages, "nothing about the programming languages or tools used with them is trusted", except at the very top and the very bottom of the system.

### 1.4 My reading [reading]

The argument is strongest about *trust*: proof replaces review of generated code. It is weakest about *which specification*. Everything depends on specifications that are complete, legible and stable, and he treats writing them as engineering effort rather than as the binding constraint. For a web application, the "other systems" at the boundary are large: browsers, databases, networks, payment providers, and people. That is where his own analysis puts the remaining risk.

---

## 2. Rattle's contracts, point by point

### 2.1 Where Rattle makes "rewrite everything" safe

| Article's requirement | Rattle mechanism | Status |
|---|---|---|
| Any implementer, even an adversarial one, can be accepted | The adversary is "the author of `proofs/`, who may be wrong, lazy or looking for a shortcut". Proofs cannot use holes or unlisted axioms. Specs cannot name `proofs/`. [Rattle, THREAT_MODEL_DETAILS] | Holds, given the trusted base |
| The specification is durable and implementations are swappable | zlib: "three implementations … all prove the same theorem" against a 500-line reference decoder. `references/large.md`: "The fast version gets the same contract text." [Rattle] | Demonstrated |
| A verified generator, not an interpretive one | The verified backend proves semantic preservation from MIR to x86. Contracts become proof obligations over MIR. The proof generator and borrow checker are untrusted. [Rattle, README] | Holds below MIR only |
| Push-button | `bazel build` exits 0 or it does not. The agent loop is "done when `bazel build` exits with 0". [Rattle, SKILL] | Holds for proved builds |
| The agent must not game the spec | "Never get a pass by weakening a contract, strengthening a `requires`, or adding `proved = False`, `unproved` or `axioms`" [Rattle, SKILL] | Policy only, not enforced |

[reading] For proved modules, Rattle makes the thought experiment everyday practice: the kernel, not a reviewer, rejects a wrong rewrite. Linear types rejected the V8-style decoder bug even unproved [experiment], and `lemmas/` is a form of Chlipala's "specification libraries".

### 2.2 Where it is not safe (yet)

**1. Specification completeness is the whole risk, and Rattle says so.** "A weak `ensures` says little, and a `requires` that no caller can meet says nothing." Hostile `src/`, `specs/` and build files are out of scope: "Someone has to read the contracts and the specs that they cite." [Rattle] The list of contracts that mislead is long, and the compiler accepts each one without a warning. Examples:

- `Some LIMIT` in a pattern binds a variable that matches any `Some`.
- A clause sees nothing inside a `Cell` or `Mutex`.
- "An impl of `Display` can meet its contract by returning an error."
- A contradictory lock precondition lets any body pass.

[reading] Worst for regeneration: "`types.LIMIT` is whatever the code defines, so editing that constant changes each claim that cites it, with no edit to a contract." An agent touching only "implementation" files can silently change a reviewed contract's meaning.

**2. Contracts live in the code.** In Rattle, `requires` and `ensures` sit on function signatures in `.rt` files under `src/`. [reading] The article's model separates the specification-writer from the implementer. Rattle's file layout does not. An agent regenerating a body has write access to the contract above it, and nothing in Rattle notices if it edits that contract. This has to be fixed at the framework level (§3, R1).

**3. The front end is trusted and imperfect.** "Proofs are about MIR, so a bug in lowering source to MIR … means that we verify the wrong program." An agent audit found "dozens of bugs in the front end, foreign code support and contracts", and "every search has found something". [Rattle] [reading] A regenerated implementation is new source, so it can hit new paths through the front end. Proof does not cover that risk, but independent differential tests do.

**4. Unproved builds give no guarantees.** The experiment found that unproved Rattle:

- does not parse contract text (`ensures { ) ) ] ∀∀ }` builds);
- does not check `requires` (`hex_digit(100)` returned 155);
- does not enforce `#[total]`;
- performs no bounds or overflow checks in plain Rattle (`255u8 + 1` gives 0, and an out-of-range index reads garbage or segfaults).

One example shows the stakes: `finish()` on a non-empty stack leaks frames, so memory use grew from 11 MB to 705 MB over a million rejected inputs while every self-check still passed. "Only the proof catches this." [experiment] Rattle itself says: "Rattle makes no guarantees for a program that's built without proofs, where even safe code can corrupt memory." [reading] Today the experiment is in the article's *third* column, not its fourth: the contracts are only aspirational and the acceptance gate is tests. Typing and linearity are real and useful, but they do not replace that gate.

**5. Properties contracts do not cover.** "We make no claims about time, memory usage or side channels." A stack overflow "immediately satisfies any contract". IO contracts describe system calls, "rather than what ends up on disk". There is no liveness proof. Performance and resource bounds are open questions. [Rattle] [reading] Chlipala's main example of folding a new requirement into the specification is performance, and Rattle cannot express it yet. The browser (JavaScript agreement is stated but its proofs are holes), the database (FFI contracts are axioms, and SQLite's `CHECK` semantics are "tested, never proved") and the network all sit at his "interface boundary". [experiment]

**6. Persistent state outlives every rewrite.** Rattle's theorem covers one process. Data on disk, in the database, in browser storage and in old cached JavaScript is outside it. [reading] Chlipala's answer is that the next version's specification includes the old format, which is right. But the experiment's `cascabel-db` can currently express only additive migrations; anything else is "rebuild needed". Its one migration theorem (Q6, "under `Safe`, no step … is destructive") is a safety property, not a preservation property.

**7. Proofs are not durable across a rewrite.** Goals are named after code: loops get their names from variables or labels, and "edits rename goals". A build "reproves the whole of an edited crate". Each declaration has an unraisable step limit, and the guide tells authors to "expect twenty runs or more". `large.md` says it bluntly: "Redoing proofs after a change of design is the largest avoidable cost." [Rattle] [reading] This refines the article. The durable asset is **contract + `specs/` + goal-independent `lemmas/`**. Invariants and goal answers in `proofs/` are regenerated together with the body. Each regeneration costs compute and time, and that cost should be budgeted.

**8. Hyrum's law in a web application.** Users depend on URLs, form field names, JSON shapes, element order, error text, timing, and even page layout. [reading] A contract that leaves order free (which Chlipala welcomes) lets a regeneration reorder a list that users rely on. The framework has to decide which observable behaviors are contract and which are free, and the observable surface of a web app is large.

**9. Human attention moves; it does not vanish.** Rattle lists "contract legibility" as an open question [Rattle]. Böckeler, trying spec-driven tools, wrote "I'd rather review code than all these markdown files". [reading] "Humans review contracts, nobody reads generated code" fits the article only if contract review proves cheaper and more reliable than code review. R3 and R4 exist to make it so.

### 2.3 Comparing what stays stable

| | Article | Rattle today | What the framework should pin |
|---|---|---|---|
| Durable | Formal specification + index-style hints + saved schemas | Contracts, `specs/`, `lemmas/`, `main`'s guarantee | Contract crates, schema history, route, procedure and push declarations, budgets, eval suites |
| Regenerable | All code, non-deterministically | Bodies and `proofs/` (with re-proving) | Implementation crates, proof glue, compiled JS/wasm |
| Trusted | Specification and a "standardized trustworthy checker" | AnTT, front end, MIR semantics, machine model, Bazel, FFI axioms | Same, plus the contract-lock tool and the eval harness |
| Tested | The boundary, against executable specs | Not covered by proof | Browser, DB, network, UX, performance |

---

## 3. Recommendations, in priority order

### R1. A separate, locked contract surface

**What.** Humans review the contract crates. Agents may replace the implementation crates wholesale.

**Why.** It is the article's two-contractor split, and it closes the gap in §2.2 items 1 and 2.

**How.** Rattle already has the mechanism: "An impl can't add clauses. Put them on the trait, over a `ghost` member." [Rattle, SKILL] Declare each module's interface as a trait with clauses in a contract crate. The generated crate provides the impl. *(Rattle-flavoured sketch, not checked by a compiler.)*

```rattle
// contracts/notes/src/lib.rt  -- reviewed; edits need approval
pub trait Notes {
    #[total]
    fn list(cx: &Cx, db: &Snapshot) -> Page
        ensures tenant { specs.OnlyTenant cx.now.tenant result.now }
        ensures all    { specs.ListsEvery cx.now.tenant db.now result.now };

    fn add(cx: &Cx, db: &mut Store, title: &[u8]) -> Result<Id, Error>
        requires { specs.Member cx.now }
        ensures ok  { (i : Id) → result ≡ Ok i → specs.Added db.old db.new title.now i }
        ensures err { (e : types.Error) → result ≡ Err e → db.new ≡ db.old };
}
```

```
app/
  contracts/   traits with clauses, specs/, lemmas/, schema value, routes,
               procedures, push channels, budgets.toml, CONTRACTS.lock   (human-reviewed)
  impl/        generated crates: bodies + proofs/                        (replaceable)
  evals/       differential, UX, performance suites                     (human-reviewed)
  provenance/  one record per generated module
```

`CONTRACTS.lock` is a normalized hash of the contract crates, plus every `types.*` constant they cite (closing the `types.LIMIT` hole), plus crate attributes such as `#![total]`, plus `Allows` entries and the approved axiom list. For a whole program, pin `main`'s claim the way the threat model recommends: prove by `refl` that `main-guarantee` equals a claim written independently. Give regeneration agents write access only to `impl/`. Never let them touch `BUILD.bazel`, `MODULE.bazel` or macros, because Rattle does not defend against hostile build files.

**Cost.** One more crate per module. "A method's clauses are its trait's, and an impl adds only when it ends and what it does", which is what we want, but IO clauses are refused on traits, so IO-bearing handlers need a different pin (a reviewed wrapper with the contract, calling generated pure code). Mind the trait traps the threat model lists (parameter names, default bodies, unbodied methods).

**How to tell it works.** A test regeneration that edits a contract, a cited constant or a build file is rejected before any proof runs.

### R2. Regeneration as a command, with the proved build as the gate

**What.** `cascabel regen <crate>` takes the locked contracts, a model and a prompt, and produces a new body plus `proofs/`. It accepts the result only if all of these hold:

1. The lock is unchanged.
2. A proved `bazel build` passes.
3. `NAME.verdict.axioms` matches the approved list.
4. The strength checks of R3 pass.
5. The evals of R6 pass.

The output is a pull request labelled "regeneration: contracts unchanged", which needs no code review.

**Why.** "As push-button as recompiling". The SQL post's point that generation may be non-deterministic as long as the specification is strong enough.

**How.** First prove one vertical slice end to end: `cascabel_core` escaping, the JSON decoder (`#[total]`), and one handler pair. Until that exists the gate is empty (§2.2 item 4). Label every unproved artifact `unproved` in its provenance record, and refuse the "no code review" label for it. Follow the threat model's cache advice: regeneration jobs must not share AnTT or Bazel caches with untrusted jobs. "Editing during a build" is a known hole, so build from a clean checkout.

**Cost.** Proof compute and wall time on every regeneration. Most of the experiment's engineering effort moves to getting proofs through.

**How to tell it works.** Regenerate the same proved crate three times with different models and get three different bodies. All three pass and the lock does not change, as with zlib.

### R3. Checks of contract strength

**What.** Four automatic checks that a contract says enough.

- **Mutation.** Rattle's own advice is: "break the body on purpose and check that the build refuses it" (SKILL), and "finish by planting bugs" (`large.md`). Automate it: generate N mutants of each accepted body (flip a comparison, drop an update, return early, return the empty page). A mutant that still proves marks a weak contract. MutDafny and IronSpec do this for Dafny, and IronSpec found ten specification bugs across six real verified systems.
- **Second contractor.** A red-team agent is told to write an implementation that meets the locked contract but is *wrong* by the evals or by a reference model. This is Chlipala's adversarial implementer made concrete, and DafnyCert's notion of a certificate of weakness: an alternative implementation that verifies but gives different output.
- **Vacuity.** For each `requires`, a proved caller witness shows the precondition can be met. For each lock precondition and existential, check the threat model's specific traps (contradictory lock preconditions, existentials that ignore invariants).
- **A lint for misleading contracts.** Turn each item in "Contracts that mislead" into a lint over clause text: a capitalized name in a pattern, a suffixed literal in a pattern, `--` after a tab, look-alike Unicode names, `.new` in a precondition, a `Display` contract that allows errors.

**Cost.** Mutants cost proof runs, so sample them and run the full set nightly. The red-team agent costs tokens.

**How to tell it works.** Seed known-weak contracts (the threat model's own examples) and check that every one is flagged. Track the mutant kill rate per crate as a number shown during review.

### R4. A contract review surface

**What.** The pull request shows the contract diff apart from the code diff (code is usually hidden). Each changed clause gets:

1. **Old and new text**, side by side.
2. **A generated plain-language reading.** It is produced by a different model from the one that wrote the contract, and it is checked by back-translation. It is marked as non-authoritative.
3. **A refinement check.** The tool generates obligations saying the new contract is at least as strong as the old one: the new `ensures` implies the old, and the old `requires` implies the new. If they prove, the change is "strengthening". Otherwise it is flagged as **weakening** and needs explicit approval with a reason.

```antt
-- generated for Notes::list, lock v12 → v13; must prove or be approved as a weakening
list-not-weaker : (t : Tenant) (db : Db) (p : Page) →
    specs.v13.ListsEvery t db p → specs.v12.ListsEvery t db p
```

**Why.** The article moves all human attention to the specification. Rattle's "no command prints what a clause resolves to" makes reading raw text risky. Chlipala's refinement is the right notion of "not weaker".

**Cost.** Keeping old spec versions importable as `specs.vN`, plus some proof work on every contract change.

**How to tell it works.** Reviewers' time per change, and weakenings caught before merge, measured against a seeded set.

### R5. Seams sized for regeneration, with shared spec libraries

**What.** These are the fixed points:

- the schema value (`cascabel-db`);
- typed routes;
- typed procedures and push channels, each declared once with argument, result and message types and an authorization predicate;
- island specs.

Everything between them is generated. Keep each generated crate under about 1,000 lines, because a build reproves the whole of an edited crate. Follow the "plain version first" pattern: a slow executable reference model of the app is the spec (zlib's `twin`), and handlers are proved against it. That model is also Chlipala's "executable specification" for testing the boundary. Move web security properties into shared spec libraries, so that a new bug class means strengthening one library and regenerating:

- `IsMarkup` and escaping;
- tenant isolation (`OnlyTenant`);
- read/write separation;
- CSRF;
- open-redirect freedom.

**Why.** Chlipala's specification libraries and the SQL analogy. **Cost.** Designing seams before the code exists, without macros to generate boilerplate.

**How to tell it works.** Track the share of a feature change that touches contracts compared with generated code, and the time to re-prove per regeneration.

### R6. Data, wire-format and migration contracts

**What.** Schema history is append-only and never regenerated. Each schema change ships with a migration that has a *preservation* contract, not just Q6's safety property. Wire formats count as persistent state too: procedure payloads, push messages, URLs and form names. Old JavaScript in open tabs will call new servers, so give procedures versions and require compatibility.

```rattle
pub fn lift_v12_v13(old: &Rows12) -> Rows13
    ensures keeps { (r : Row12) → specs.In r old.now → specs.In (specs.lift r) result.now }
    ensures valid { specs.AllValid specs.schema13 result.now }
```

**Why.** "The specific format of that database is part of the specification of the new version."

**Cost.** Table rebuilds and renames, which `cascabel-db` does not yet support. The database itself stays an axiom.

**How to tell it works.** Every release replays migrations over anonymized snapshots and round-trips old clients against the new server.

### R7. Evals for what contracts cannot say

**What.** Budgets are declared beside the contracts, reviewed like contracts, and checked by measurement:

```toml
[route."GET /notes"]
fixture = "notes-10k"
p95_ms = 25
max_rss_growth_kb_per_10k_requests = 100   # the experiment saw ~300 KB per 9k GETs, unexplained
max_stack_depth_input = "json-depth-10000" # a stack overflow satisfies any contract
```

Alongside the budgets:

- browser differential tests for islands, until a wasm target can be proved against a mechanized semantics;
- headless UX flows and accessibility checks;
- differential tests that cross-check front-end behavior (Rust dialect against the rustc proxy);
- a Hyrum's-law suite: snapshots of observable HTML structure, order and error text that are declared stable.

**Why.** Rattle makes "no claims about time, memory usage or side channels". The article wants performance in the specification, and measurement is the closest available substitute.

**How to tell it works.** Regressions are caught before merge, and flaky budgets stay under an agreed rate.

### R8. Provenance and reproducibility

**What.** One record per generated module:

```json
{"crate":"impl/notes","contracts_lock":"sha256:…","compiler":"sha256:…","model":"<id>",
 "prompt":"sha256:…","verdict":"proved","axioms":"sha256:…","mutant_kill":"47/50",
 "evals":"pass","generated":"2026-12-18T…"}
```

Keep the generated code in version control as a reviewed-by-machine artifact, not as source. You need it to rebuild exactly, to debug incidents, and to bisect. Add Chlipala's "maps of running code to the parts of specifications that determined it" by stamping contract IDs into logs and errors.

**Cost.** Small. **How to tell it works.** Any production binary can be traced to its contracts, its model and its verdict in one step.

### What not to adopt

- **Natural-language or EARS-style specs as the source of truth.** The article's central argument is against them, and so is the evidence on spec-driven tools. Use English only for drafting and for the derived readings in R4.
- **Rewriting on a schedule.** Every regeneration costs proof compute and risks breaking behavior users depend on (Hyrum's law). Regenerate on triggers: a contract change, a new bug class, a library upgrade, or a missed budget.
- **Regenerating data representations freely.** Migrate on purpose, under contract.
- **"Nobody reads generated code" as an absolute rule today.** The front end is trusted and buggy, and unproved builds have no gate. Keep it as the goal for proved modules, and keep an incident exception.
- **Nondeterministic specifications where secrecy matters.** Chlipala himself warns of side channels, and Rattle cannot prove constant time.
- **Heavy custom generator infrastructure.** Böckeler warns that spec-as-source may get "the downsides of both MDD and LLMs". Use Bazel, Rattle and a thin regeneration command.

---

## 4. Risks and open questions

- **Platform risk.** Rattle is a research preview, "not maintained", unaudited, with known soundness holes, and AnTT's kernel is days old. The whole strategy depends on a checker whose own trust story is still forming.
- **Specification cost may dominate.** If reviewing contracts plus their AnTT specs costs more than reviewing code, the economics reverse. Contract legibility is unsolved, and R3 and R4 are attempts at it, not proof that it can be solved.
- **Proof throughput.** Twenty or more prover runs per function and whole-crate re-proving may make regeneration slower than the article's "recompile" picture. This has not been measured for this experiment.
- **The boundary is most of a web app.** Browser, database, network, TLS and people are all axioms or tests. Until wasm gets a mechanized semantics, client agreement rests on differential tests.
- **Hyrum's law with human users** is open, by Chlipala's own account.
- **Adversarial contract text.** A model that drafts contracts is what Rattle calls "hostile `src/`" (crafted text, look-alike names, comments that hide code), and that is out of Rattle's scope. The framework's lint (R3) is the only defense, and it is incomplete.
- **The generation method is open.** The article defers it, and Chlipala prefers correct-by-construction refinement to the generate-then-verify loop the experiment uses. Whether agents plus AnTT can reach his "push-button" standard is the experiment's real question.

---

## Sources

**The article and its author's related posts** (all read from the public pages; dates from page metadata)

- Chlipala, "Rewrite All the Code, All the Time", 4 Aug 2026. https://stng.substack.com/p/rewrite-all-the-code-all-the-time
- Chlipala, "The End of Security Through Obscurity", 28 Jul 2026. https://stng.substack.com/p/the-end-of-security-through-obscurity
- Chlipala, "Productive Signaling: Competitive Software Development, Not Competitive Programming", 11 Aug 2026. https://stng.substack.com/p/productive-signaling-competitive
- Chlipala, "Automatic Programming Should Be More Like SQL", 18 Aug 2026. https://stng.substack.com/p/automatic-programming-should-be-more
- Chlipala, "Correct-by-Construction Code via Small Steps", 6 Oct 2026 (opening sections read). https://stng.substack.com/p/correct-by-construction-code-via
- Chlipala, "Coordinating Trustworthy Development Tools with Proof Assistants", 8 Dec 2026. https://stng.substack.com/p/coordinating-trustworthy-development
- Chlipala, "Simplifying Alignment by Expanding Scope" (on end-to-end verification catching specification mistakes), 26 May 2026 (opening sections read). https://stng.substack.com/p/simplifying-alignment-by-expanding
- Post list: https://stng.substack.com/feed

**Related work**

- Böckeler, "Understanding Spec-Driven-Development: Kiro, spec-kit, and Tessl", martinfowler.com, 15 Oct 2025. https://www.martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html
- GitHub, "Spec-driven development with AI: Get started with a new open source toolkit" (Spec Kit; found via search, not read in full). https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/ and https://github.github.com/spec-kit/
- Thoughtworks Technology Radar, "Spec-driven development" (found via search, not read in full). https://www.thoughtworks.com/radar/techniques/spec-driven-development
- Amaral, Mendes, Campos, "MutDafny: A Mutation-Based Approach to Assess Dafny Specifications", arXiv 2511.15403, 2025. https://arxiv.org/abs/2511.15403
- Goldweber, Yu, Vakil Ghahani, Kapritsos, "IronSpec: Increasing the Reliability of Formal Specifications", OSDI 2024. https://www.usenix.org/conference/osdi24/presentation/goldweber
- "DafnyCert: Certifying Specification Strength in Dafny", arXiv 2611.15548 (seen in search results; not read in full). https://arxiv.org/pdf/2611.15548
- EARS (cited by the article). https://en.wikipedia.org/wiki/Easy_Approach_to_Requirements_Syntax
- Standard references, cited from knowledge and not re-read for this report:
    - Hyrum's law: https://www.hyrumslaw.com/
    - Wirth, "Program Development by Stepwise Refinement", CACM 1971: https://doi.org/10.1145/362575.362577
    - Delaware, Pit-Claudel, Gross, Chlipala, "Fiat", POPL 2015: https://doi.org/10.1145/2676726.2677006
    - Ur/Web: http://www.impredicative.com/ur/

**Local (read-only)**

- Rattle repository: `$RATTLE_CHECKOUT/../README.md`; `rattle/docs/THREAT_MODEL.md`; `rattle/docs/THREAT_MODEL_DETAILS.md` ("The adversary", "Contracts that mislead"); `skills/rattle/SKILL.md`; `skills/rattle/references/large.md`; `rattle/examples/zlib/README.md`; `rattle/docs/GUIDE.md` and `rattle/compiler/proving/statements/README.md` (headings, "Starting without proofs", "A trait's methods").
- Background report: `docs/reports/rattle-report.md`.
- Experiment: `$CASCABEL_ROOT/README.md`, `RATTLE-FINDINGS.md`, `client/DESIGN.md`; `db/RATTLE-FINDINGS.md`, `db/DESIGN.md` (§5.3 to §5.6).
