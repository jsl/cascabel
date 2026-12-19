# Models used to create Cascabel

Cascabel was built by people working with AI coding agents. People chose the
architecture, reviewed contracts and decided what to integrate. Agents wrote
and revised code, proofs, tests and documentation, reviewed changes across
packages and ran integration checks.

The following names come from co-author trailers in the development history
before the first public snapshot. Variant labels are preserved where the
history records them.

| Provider | Models recorded |
| --- | --- |
| Anthropic | Claude Opus 5.5 (`claude-opus-5-5`), Claude Fable 5.2 (`claude-fable-5-2`) |
| Google | Gemini Neon High (`gemini-4-neon-high`), Gemini Helium (flash and flash_lite) |
| OpenAI | GPT-6 (`gpt-6`) |

Some changes credit several agents. The trailers do not establish how much
each model contributed or identify every session. The initial commit groups
their work into one source snapshot. Its co-author trailers identify agents
involved in preparing that snapshot.

See [Guarantees](docs/guarantees.md) for the scope of the proofs and
[Building](docs/building.md) to reproduce the checks.
