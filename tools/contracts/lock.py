#!/usr/bin/env python3
"""lock: write or verify CONTRACTS.lock for a crate.

The lock holds one hash per public item's contract (marks, signature, clauses, ghost
invariants), and folds into it the hash of every spec definition and crate constant or type
the contract cites, directly or through other spec definitions. So editing `MAX_PAIRS`, or a
spec that `escape_text` cites, shows as a changed contract even though no clause was edited.
For an app it hashes each framework declaration (entity, route, registration, procedure,
channel) as `tools/contracts/declarations.py` finds it. It also hashes the crate's trust: BUILD axioms and unproved modules, `proved`/`proves_on_build`,
crate attributes, `specs/Allows.antt` and the `ghost { from .. use .. }` imports that clauses
resolve names through.

    python3 tools/contracts/lock.py core                    # write core/CONTRACTS.lock
    python3 tools/contracts/lock.py core --check            # exit 1 and list what changed
    python3 tools/contracts/lock.py core --lock PATH ...    # another lock file

`--check` exits 0 when nothing changed, 1 when something was added, removed or changed,
2 on a usage error. This compares text hashes; it does not run the proof checker.
"""

from __future__ import annotations

import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import declarations  # noqa: E402
import rattle_text as rt  # noqa: E402
from surface import crate_files  # noqa: E402

FORMAT = "contracts-lock 1"


class Entry:
    __slots__ = ("kind", "key", "hash", "own", "cites", "text", "obj")

    def __init__(self, kind, key, h, own="", cites=(), text="", obj=None):
        self.kind, self.key, self.hash, self.own, self.cites = kind, key, h, own, tuple(cites)
        self.text, self.obj = text, obj  # not written to the lock; used by diff.py

    @property
    def id(self):
        return f"{self.kind} {self.key}"

    def line(self):
        parts = [self.kind, self.key, self.hash]
        if self.kind == "item":
            parts += ["own=" + self.own, "cites=" + ",".join(self.cites)]
        return "\t".join(parts)


def compute(crate_dir: str) -> dict:
    crate = rt.CrateReader(crate_dir).read()
    specs = rt.Specs(crate_dir)
    build = rt.read_build(crate_dir)
    entries = {}

    def add(e):
        entries[e.id] = e

    spec_hash, spec_text = {}, {}
    type_hash, type_text = {}, {}
    items = sorted(crate.public_items(), key=lambda i: (crate.rel(i.file), i.line))
    seen_names = {}
    for it in items:
        cit = rt.cite(it, crate, specs)
        cites = []
        for sd in cit.specs:
            k = "spec:" + sd.key
            spec_hash[sd.key] = rt.sha(sd.normalized())
            spec_text[sd.key] = sd.text
            cites.append((k, spec_hash[sd.key]))
        for t in cit.types:
            k = "type:" + t.qualname
            type_hash[t.qualname] = rt.sha(t.contract_text())
            type_text[t.qualname] = t.contract_text()
            cites.append((k, type_hash[t.qualname]))
        for u in cit.unresolved + cit.external:
            cites.append(("unresolved:" + u, "-"))
        cites.sort()
        own = rt.sha(it.contract_text())
        full = rt.sha(own + "\n" + "\n".join(f"{k}={h}" for k, h in cites))
        key = it.qualname if it.kind != "ghost" else it.qualname + " (ghost model)"
        n = seen_names.get(key, 0) + 1
        seen_names[key] = n
        if n > 1:
            key = f"{key} #{n}"
        add(Entry("item", key, full, own, [k for k, _ in cites], it.contract_text(), it))
    for k, h in sorted(spec_hash.items()):
        add(Entry("spec", k, h, text=spec_text[k]))
    for k, h in sorted(type_hash.items()):
        add(Entry("type", k, h, text=type_text[k]))
    trust = "\n".join(sorted(rt.trust_lines(build)))
    add(Entry("crate", "trust", rt.sha(trust) if build.path else "no-build-file", text=trust))
    attrs = "\n".join(sorted(crate.inner_attrs))
    add(Entry("crate", "attributes", rt.sha(attrs), text=attrs))
    gi = "\n".join(f"{a}={s}.{o}" for a, (s, o) in sorted(crate.ghost_imports.items()))
    add(Entry("crate", "ghost-imports", rt.sha(gi), text=gi))
    for key, text in declaration_texts(crate_dir).items():
        add(Entry("decl", key, rt.sha(text), text=text))
    allows = os.path.join(crate_dir, "specs", "Allows.antt")
    at = rt.read_text(allows) if os.path.exists(allows) else ""
    add(Entry("crate", "allows", rt.sha(at) if at else "none", text=at))
    return entries


