# wasm_spec proof status

The full account is in [../wasm/PROOF-STATUS.md](../wasm/PROOF-STATUS.md). Re-check with
`../wasm/proof-checks/check-proofs.sh`.

- `proofs/Examples.antt`: `decode`, `valid` and `invoke` by `refl` on real modules (from the spec lane).
- `proofs/Codec.antt`: LEB128 u32/s32/s64 round trips and the codec for every instruction
  except block, loop and if. 25 declarations, checked with no hole.
- `proofs/Mono.antt`: `run_mono`, and `exec_mono` (Logic.antt's hole, statement copied word for
  word). 5 declarations, checked with no hole.
- Still holes in `specs/Logic.antt`: `exec_mono` (proved in Mono.antt, not moved in yet),
  `invoke_mono`, `triple_seq`, `triple_block`.

The semantics in `specs/` is a hand transcription of Wasm 1.0, and it is trusted. It has not
been checked against SpecTec or WasmCert.
