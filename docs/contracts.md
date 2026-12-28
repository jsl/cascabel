# Writing contracts

How a contract is created, reviewed and used as the gate for generated code.
The summary is in the [README](../README.md#writing-contracts-so-code-can-be-regenerated).

## Two kinds of contract, two kinds of review

**Framework contracts** are written once, inside Cascabel, and proved there.
`escape_text` is one. An application author never reviews these; they trust
the verified build, the same way they trust a compiler. They are in each
crate's `src/` and `specs/`, with the current state in its `PROOF-STATUS.md`:
[core](../core/PROOF-STATUS.md), [json](../json/PROOF-STATUS.md),
[db/schema](../db/schema/PROOF-STATUS.md).

**Application contracts** are what a person reviews for their own app. For
most web apps these are not `ensures` clauses at all. They are declarations:

| What you review | What it states |
|---|---|
| The schema | Every entity, field, bound and rule, such as "title is 1 to 80 characters" or "end is after start" |
| The routes | Every URL the app answers, and which ones can change state |
| The procedures | Every operation a client can call, with its argument and result types, and whether it reads or writes |
| The channels | What the server pushes, and who is allowed to listen |

A declaration is a contract in the sense that matters: it is short, it is the
reviewed source of truth, and the framework derives the table, validation,
forms, links, codecs and handlers' types from it. The framework's own
contracts are what make a declaration mean what it says.

Hand-written `requires` and `ensures` come in only for **domain logic** the
declarations cannot express: how hours are rounded, how an invoice total is
computed, who may approve what. Those are few, and they are the ones worth a
person's time.

**The gap today.** A declaration is only as strong as the framework theorems
behind it. `core` is proved. The server, `db/runtime` and the SQLite shell are
proved memory safe only (SQLite given the contracts of its foreign functions), so
their behaviour is tested ([guarantees](guarantees.md)). The PostgreSQL shell has no
verified build ([status](../db/postgres/PROOF-STATUS.md)), and the JavaScript compiler
is not proved; both are tested. For now "the schema says so" rests partly on tests.

## Where contracts live

Rattle already separates the parts. In each crate:

- `src/`: code with `requires`, `ensures`, ghost invariants and `#[total]`.
- `specs/`: the specifications those clauses refer to, in AnTT.
- `proofs/`: proofs. Nobody needs to read these; the checker does.
- `BUILD.bazel`: lists any axioms and any module marked unproved. An empty
  list means nothing is taken on trust.
- `PROOF-STATUS.md`: each contract as proved or open, with the command to
  re-check it.

To know what a crate promises, read the clauses, `specs/` and the build file.

## Building blocks

Most application code should not need new contracts. A guarantee is stated
once on an abstract type with a private constructor and a ghost invariant, and
applications compose those types: `Html`, `Href`, `HeaderValue`, typed routes,
`ValidRow`, procedures and channels. An authorisation rule is written the same
way: a type that can only be built by the check, whose invariant states what
was checked.

## Two speeds

- Iterating: an unproved build takes well under a second, and `bazel run
  //crate:name.dev` re-checks one function at a time.
- Accepting: a full verified build. Once the shared library cache is warm
  this takes seconds per crate.

In an unproved build contracts are not read at all. Only the verified build
is evidence.

## Checking that a contract is strong enough

- Break the body on purpose (swap an operator, drop a guard, return early).
  The verified build must refuse each mutant.
- Ask an agent to write a wrong body that still verifies.
- Check the contract is not vacuous: its `requires` must be satisfiable, and
  the spec should evaluate to the expected answers on worked examples.
- Watch for clauses that only restate bounds. A contract that says a parser
  "stays in bounds" does not say it parses correctly.

## Changing a contract

A contract change is a product decision and is reviewed as one, apart from
code changes. Strengthening is normal: when a caller's proof needs a fact,
the callee's `ensures` grows. For local workflows we recommend a check that
the new contract implies the old one, with any weakening approved explicitly.
The framework does not impose this.

## What proving has caught here

Each of these passed its tests and was found only by the verified build:

- A schema rule evaluated a missing column differently from its specification.
- A real-number equality contract that was false as written.
- A private constructor that could build `Html` without evidence it was markup.
- A JSON helper whose postcondition was false for an empty word past the end
  of input.