def declaration_texts(crate_dir: str) -> dict:
    """Framework declarations (entities, routes, registrations, procedures, channels) as text."""
    d = declarations.find_all(crate_files(crate_dir))
    out = {}
    for e in d["entities"]:
        lines = [f"{f['name']}: {f['type']} null={f['nullable']} default={f['default']}" for f in e["fields"]]
        lines += [f"unique {u} ({fl})" for u, fl in e["uniques"]] + [f"check {c}: {t}" for c, t in e["checks"]]
        out[f"entity:{e['name']}"] = "\n".join(lines)
    for r in d["routes"]:
        out[f"route:{r['name']}"] = r["path"]
    for g in d["registrations"]:
        key = f"registration:{g['method']}({g['args'][0] if g['args'] else ''})"
        # One target can be registered in two branches: keep both, so neither guard is hidden.
        out[key] = "\n".join(filter(None, (out.get(key), " ".join(g["args"]))))
    for p in d["procedures"]:
        out[f"procedure:{p['name']}"] = f"{p['kind']} {p['args']} -> {p['result']}"
    for c in d["channels"]:
        out[f"channel:{c['name']}"] = f"{c['shape']} {c['codec']}"
    return out


def render(crate_dir: str, entries: dict) -> str:
    build = rt.read_build(crate_dir)
    head = [f"# {FORMAT}",
            f"# crate {build.name or os.path.basename(os.path.abspath(crate_dir))}",
            "# Generated by tools/contracts/lock.py. Do not edit: run it again and review the change.",
            "# kind<TAB>key<TAB>hash[<TAB>own=<hash of the item's own text><TAB>cites=<what it cites>]"]
    order = {"crate": 0, "decl": 1, "item": 2, "spec": 3, "type": 4}
    body = [e.line() for e in sorted(entries.values(), key=lambda e: (order[e.kind], e.key))]
    return "\n".join(head + body) + "\n"


def parse(text: str) -> dict:
    entries = {}
    for ln in text.splitlines():
        if not ln.strip() or ln.startswith("#"):
            continue
        parts = ln.split("\t")
        if len(parts) < 3:
            raise ValueError(f"bad lock line: {ln!r}")
        kind, key, h = parts[:3]
        own, cites = "", ()
        for p in parts[3:]:
            if p.startswith("own="):
                own = p[4:]
            elif p.startswith("cites="):
                cites = tuple(x for x in p[6:].split(",") if x)
        e = Entry(kind, key, h, own, cites)
        entries[e.id] = e
    return entries


def compare(old: dict, new: dict) -> list:
    """[(class, id, reason)] with class in added / removed / changed."""
    out = []
    for k in sorted(set(old) | set(new)):
        if k not in old:
            out.append(("added", k, ""))
        elif k not in new:
            out.append(("removed", k, ""))
        elif old[k].hash != new[k].hash:
            reason = ""
            o, n = old[k], new[k]
            if o.kind == "item":
                why = []
                if o.own != n.own:
                    why.append("its own text changed")
                for c in sorted(set(o.cites) | set(n.cites)):
                    if c not in o.cites:
                        why.append(f"now cites {c}")
                    elif c not in n.cites:
                        why.append(f"no longer cites {c}")
                    else:
                        cid = c.replace(":", " ", 1)
                        if cid in old and cid in new and old[cid].hash != new[cid].hash:
                            why.append(f"cited {c} changed")
                reason = "; ".join(why)
            out.append(("changed", k, reason))
    return out


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("crate", help="crate directory")
    ap.add_argument("--lock", help="lock file (default CRATE/CONTRACTS.lock)")
    ap.add_argument("--check", action="store_true", help="verify instead of writing; exit 1 on any change")
    a = ap.parse_args(argv)
    path = a.lock or os.path.join(a.crate, "CONTRACTS.lock")
    new = compute(a.crate)
    if not a.check:
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(render(a.crate, new))
        print(f"wrote {path}: {sum(1 for e in new.values() if e.kind == 'item')} items, "
              f"{sum(1 for e in new.values() if e.kind == 'spec')} spec definitions, "
              f"{sum(1 for e in new.values() if e.kind == 'type')} constants/types")
        return 0
    if not os.path.exists(path):
        print(f"no lock at {path}; write one first", file=sys.stderr)
        return 2
    with open(path, encoding="utf-8") as fh:
        old = parse(fh.read())
    diffs = compare(old, new)
    if not diffs:
        print(f"{path}: contracts unchanged ({sum(1 for e in new.values() if e.kind == 'item')} items)")
        return 0
    print(f"{path}: {len(diffs)} difference(s)")
    for cls in ("added", "removed", "changed"):
        for c, k, why in diffs:
            if c == cls:
                print(f"  {c:8} {k}" + (f"  ({why})" if why else ""))
    return 1


if __name__ == "__main__":
    sys.exit(main())
