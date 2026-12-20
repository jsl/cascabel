# Contributing to Cascabel

**AI contributions are welcome.** Bring a problem you can demonstrate, a change
you can explain and evidence someone else can reproduce. A small failing
example is a useful contribution on its own.

## What to send

| Change | Where to start |
| --- | --- |
| A bug in an existing feature | Open a bug report with a minimal example, or send a focused fix with a regression test. |
| A stronger contract, a missing proof or a clearer test | Send a pull request. Explain the case the old guarantee missed. |
| A correction to docs or an example | Send the edit directly. Try the commands you changed. |
| A new public API, dependency, default, backend or breaking change | Send a pull request directly, or open an issue if you want early feedback. Show the calling code and what it would replace. |
| A provider integration or application-specific convention | Start with an optional package or example. Explain which shared capability, if any, belongs in the framework. |

Search existing issues before opening another one. Keep each pull request
about one decision. We may close speculative rewrites, bulk style changes,
duplicate reports or generated patches that nobody has checked. A large
change can still be easy to review when a clear contract and a small example
explain it.

## If you use an agent

Start with [AGENTS.md](AGENTS.md). For a Shed package, follow the
[package review checklist](tools/shed/AGENTS.md).

Use the tools that help you. Tell us which model and tool did substantial
work and what you checked yourself. If the agent opens an issue or pull request,
include that information in the description. Credit the model in a commit
co-author trailer when you know its identity. Leave unknown versions unknown.
The submitter should be able to answer review questions and follow up on fixes.

Keep private data, machine paths, credentials, prompts and session transcripts
out of the submission. Use synthetic data for examples.

## Show what changed

Start from current `main`. For a fix, show the smallest case that failed before
and succeeds now. For a visible change, attach a screenshot or a short recording
to the pull request. For a wire change, show a request and its expected response.

Run the narrowest checks that exercise the claim. For example, after following
[Building](docs/building.md), use these for a change to the core package.

```sh
tools/agent/check core --fast
VERIFY_STRICT=1 ./verify.sh //core:cascabel_core
```

The first command checks behaviour in an unproved build. The second requires a
verified target. For a proof change, explain what the theorem covers and give a
counterexample or a deliberately broken variant that the check should reject.
For changes across packages, run the relevant integration checks and the
[release gate](tools/evidence/README.md). State what passed, failed or was skipped.

## Protect the guarantee

Show changes to preconditions, postconditions, public types and proof
assumptions explicitly. A green build can hide a narrower promise. For
example, rejecting empty input in a new precondition removes the old obligation
to handle it. Explain who would have to change their code.

Do not make a failure disappear by weakening a contract, excluding a module,
adding an axiom or disabling a check. Propose necessary changes to the trust
boundary separately. Submit candidate lock and evidence diffs for human review
before adopting them. See [Contract tools](docs/contract-tools.md) and
[Guarantees](docs/guarantees.md).
