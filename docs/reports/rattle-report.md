# Rattle: how it works, what it guarantees, and what it might mean for web programming

*Written 2026-12-18 from four sources: the Rattle repository at commit `3237c1496` ("Initial release"), web sources, Rattle's public GitHub page, and an early local experiment. Written for a reader who knows Haskell and Rust well.*

## Summary

- **What it is.** A research-preview, Rust-like language from Anthropic. Functions carry `requires`/`ensures` contracts written in **AnTT**, a new dependent type theory (predicative Cartesian cubical, Agda-like syntax). The compiler turns each function into proof obligations that AnTT's kernel checks, and a verified backend carries the result to an x86-64 Linux executable, stated against a formal model of x86 and Linux.
- **Where the dependent types live.** In the specification and proof layer, not in program types, which are Rust's but **linear by default**. That places Rattle beside Verus, Dafny and RefinedRust rather than Agda or Idris. Unlike Verus and Dafny it uses no SMT solver; unlike RefinedRust its proofs reach the executable, as CompCert's and CakeML's do.
- **What is trusted.** The front end (source to MIR), which the repo says *miscompiles some programs*; AnTT's kernel ("only days old"), elaborator and cache; MIR's semantics; the x86/Linux model (tested, not proved); the unverified `rattle` binary; Bazel; and every foreign-function contract, each an axiom.
- **Maturity.** Unaudited, unmaintained, with documented soundness holes. One target (x86-64 Linux, no glibc); a 4 to 6 hour bootstrap; no package registry, proc macros, TLS, async executor or browser/wasm target.
- **The bet.** AI models write most proofs, moving verification cost from proof engineers to compute. People still have to read the *contracts*.
- **For the web.** In principle: injection unrepresentable *and* proven, tenant isolation as a contract, total parsers for untrusted input, and linear types that keep error paths from leaking resources. An early local experiment drafted a framework, JSON decoder, persistence layer and Elm-style islands in Rattle; **none of it has been compiled by Rattle yet**. TLS, the database (C FFI) and the browser all sit outside what can be proved today.

**Evidence tags:** **[repo]** Rattle's own docs (path given); **[code]** read in source; **[web]** external source (URLs in Sources); **[inference]** my analysis. I built and ran nothing for this report.

---

## 1. What Rattle is, and how far along it is

**Goals [repo, `README.md`]:** end-to-end correctness "all the way down to their executable's bytes running on the target processor"; "10x faster debug builds than Rust" and under 100 ms edit-to-binary incrementally; and a "fully verified, self-hosted O3 backend that is competitive with LLVM O3".

**Demos [repo, `README.md`, `rattle/examples/*/README.md`]:** a verified expression compiler (`exprc`) whose theorem is one line (the bytes it emits, run by Linux, print what the interpreter returns); a verified zlib in three implementations, one with inline AVX-512 assembly, all meeting one ~500-line reference decoder, the fastest reported at about 1.5x libdeflate (preliminary); a ray tracer proved from the rendering equation over the reals down to floats, SIMD and threads; AnTT checking nearly all of Mathlib (230,000+ theorems) and a 1.4 GB translation of a Lean GRH proof that "has not been peer-reviewed yet"; and an x86 model that boots Linux and runs GCC, Python, the JVM, nginx and Doom.

**Warnings [repo]:** "Research preview. Not maintained and not accepting contributions." "Not security audited." "Please do not use either for production use cases." (`README.md`). Most of the standard library is proved *safe* but lacks *functional* contracts ("you can't prove anything that depends on what some iterators yield", `GUIDE.md`). AnTT's kernels are "only days old" (`antt/docs/overview.md`), and its elaborator was written by AI agents in December 2026. A December 2026 agent audit found, for programs without foreign code, "no verdict that is false of its MIR, and no miscompilation in a proved build's backend", but about 40 front-end bugs, ten in FFI support and a dozen more misleading-contract cases: "Every search has found something, so expect more" (`THREAT_MODEL_DETAILS.md`). The public release is covered in §11.


## 2. The architecture, end to end

```
 .rt / .rs source --(front end: TRUSTED, not proved correct)--> MIR (formal semantics in AnTT)
                                                                   |
           contracts (AnTT propositions) --> proof obligations over MIR ("goals")
                                                                   |
     borrow checker + proof generator (UNTRUSTED) --> proof terms --> AnTT kernel checks
                                                                   |
                verified backend (proves IsCompiledFrom) --> x86-64 Linux executable
                                                                   |
                        stated against: formal x86-64 + Linux 6.18 process model
```

**From source to MIR.** The front end parses, expands macros, resolves names, type-checks, borrow-checks (following Polonius) and lowers to MIR.

- "Because the surface language does not currently have defined semantics, the frontend's compilation of Rattle source to MIR is trusted." **[repo, `README.md`]**
- The front end is written in Rattle. It is "proven memory safe apart from its calls into AnTT, but we trust it to be correct". **[repo, `rattle/README.md`]**

**MIR has a formal semantics in AnTT** (`rattle/logic/semantics`): a function means a tree whose calls are open operations (Interaction Trees) and whose nondeterminism is a choice node (Choice Trees); memory follows MiniRust (abstract bytes, pointers with provenance); weak memory follows RustBelt Meets Relaxed Memory **[repo, `logic/README.md`, `RELATED_WORK.md`]**.

