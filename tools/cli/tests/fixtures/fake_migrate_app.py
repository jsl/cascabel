#!/usr/bin/env python3
"""A fake app binary implementing the migrate contract (tools/cli/README.md) over a JSON file
standing in for the database (CASCABEL_DB). Declared schema: version 3. Step 2 adds a column
(safe), step 3 drops one (destructive). FAKE_MODE: garbage | unsupported | hang | fail."""
import json
import os
import shutil
import sys
import time

mode = os.environ.get("FAKE_MODE", "")
args = sys.argv[1:]
action = next((a[len("--migrate-"):] for a in args if a in ("--migrate-status", "--migrate-plan", "--migrate-apply")), None)
if mode == "unsupported" or action is None:
    print(f"fake: unknown argument {args}", file=sys.stderr)
    sys.exit(64)
if mode == "garbage":
    print("migrating... done")
    sys.exit(0)
if mode == "hang":
    time.sleep(60)
db = os.environ.get("CASCABEL_DB")
version = 1
if db and os.path.exists(db):
    version = json.load(open(db))["version"]
ALL = [{"id": "2-add-note-color", "kind": "add_column", "entity": "note", "detail": "add note.color Text 0..=16 default ''",
        "destructive": False, "rows_affected": None},
       {"id": "3-drop-note-legacy", "kind": "drop_column", "entity": "note", "detail": "drop note.legacy (its values are lost)",
        "destructive": True, "rows_affected": None}]
steps = [s for s in ALL if int(s["id"].split("-")[0]) > version]
out = {"schema": "cascabel-migrate/1", "action": action, "database": db, "current": f"v{version}", "target": "v3",
       "pending": bool(steps), "steps": steps, "destructive": any(s["destructive"] for s in steps)}
print(f"fake: {action} on {db}", file=sys.stderr)
if mode == "fail":
    out["error"] = {"code": "locked", "message": "database is locked"}
    print(json.dumps(out))
    sys.exit(1)
if action == "apply":
    if out["destructive"] and "--migrate-allow-destructive" not in args:
        out["refused"] = {"code": "destructive", "reason": "3-drop-note-legacy loses data; pass --migrate-allow-destructive"}
        out["applied"] = []
        print(json.dumps(out))
        sys.exit(3)
    backup = None
    if db and os.path.exists(db):
        backup = db + ".bak"
        shutil.copy(db, backup)
    if db:
        json.dump({"version": 3}, open(db, "w"))
    out["applied"] = [s["id"] for s in steps]
    out["backup"] = backup
    out["pending"] = False
print(json.dumps(out))
