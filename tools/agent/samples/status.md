| Folder | Crate | Source | Verdict | Proved | Open | Tested | Axioms | Unproved modules | Problems |
|---|---|---|---|---|---|---|---|---|---|
| `authz` | cascabel_authz | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `client/expr` | client_expr | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `client/js` | client_js | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `client/runtime` | client_runtime | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `client/shim` | client_shim | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `client/wasm` | client_wasm | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `client/wasm_spec` | wasm_spec | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `config` | cascabel_config | none | ? | ? | ? | ? | ? | ? | no status.json or PROOF-STATUS.md; no BUILD.bazel: nothing in this folder is proved |
| `core` | cascabel_core | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `db/query` | db_query | PROOF-STATUS.md | ? | ? | ? | ? | none | backend, store, selfcheck | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `db/runtime` | db_runtime | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `db/schema` | db_schema | PROOF-STATUS.md | ? | ? | ? | ? | none | selfcheck | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `db/sqlite` | db_sqlite | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `forms` | cascabel_forms | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `json` | cascabel_json | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |
| `scope` | cascabel_scope | none | ? | ? | ? | ? | ? | ? | no status.json or PROOF-STATUS.md; no BUILD.bazel: nothing in this folder is proved |
| `server` | cascabel | none | ? | ? | ? | ? | none | none | no status.json or PROOF-STATUS.md |
| `ws` | cascabel_ws | PROOF-STATUS.md | ? | ? | ? | ? | none | none | no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel) |

18 folders; 0 with status.json. A `?` is unknown, not zero. Only a verified build is evidence: run `tools/agent/check DIR --write-status` to refresh a row.