**Contracts become goals** **[repo, `compiler/proving/statements/README.md`, `derivation/README.md`]**. A contract is "any predicate on its run"; `requires`/`ensures` are sugar for a `partial` or `total` triple. An untrusted derivation step picks typing rules from the borrow checker's answer, and a generator turns them into named goals and a proof skeleton that AnTT checks, so "nothing here is trusted". The split of work: "Rules handle ownership, and authors handle values."

**The logic** is an Iris-style higher-order concurrent separation logic embedded in AnTT, drawing on RustBelt's lifetime logic, RefinedRust's ghost names for `&mut`, Nola's formula-storing borrows, leveled obligations for deadlock freedom (Leino, Müller and Smans) and termination measures (Jacobs et al.) **[repo, `logic/README.md`, `RELATED_WORK.md`]**.

**Verified backends.** Each backend proves `IsCompiledFrom` **[repo, `rattle/compiler/backend/refinement/README.md`]**:

> Every fair run of the executable corresponds to a fair run of its MIR, unless the process is killed. Each thread makes the same system calls (apart from the runtime's own for memory, threads, and waiting), requests and replies come in the same order, and both runs end the same way.

Because runs can be infinite, this preserves termination and deadlock freedom too. But "an overflow counts as terminating", and a stack overflow is allowed at any call, so an executable that overflows at once satisfies every contract; "only running it shows that it doesn't".

**The machine model** **[repo, `x86-model/README.md`]** is a formal x86 semantics (decoder, instructions, x86-TSO, paging, interrupts, VMs) plus a `UserMachine` model of a Linux process, in Lean and AnTT. The Lean version is executable, fuzzed against hardware and red-teamed by Claude. That the AnTT copy matches it is *assumed*; that either matches real silicon and kernels is "tested, not proved".

**What a verified build guarantees**, given the trusted base **[repo, `THREAT_MODEL.md`]**: no undefined behaviour "for any input and any thread schedule"; `main`'s contract holds; and the program terminates if `main` is total, no thread starves and Linux answers. *Not* claimed: time, memory use, side channels, what ends up on disk (IO contracts describe syscalls, not files), freedom from leaks, or secrecy of old bytes.

**Bootstrapping** **[repo, `rattle/README.md`, `rattle/bootstrap/README.md`, `bootstrap/BACKEND.md`]**:

Cargo builds AnTT (Rust); AnTT *runs* a small Rattle compiler written in AnTT, whose simple backend is proved against the same `IsCompiledFrom` theorem; that compiler builds the real one, which rebuilds itself until two O3 builds match byte for byte. The final `rattle` binary is *not* verified (it links AnTT and musl and is built without checking proofs), but the backend's proofs can be rechecked with AnTT alone. When this was written, a local bootstrap had reached stage 2 without yet producing a `rattle` binary (observed with `ls`).

## 3. The trusted computing base

This is the most carefully written part of the repository. The table condenses `rattle/docs/THREAT_MODEL.md` and `THREAT_MODEL_DETAILS.md` **[repo]**:

| Trusted | Notes |
|---|---|
| **AnTT's kernel, elaborator and cache** | **Kernels.** The main kernel is about 17,000 lines. A second, slow kernel was verified through Aeneas into Lean; the theorem says it accepts no axiom-free proof of ⊥, and that proof is *unpublished*.<br>**Elaborator** (about 410,000 lines). It decides *which statement* gets proved.<br>**Cache.** AnTT calls it "its weakest part": over half of AnTT's known false acceptances came through stale caches.<br>Sources: `antt/README.md`, `antt/docs/overview.md`. |
| **The front end** | Source to MIR is unproved, and it "silently miscompiles some programs". A miscompiled program still verifies, because the proof is about the MIR the front end produced. |
| **The definitions** | MIR's semantics, the program logic, the statements of the theorems, and the standard library's contracts. Those contracts are what rule out use-after-free and double free. |
| **The machine model** | Assumes an x86-64-v3 processor and a kernel that behaves "as Linux 6.18 intends", with no processor or kernel bugs. Also assumes: no debugger attached, no writes to `/proc/self/mem`, file descriptors 0 to 2 open at startup, and only certain signals. |
| **The driver, the `rattle` binary, the bootstrap, Bazel and SHA-256** | A hostile Bazel module "can make any claim pass". |
| **Foreign-function contracts** | Each one is an **axiom**, and "one false axiom voids every guarantee, including memory safety". Programs with FFI are verified only down to MIR, so the linker, libc and the rest of the image are trusted too. |
| **Classical axioms, if a crate opts in** | AnTT's consistency with excluded middle and choice is "expected", not proved. The usual cubical model *refutes* excluded middle. |

**Not trusted** **[repo, `THREAT_MODEL_DETAILS.md`, "The adversary"]**: the borrow checker, proof generator, tactics, and the proof author, whom the threat model names as the adversary ("may be wrong, lazy or looking for a shortcut"). Proofs cannot contain holes or declare axioms, and specs cannot import from `proofs/`. **[inference]** For agent-written proofs this is the right model: nobody needs to read the proofs.

**You do have to read the contracts** **[repo, "Contracts that mislead"]**. The threat model lists many ways a contract can say less than it seems to, all accepted without warning. Some examples:

In a clause, `Some LIMIT` *binds a new variable* and matches any `Some` (so do `Some 1u8` and `Some 'a'`); `--` starts a comment; natural-number `-` stops at 0 and division by 0 gives 0. The recommended defence: write the claim you need in AnTT yourself, and prove by `refl` that the program's `main-guarantee` equals it.

**[inference]** The trusted base is unusually honest and unusually lopsided. At the back, Rattle trusts far less than Verus or Dafny (no SMT solver, no unverified codegen, no LLVM). At the front, it trusts more than seL4 or CakeML (an unproved front end with known miscompilations; a days-old kernel and elaborator). CakeML, bootstrapped inside its logic so that the compiler *binary* is verified, is the precedent for closing the gap; a surface semantics and a verified front end are the obvious next milestones.

## 4. The language, for a Rust programmer

### Contracts and marks

This example is from `README.md`:

```rattle
#[total]
pub fn at(&self, index: usize) -> &T
    requires { index < length self.now }
    ensures  { specs.IsAt self.now index result.now }
{
    unsafe { &*self.buffer.as_ptr().add(index) }
}
```

No bounds check: each caller *proves* `index < length`. The clause text is an AnTT proposition and never runs. Clauses see mathematical values (a `u8` is a natural number, a `Vec` a list); `x.now` is what a `&` points to, and `x.old`/`x.new` are a `&mut`'s value before the call and when the borrow ends **[repo, `GUIDE.md`]**.

| Mark | Meaning **[repo, `GUIDE.md`]** |
|---|---|
| none | No undefined behaviour; no IO except through arguments or a static; may panic or diverge. |
| `#[never_panics]` | Doesn't panic. |
| `#[total]` | Doesn't panic and terminates (if no thread is starved). Since syscalls can block, it does **no IO**. |
| `#[unconfined]` | May exit and do any IO, as `println!` needs. |

A finer `spec { … limited_to … }` form bans panics, syscalls, spawns, waits and mapping individually (`statements/README.md`). **[inference]** A capability-style effect discipline with a separate mechanism per effect; the README asks whether to "unify these with an effect system".

### Operators, linearity, ghost state

- **Operators are obligations** (`GUIDE.md`): you prove `a + b` doesn't overflow, `a[i]` is in bounds, `n as u8` fits, and float arithmetic gives no NaN. `wrapping_add` and `MaybeNan<f64>` opt out.
- **Types are linear by default**: a value must be consumed exactly once. `#[derive(Drop)]` makes a type affine (Rust's behaviour) and `Copy` duplicable; type parameters are linear too, so dropping a `T` needs `T: Drop`. Linearity "doesn't rule out leaks" (statics, `Rc` cycles). **[inference]** Closer to Linear Haskell than to Rust, and what lets the type checker reject a forgotten cleanup on an error path.
- **Ghost fields and models** (example from `GUIDE.md`):

```rattle
#[derive(Drop)]
pub struct Even {
    n: u8,
    ghost even: { n % 2 ≡ 0 },
}
impl Model for Even {
    ghost Value = { ℕ };
    ghost Even  = { λ n. n };
}
```

Code that builds or changes an `Even` proves the invariant; code holding one assumes it; contracts see it as a natural number. **[inference]** A Σ-type with its proof erased, i.e. a subset type behind private fields: the main way dependent types reach program values.

### Proofs, axioms, IO, concurrency, unsafe

- **Proofs are records of goals.** The compiler generates a record type with one field per goal; "proving a function is like filling in a struct" (`GUIDE.md`). Tactics (`rw`, `simp`, `omega`, `grind`) are terms, with "no mutable goal state" unlike Lean (`antt/README.md`). A crate may set a default tactic; loop invariants and termination measures go in `proofs/Invariants.antt`.

```antt
pub max {𝓁} : needs.max-needs {𝓁}
max = record { returns = λ known. elim known.if-x-y.branch
                 [ inl way ↦ grind_qf | inr way ↦ grind_qf ] }
```

- **Axioms.** None by default. A crate may opt into excluded middle and choice in Bazel; dependents must list them too; the verdict prints them. The logic, library and compiler use none.
- **IO claims.** `requires io`/`ensures io`/`always io` clauses describe a log of system calls; crates declare the calls they make, checked at link (`library/core/README.md`, `logic/README.md`). The repo calls these "a placeholder for a design that is still to come".
- **Concurrency.** A plain `Mutex` needs no proof but may deadlock. `Mutex<T, Leveled>` gives locks numeric levels; you prove descending acquisition and release of every guard, and `join` counts as a lock. Deadlock freedom is proved only for a `#[total]` `main`, which can do no IO (`GUIDE.md`, `library/std/README.md`). **[inference]** So an IO-performing server gets no whole-program deadlock theorem today.
- **`unsafe`** is not an escape hatch: it marks code proved by hand in separation logic, stepping through MIR with assertions like `points c q p v` and `raw_bytes p n` (`docs/BY_HAND.md`). Inline assembly lives in a verified `asm fn`.
- **The Rust dialect** (`#![dialect(Rust)]` or `.rs`) gives Rust's runtime-checked behaviour (overflow panics, NaN allowed, everything droppable), and Rattle proves memory safety "often without manual proof effort". It is desugaring in the trusted front end (`tests/dialect/README.md`), and it is the on-ramp from ordinary Rust.


### What is missing

From `GUIDE.md` and `docs/MACROS.md`: procedural macros, build scripts, a package manager, `static mut`, `union`, `asm!`, process spawning (`Command`), verified FFI ("no theorem covers the resulting executable"), complete proof generation, debug line tables and unwinding (a panic aborts with `SIGILL`). Macros can write contracts only under tight restrictions. In the standard library **[code, `library/std/src/{task.rt,net/,os/linux.rt}`]** I found `epoll` wrappers, TCP and UDP sockets, a DNS resolver and the executor/waker *interface*, but no general-purpose async executor, HTTP or TLS.

## 5. The type theory

### AnTT itself

**[repo, `antt/README.md`, `antt/docs/primer.md` §1, `antt/docs/overview.md`]** AnTT implements *predicative Cartesian cubical type theory* (Angiuli et al.) with indexed higher inductive types (Cavallo and Harper). Equality is a path type over an interval, and univalence and function extensionality compute. There is no `Prop`, K or UIP; recursion is structural; definitions are opaque by default ("controlled unfolding", Gratzer et al.). Unlike Cubical Agda it has a separate small kernel that rechecks every term. It was built for "large-scale verification projects consisting primarily of agent-authored code", so it prefers predictable inference to clever inference.

**[inference] Why cubical?** Probably because extensionality and quotients (the README's example is an unordered `Bag` as a higher inductive type) come free and *compute*, which makes specs over sets, maps and equivalence classes pleasant while proofs stay kernel-checkable terms with no funext axiom. The cost: Agda, Lean and Rocq users must unlearn `Prop`, matching on `rfl` and tactic scripts.

### Where the dependent types live

Rattle's program types are Rust's. Apart from const generics, there are no value-indexed types that exist at run time. Dependency appears in three places:

1. **Contracts.** `requires` and `ensures` are AnTT propositions about the arguments' models. Through `spec`, a function's whole contract is a predicate on its run, which is a choice tree.
2. **Ghost fields and ghost parameters.** They give subset types and indexed families at the level of specs, and they are erased at run time.
3. **Proofs.** Proofs are ordinary AnTT terms, by propositions-as-types.

So Rattle is a **Hoare logic whose assertion language is a full dependent type theory**. It is *not* a dependently typed programming language in the sense of Agda, Idris or Lean, where `Vec A n` is a runtime type and the program *is* the proof.

### Comparison

| | Program types | Specification language | How proofs are found and checked | Reaches machine code? |
|---|---|---|---|---|
| **Rattle** | Rust, with linear types by default | AnTT: full dependent types, cubical | Generated skeletons, tactics, and AI or hand-written proofs; **terms checked by a kernel** | Yes: a verified backend down to the x86-64 model (front end trusted) |
| **Agda / Lean 4** | Dependent | Same language as programs | Proof terms (Lean's tactics produce terms; small kernel; external checkers) | Lean compiles through C; the compiler is not verified |
| **Liquid Haskell** | Haskell plus refinements `{v:T \| p}` | A decidable fragment, plus reflection and Proof by Logical Evaluation | **SMT (Z3)**, with liquid inference | No: GHC is trusted |
| **Dafny** | Imperative and functional, Hoare-style | First-order logic plus ghost code | **SMT, through Boogie** | No: it compiles to C#, Java, JS, Go and Python with trusted compilers |
| **Verus** | Rust | Rust-like spec functions; linear ghost state (`tracked`) | **SMT (Z3)** | No: rustc and LLVM are trusted |
| **RefinedRust** | Rust | Refinement types in Iris and Coq | Automation whose output Coq's kernel checks (**foundational**) | No |
| **F\*** | Dependent types with effects | Same language | **SMT plus tactics**; Low\* extracts to C | Through a C compiler |
| **Ur/Web** | Type-level records, rows and type-level functions | The type system itself | Type inference plus disjointness constraints | Compiles to native code and JS; the compiler is trusted |
| **Bend 2** | Dependent and *affine* (BendTT) | Same language: `law`s and `def`s | Explicit proofs with no tactics or search; a Lean-formalized kernel | Compiles to C, CUDA/Metal and JS; the parser and the translation are not proved |
| **CompCert / CakeML** | C / ML | Coq / HOL4 | Interactive proofs | Yes. CakeML is bootstrapped, so its compiler binary is verified |

**[inference] The fair comparison, in one or two lines each:**

- **Liquid Haskell.** Its logic is restricted so SMT can decide it and inference can find invariants. Rattle trades that automation for expressiveness (higher-order specs, real analysis) and an SMT-free trusted base, and hopes models and tactics close the gap.
- **Dafny and Verus.** Same surface (contracts, ghost state, invariants, measures), opposite engine. SMT is fast when it works and opaque when it doesn't (timeouts, triggers, solver upgrades). Rattle's proofs are explicit, stable and verbose. Verus's linearity is in ghost state; Rattle's is in the executable language.
- **Agda and Lean.** There the type carries the evidence ("sorted"). Rattle proves postconditions about ordinary imperative code: easier for systems code, worse for correct-by-construction API design (a route table's type cannot compute its handlers' signatures).
- **Ur/Web.** Its power is type-level computation over records in program types, so one generic function covers any schema. Rattle has none of that and no proc macros, so schema-generic code works on runtime values, with guarantees moved into contracts (§8).
- **Bend 2.** Both are pitched at checking AI-written code ("a fast language that blocks AI mistakes via proof"). Bend 2 puts dependent, affine types in the program language, has no tactics or proof search, trusts its codegen to C, GPU and JS, and already targets JavaScript. Rattle keeps Rust's types and proves its backend to an x86 model. I found no primary source for a "Bend 3".

## 6. "The AI writes the proofs"

The repository states this premise outright:

- Rattle's design "is intended to scale to large codebases and with increasing model intelligence, where smarter models can assist with mechanizing the proofs" (`README.md`).
- AnTT is "designed for large-scale verification projects consisting primarily of agent-authored code" (`antt/README.md`).

It ships two Agent Skills (`skills/rattle/SKILL.md`, `skills/antt`) that teach a loop: write the contract, run `bazel run //PKG:NAME.dev`, read the open goals, add invariants and then lemmas. They say to "expect twenty runs or more" and never to "get a pass by weakening a contract … or adding `proved = False`".

**Public evidence that models can do this work [web]:**

- **AlphaProof** solved three of the five non-geometry problems at IMO 2024 in Lean, at very large inference cost (Nature, 2025).
- **AutoVerus** reports that LLM agents produce Verus proofs for over 90% of its benchmark.
- **Neural synthesis for F\***: fine-tuned small models perform comparably to GPT-4 at writing F\* proofs.
- All three point the same way, but none is evidence about Rattle itself.

**[inference] What this changes economically:**

- **Proof cost moves from people to compute.** seL4- and CompCert-style verification cost person-years of proof engineering. With models writing proofs, the marginal cost is inference plus build time, and the scarce human work becomes *reviewing specifications*.
- **The threat model fits.** The adversary is the proof author, so a careless or reward-hacking agent cannot pass a false contract without a hole in the trusted base. That is the reason to prefer kernel-checked terms over an agent's "the tests pass".
- **Specifications become the bottleneck and the attack surface.** The list of misleading contracts is long, the elaborator "decides what a statement means", red-teaming kept finding statements that said less than their source, and contract legibility is an open question.
- **SMT versus terms.** With a model in the loop, SMT's main advantage (automation) matters less, while its drawbacks (solver in the trusted base, unstable proofs) remain. AnTT bets on that trade.

## 7. What Rattle could offer web programming

**[inference]** This section is analysis. Where it cites something, the source is given.

1. **Injection unrepresentable *and* proven.** Ur/Web and Elm already offer an `Html` type with no raw-string constructor. Rattle adds a ghost invariant such as `ghost markup: { specs.IsMarkup bytes }` **[code, the experiment's `core/src/lib.rt`]**, so every constructor must *prove* it keeps well-formed markup, plus a contract on the escaper itself ("appends exactly `escape_text s`", with a lemma that the result has no `<`). The same pattern covers SQL, headers and redirects.
2. **Tenant isolation as a contract.** A handler's `ensures` can say every returned row has `row.tenant ≡ ctx.tenant`; a repository function's `requires` can demand proof of membership. The catch: through FFI the contract describes a *model* of the query, and the database's behaviour is an axiom.
3. **Total parsers.** `#[total]` plus operator obligations give no panics, no overflow, no out-of-bounds and guaranteed termination, with limits written into the spec. Stack overflow cannot be ruled out by contract, so parsers should be iterative by construction.
4. **Linear resources on error paths.** If a parser frame, transaction or file handle is linear, every `?` and early `return` must consume it, enforced by the type checker rather than a proof.
5. **Client/server agreement.** A contract can state that one value, evaluated on the server and compiled to JS, gives the same model and HTML at every step. Proving the JS side is the hard part: the repository has no JavaScript semantics.
6. **Reads separated from writes.** `fn(&Cx, &S)` versus `fn(&Cx, &mut S)` makes "a GET cannot mutate state" a type-level fact; IO clauses could strengthen it to "makes no write syscalls".

**The gaps today:** no package ecosystem (Bazel monorepo only); no TLS or crypto, so TLS ends in another process or in C as an axiom; no async runtime (the experiment's server used a thread per connection); no browser or wasm target (JavaScript appears in the README only as an adoption question [web]); SQLite, libpq or OpenSSL calls are all axioms; no `persistent`-style quasiquoted entities, derive-heavy serialization or Ur/Web-style record-generic forms, for lack of macros and type-level computation; deadlock freedom only for an IO-free `main`, and no liveness or timing proofs; hours-long bootstraps (the 100 ms incremental target is a goal I did not measure).

### The client side: Elm, PureScript, GHCJS

| | Elm | PureScript | GHCJS / GHC's JS backend | Rattle, as tried in the experiment |
|---|---|---|---|---|
| **Model** | The Elm Architecture: model, update, view, effects as data | Strict, with row-polymorphic records and effects | The full Haskell runtime in JS | Elm-like islands written as *data*, evaluated on the server and printed to JS |
| **Safety** | "No runtime exceptions in practice"; JS reached only through ports | Types, but `foreign import` declarations are trusted | Haskell's types; FFI unchecked; the GHC 9.6 backend was a "technology preview" | A typed builder plus a checker; agreement stated in AnTT but unproved, backed by differential tests |
| **Bundle size** | Small | Small and readable | Large, because it carries the runtime | A 13 KB runtime, plus about 1 to 2.5 KB per island |

**[inference] The realistic near-term story for the browser.**

- It is not "Rattle compiles to JS".
- It is Rattle *code that emits JS*, verified to emit only a constrained, escaped, well-typed subset. Agreement with the server would be proved, or at least tested differentially.
- That is closer to Elm's small trusted kernel than to GHCJS's whole-runtime approach.
- Dafny is the established precedent for verified code compiled to JS. Bend 2 is the newest, and it trusts its JS code generation.

## 8. An early experiment: a web stack drafted in Rattle

An early local experiment drafted a server-side web framework and a persistence library in Rattle.

**The key honest fact:** at the time of writing, Rattle had compiled none of this code, because the bootstrap takes hours and had not finished.

It was checked in two other ways:

- A script stripped the contracts, compiled the code as Rust, and ran self-checks.
- AnTT checked some theorems at the level of specs, standalone.

No contract on Rattle code has been proved. The experiment shows *design shape*, not verified results.

### HTML, and reads split from writes

`pub struct Html { bytes: Vec<u8>, ghost markup: { specs.IsMarkup bytes } }`. The only raw constructor, `dangerous_raw_html`, `requires { specs.IsMarkup bytes }`. Tag and attribute names come from fixed enums without inline scripts, `<style>` or `on*`/`style` attributes, and the CSP is `script-src 'self'`. `page` handlers take `fn(&Cx, &S)`; only `post` handlers get `&mut S`.

### A JSON decoder with linear stack frames

**The motivating bug.** CVE-2026-143945 is a use-after-free in V8's JSON parser [web: Node.js advisory]. On some deeply nested malformed inputs, the parser failed to unwind its state. It threw `SyntaxError`, but memory was left corrupted, so a `try/catch` did not help.

- Node.js rates it Critical, with remote code execution shown under specific conditions.
- It affected Node 26.x up to 26.15.0 and was fixed in 26.15.1.

**The design** **[code, `cascabel/json/src/lib.rt`]**:

- The decoder is a single loop over an explicit `Stack`.
- `Frame` and `Stack` are linear: they implement neither `Drop` nor `Copy`. So every exit must either `finish` the stack, which `requires { self.frames ≡ [] }`, or `unwind` it.
- Every error goes through `fail(stack, …)`, which takes the stack by value.
- Limits on depth and size are part of the `Accepts` spec.
- A file, `broken/early_return.rt`, holds three versions of the V8 pattern. Rustc accepts them, and Rattle *should* reject them. That rejection has not been observed, because no compiler was available.

The decoder's contract:

```rattle
pub fn decode(input: &[u8]) -> Result<Json, Error>
    ensures accepted { (v : JValue) → result ≡ Ok v → Accepts default_limits input.now v }
    ensures rejected { (e : types.Error) → result ≡ Err e
                       → (e.offset ≤ length input.now) × Rejects default_limits input.now }
```

**[inference]** Note which layer this bug lives in. Source-level type systems such as Elm's, PureScript's and TypeScript's cannot rule out memory-safety bugs in the C++ runtime underneath them. Only verification that extends into the runtime itself addresses that layer.

### The schema as a value

**[code, `cascabel-db/DESIGN.md`]** With no Template Haskell, the entity definition is an *ordinary value*, which generic code interprets into DDL with named `CHECK` constraints, parameterised queries, migrations, validation and form/JSON codecs. One `Check` expression type (comparisons, `IsNull`, `And`/`Or`/`Not`) is both evaluated in memory with SQL's three-valued logic and rendered into the table's `CHECK`; a drafted contract `check_eval c vs ≡ check_sem c vs` would tie both to one spec. SQLite's own `CHECK` semantics remain a tested axiom. No interface accepts SQL text, so injection is unrepresentable. The design document's own words: "Across FFI nothing is provable."

### Elm-style islands compiled to JavaScript

**[code, `cascabel/client/DESIGN.md`]** Widgets are checked *values* (fields, messages, `update`, a `view` token stream, subscriptions). The same value drives a total server-side evaluator for the first HTML and a compiler to straight-line JS over a 13 KB runtime with no `eval`. Server/browser agreement is stated in AnTT but the proofs are holes; the evidence is differential testing (server traces against compiled JS under Node and headless Chromium, and 2.8 million operator results). Integers are limited to ±(2^53 − 1) with saturating arithmetic so `i64` and JS doubles agree.

### [inference] Lessons

1. Linear types, and private fields with ghost invariants, map naturally onto the web's "make bad states unrepresentable" ideas. Many of the guarantees hold even in unproved builds.
2. The lack of metaprogramming pushes design toward interpreting values. Interpreted values are arguably easier to *prove* things about than macro-generated code, but they are less ergonomic.
3. Everything at the edges is an axiom or a test: SQLite, the browser and the network stack.

## 9. A sober assessment

**[inference]**

**Today** Rattle is a research artifact; its README says not to deploy it. It is good for learning, for prototyping small verified cores, and for studying trusted-base discipline.

**Where it could matter first for web teams:** small, high-value, mostly pure components (request parsers, JSON and form decoders, HTML and SQL builders, authorization predicates, money arithmetic, "may this user see this tenant's row"), whose specs are short relative to their risk; or a verified component run as a *separate process* behind a pipe or socket, which matches the shape of Rattle's one-process theorem.

**Before broader use:** a verified or at least stable front end; a matured kernel and elaborator with the Lean proof published; an IO and effects design; a package story; an answer for TLS; an async runtime with liveness claims; more targets (wasm being the natural route to the browser, though nothing targets it).

**The key long-run question** is whether reviewing specifications, rather than writing proofs, becomes cheap enough. If models write the proofs and people only read contracts, the list of contracts that mislead is the real usability problem.

## 10. Open questions and what to watch

From the README's open questions: unifying panics, IO and divergence into one effect system; legible contracts and a "pit of success" for formal methods; ruling out stack and heap overflow, and proving liveness and constant time; composing theorems across FFI and adopting Rattle inside existing Rust, JavaScript, JVM or .NET code; more targets and distributed-system theorems. **[inference]** Also watch whether the Lean proof of the slow kernel is published, whether outsiders run the recheck path (`antt-core`, `bootstrap/recheck`), and whether a wasm or JS target appears, which decides whether Rattle can be full-stack or only a server and core language.

## 11. What is public about Rattle

**[web]** The research agent checked these sources on 2026-12-18:

- **The repository is public.** It is at `github.com/anthropics/rattle`, published 17 December 2026 as a single "Initial release" commit under Apache-2.0. When fetched, it had about 3,000 stars. Its README matches the local copy.
- **Press coverage.** Several secondary write-ups appeared (OfficeChai, MLQ.ai, AI Weekly). They are consistent with the README and add nothing beyond it.
- **What was not found.** No Anthropic blog post, paper or Hacker News thread about Rattle. Searches for "AnTT" turned up nothing outside the repository.
- **A different project.** A separate report described Anthropic work in which Claude writes proofs checked by Rocq. Its connection to Rattle is not established.
- **Independent analysis.** None of the repository's soundness or performance claims has been checked independently in public. These include the 1.5x zlib speed, the Mathlib and GRH translations, and the O3 backend being competitive with LLVM.

## Sources

### Local (read-only; Rattle commit `3237c1496`)

- `$RATTLE_CHECKOUT/../README.md`; `$RATTLE_CHECKOUT/README.md`
- `$RATTLE_CHECKOUT/docs/GUIDE.md`, `REFERENCE.md` (headings only), `THREAT_MODEL.md`, `THREAT_MODEL_DETAILS.md`, `BY_HAND.md`, `MACROS.md`
- `$RATTLE_CHECKOUT/RELATED_WORK.md`
- `$RATTLE_CHECKOUT/tests/dialect/README.md`
- `$RATTLE_CHECKOUT/library/core/README.md`, `library/std/README.md`; `library/std/src/task.rt`, `library/std/src/net/`, `library/std/src/os/linux.rt`
- `$RATTLE_CHECKOUT/compiler/proving/statements/README.md`, `derivation/README.md`, `proof-terms/README.md` (headings)
- `$RATTLE_CHECKOUT/compiler/backend/abi/ffi/README.md`, `compiler/backend/refinement/README.md`
- `$RATTLE_CHECKOUT/bootstrap/README.md`, `bootstrap/BACKEND.md`
- `$RATTLE_CHECKOUT/logic/README.md`
- `$RATTLE_CHECKOUT/../antt/README.md`, `antt/docs/primer.md`, `antt/docs/overview.md`
- `$RATTLE_CHECKOUT/../x86-model/README.md`
- `$RATTLE_CHECKOUT/examples/exprc/README.md`, `examples/zlib/README.md`, `examples/ray_tracer/README.md`
- `$RATTLE_CHECKOUT/../skills/rattle/SKILL.md`
- Early experiment: `$CASCABEL_ROOT/README.md`, `cascabel/client/DESIGN.md`, `cascabel/json/src/lib.rt`, `cascabel/core/src/lib.rt`; `$CASCABEL_ROOT/README.md`, `cascabel-db/DESIGN.md`

### Web

Each URL is marked **(F)** if it was fetched or searched during this research, or **(K)** if it is a canonical address that was *not* re-fetched and should be checked before publishing.

**Rattle and its coverage**

- Rattle repository: https://github.com/anthropics/rattle (F)
- OfficeChai: https://officechai.com/ai/anthropic-releases-rattle-a-rust-like-language-built-to-prove-ai-written-code-is-correct/ (F)
- MLQ.ai: https://mlq.ai/news/anthropic-open-sources-rattle-a-rust-like-language-for-verified-code/ (F)
- AI Weekly: https://aiweekly.co/alerts/anthropic-opens-rattle-a-rust-like-dependently-typed-language-with-verified-x86 (F)
- The Decoder, on the separate Rocq-based work: https://the-decoder.com/anthropics-claude-now-writes-code-and-proves-it-safe-automatically/ (F)

**The V8 JSON.parse vulnerability**

- Node.js advisory: https://nodejs.org/en/blog/vulnerability/december-2026-json-parse-vulnerability (F)
- CVE-2026-143945 entry: https://app.opencve.io/cve/CVE-2026-143945 (F)

**Ur/Web**

- POPL 2015 paper: https://adam.chlipala.net/papers/UrWebPOPL15/ (F)
- CACM 2016 article: https://cacm.acm.org/magazines/2016/8/205041-ur-web/fulltext (F)
- PLDI 2010 paper: http://adam.chlipala.net/papers/UrPLDI10/ (K)
- Project page: http://www.impredicative.com/ur/ (K; unreachable when tried)

**Liquid Haskell**

- Liquid Types, PLDI 2008: https://goto.ucsd.edu/~rjhala/liquid/liquid_types.pdf (K)
- Refinement reflection and Proof by Logical Evaluation: https://arxiv.org/abs/1711.03842 (F)
- Package documentation: https://hackage.haskell.org/package/liquidhaskell-0.8.6.0 (F)

**Bend**

- Bend 1: https://github.com/HigherOrderCO/Bend (F)
- Bend 2: https://github.com/bendlang/bend and https://bend-lang.com/ (F)
- No primary source was found for a "Bend 3".

**persistent and esqueleto**

- persistent: https://www.yesodweb.com/book/persistent (K)
- esqueleto: https://hackage.haskell.org/package/esqueleto (K)

**Elm and PureScript**

- Elm: https://elm-lang.org and https://guide.elm-lang.org/interop/ (K)
- PureScript FFI: https://github.com/purescript/documentation/blob/master/guides/FFI.md (K)

**GHC's JavaScript backend**

- GHC 9.6.1 release notes: https://downloads.haskell.org/ghc/9.6.1/docs/users_guide/9.6.1-notes.html (F)
- Announcement: https://discourse.haskell.org/t/javascript-backend-has-landed-in-ghc/5449 (F)

**Verification relatives**

- Verus: https://arxiv.org/abs/2303.05491 (F)
- RefinedRust: https://iris-project.org/pdfs/2024-pldi-refinedrust.pdf (F)
- RustBelt: https://plv.mpi-sws.org/rustbelt/popl18/ (K)
- Aeneas: https://arxiv.org/abs/2206.07185 (F)
- Creusot: https://github.com/creusot-rs/creusot (K)
- Prusti: https://www.pm.inf.ethz.ch/research/prusti.html (K)
- F\*: https://fstar-lang.org (K)
- HACL\*: https://github.com/hacl-star/hacl-star (K)
- Dafny: https://dafny.org (K)
- CompCert: https://compcert.org (K)
- CakeML: https://cakeml.org (K)
- seL4: https://sel4.systems/Verification/ (K)

**Theory background**

- Martin-Löf, *Intuitionistic Type Theory*: https://archive-pml.github.io/martin-lof/pdfs/Bibliopolis-Book-retypeset-1984.pdf (K)
- Cartesian cubical type theory (Angiuli et al.): https://www.cs.cmu.edu/~cangiuli/papers/abcfhl.pdf (K)
- Wadler, "Propositions as Types": https://homepages.inf.ed.ac.uk/wadler/papers/propositions-as-types/propositions-as-types.pdf (K)
- Agda: https://agda.readthedocs.io (K)
- Lean 4 paper: https://lean-lang.org/papers/lean4.pdf (K)
- Lean4Lean, an external checker: https://arxiv.org/abs/2403.14064 (F)
- Reynolds, separation logic: https://www.cs.cmu.edu/~jcr/seplogic.pdf (K)
- Iris: https://iris-project.org (K)
- Wadler, "Linear types can change the world!": https://homepages.inf.ed.ac.uk/wadler/papers/linear/linear.ps (K)
- Linear Haskell: https://arxiv.org/abs/1710.09756 (K)
- Freeman and Pfenning, refinement types for ML: https://www.cs.cmu.edu/~fp/papers/pldi91.pdf (K)
- Turner, "Total Functional Programming": https://www.jucs.org/jucs_10_7/total_functional_programming (K)

**AI and proofs**

- AlphaProof, Nature: https://www.nature.com/articles/s41586-025-09833-y (F)
- AutoVerus: https://arxiv.org/abs/2409.13082 (F)
- Neural synthesis for F\*: https://arxiv.org/abs/2405.01787 (F)
- DeepSeek-Prover-V2: https://arxiv.org/abs/2504.21801 (K)
- Lean Copilot: https://arxiv.org/abs/2404.12534 (K)
