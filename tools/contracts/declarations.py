"""Find Cascabel framework declarations in an app's source text.

What an application author reviews is mostly declarations, not `ensures` clauses
(docs/contracts.md): schema entities with their fields, uniques and checks; typed routes;
router registrations; typed procedures; push channels. This module finds them in the source
text by their constructor names (`EntityDef { .. }`, `Procedure::write(..)`, ...). It does not
evaluate the program: a declaration built in a loop or through a helper it does not know is
reported as the expression written, or not found. Heuristic, labelled as such in the output.
"""

from __future__ import annotations

import re

import rattle_text as rt


def _args(text: str, open_pos: int):
    """Split the call arguments starting at the '(' at `open_pos` (top-level commas; not those
    between the bars of a closure `|a, b| ..` or in a turbofish `f::<A, B>`)."""
    lx = rt.lex(text)
    m = lx.masked
    close = rt.match_close(m, open_pos)
    parts, depth, start, skip = [], 0, open_pos + 1, 0
    for k in range(open_pos + 1, close - 1):
        c = m[k]
        if k < skip:
            continue
        if depth == 0 and c == "|" and re.fullmatch(r"\s*(?:move\s*)?", m[start:k]):
            skip = m.find("|", k + 1) + 1
            continue
        if depth == 0 and m.startswith("::<", k):
            skip = _angle_close(m, k + 2)
            continue
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif c == "," and depth == 0:
            parts.append(rt.norm(text[start:k]))
            start = k + 1
    last = rt.norm(text[start:close - 1])
    if last:
        parts.append(last)
    return parts, close


def _angle_close(m: str, i: int) -> int:
    """`m[i]` is the '<' of a type argument list; return the index just past its '>'."""
    depth = 0
    for k in range(i, len(m)):
        if m[k] == "<":
            depth += 1
        elif m[k] == ">" and m[k - 1] != "-":
            depth -= 1
            if depth == 0:
                return k + 1
    return len(m)


def _string(expr: str) -> str:
    mm = re.search(r'"((?:[^"\\]|\\.)*)"', expr)
    return mm.group(1) if mm else expr


def _consts(text: str) -> dict:
    out = {}
    for mm in re.finditer(r"\bconst\s+(\w+)\s*:[^=]*?=\s*([^;]+);", text):
        out[mm.group(1)] = rt.norm(mm.group(2))
    for mm in re.finditer(r"\blet\s+(\w+)\s*=\s*(vec!\[[^\]]*\]|\[[^\]]*\])\s*;", text):
        out.setdefault(mm.group(1), rt.norm(mm.group(2)))
    return out


_OPS = {"Eq": "=", "Ne": "≠", "Lt": "<", "Le": "≤", "Gt": ">", "Ge": "≥"}


def render_check(expr: str, field_name) -> str:
    """`Check::Cmp { left: Operand::Field(DUE_DAY), op: CmpOp::Ge, .. }` as `due_day ≥ start_day`."""
    e = rt.norm(expr)

    def operand(o):
        o = o.strip()
        mm = re.match(r"Operand::(Field|Len|Int)\((.*)\)$", o)
        if not mm:
            return o
        if mm.group(1) == "Int":
            return mm.group(2)
        name = field_name(mm.group(2))
        return name if mm.group(1) == "Field" else f"len({name})"

    mm = re.match(r"Check::Cmp\s*\{\s*left:\s*(.*?),\s*op:\s*CmpOp::(\w+),\s*right:\s*(.*?)\s*,?\s*\}$", e)
    if mm:
        return f"{operand(mm.group(1))} {_OPS.get(mm.group(2), mm.group(2))} {operand(mm.group(3))}"
    mm = re.match(r"Check::IsNull\((.*)\)$", e)
    if mm:
        return f"{field_name(mm.group(1))} is null"
    return e


def _field_type(expr: str, consts: dict) -> str:
    e = rt.norm(expr)
    mm = re.match(r"FieldType::(\w+)\s*(?:\{(.*)\})?$", e)
    if not mm:
        return e
    kind, body = mm.group(1), (mm.group(2) or "").strip()
    kv = dict(re.findall(r"(\w+)\s*:\s*([^,]+(?:\([^)]*\))?[^,]*)", body)) if body else {}
    kv = {k: v.strip() for k, v in kv.items()}
    if kind == "Text":
        return f"Text {kv.get('min_len', '?')}..={kv.get('max_len', '?')} bytes"
    if kind == "Int":
        return f"Int {kv.get('min', '?')}..={kv.get('max', '?')}"
    if kind == "Blob":
        return f"Blob ..={kv.get('max_len', '?')} bytes"
    if kind == "Enum":
        names = body.split(":", 1)[1].strip() if ":" in body else body
        lst = re.findall(r'"([^"]*)"', names)
        if not lst:
            for c, v in consts.items():
                if re.search(r"\b" + c + r"\b", names):
                    lst = re.findall(r'"([^"]*)"', v)
        return "Enum [" + ", ".join(lst) + "]" if lst else f"Enum ({names})"
    if kind == "Ref":
        ent = re.search(r'entity\s*:\s*[^,]*?"([^"]+)"', body)
        od = re.search(r"OnDelete::(\w+)", body)
        return f"Ref → {ent.group(1) if ent else '?'}" + (f" on delete {od.group(1)}" if od else "")
    return kind + (f" {{ {body} }}" if body else "")


def _default(expr: str) -> str:
    e = rt.norm(expr)
    if e == "None":
        return ""
    mm = re.match(r"Some\((.*)\)$", e)
    e = mm.group(1) if mm else e
    mm = re.match(r"Value::(\w+)\((.*)\)$", e)
    if mm:
        inner = mm.group(2)
        if "String::new()" in inner:
            return '""'
        s = re.search(r'"([^"]*)"', inner)
        return f'"{s.group(1)}"' if s else inner
    return e


def entities(text: str) -> list:
    """Each `EntityDef { name, fields, uniques, checks }` literal."""
    lx = rt.lex(text)
    m = lx.masked
    consts = _consts(text)
    out = []
    for mm in re.finditer(r"\bEntityDef\s*\{", m):
        if m[:mm.start()].rstrip().endswith("->"):
            continue  # a return type, not a literal
        start = mm.end() - 1
        close = rt.match_close(m, start)
        body = text[start:close]
        bm = lx.masked[start:close]
        name = "?"
        nm = re.search(r"\bname\s*:", bm)
        if nm:
            name = _string(body[nm.end():body.find(",", nm.end())])
        fields = []
        for fm in re.finditer(r"\bfield\s*\(", bm):
            args, _ = _args(body, fm.end() - 1)
            if len(args) >= 3:
                fields.append({
                    "name": _string(args[0]), "type": _field_type(args[1], consts),
                    "nullable": args[2] == "true", "default": _default(args[3]) if len(args) > 3 else "",
                })
        for fm in re.finditer(r"\bFieldDef\s*\{", bm):
            fc = rt.match_close(bm, fm.end() - 1)
            seg = body[fm.end():fc - 1]
            kv = {}
            for key in ("name", "ty", "nullable", "default"):
                km = re.search(r"\b" + key + r"\s*:\s*", seg)
                if km:
                    rest = seg[km.end():]
                    depth, k = 0, 0
                    while k < len(rest):
                        if rest[k] in "([{":
                            depth += 1
                        elif rest[k] in ")]}":
                            depth -= 1
                        elif rest[k] == "," and depth == 0:
                            break
                        k += 1
                    kv[key] = rt.norm(rest[:k])
            fields.append({"name": _string(kv.get("name", "?")), "type": _field_type(kv.get("ty", "?"), consts),
                           "nullable": kv.get("nullable") == "true", "default": _default(kv.get("default", "None"))})
        uniques = []
        for um in re.finditer(r"\bUniqueDef\s*\{", bm):
            uc = rt.match_close(bm, um.end() - 1)
            seg = body[um.end():uc - 1]
            un = re.search(r'name\s*:[^,]*?"([^"]+)"', seg)
            uf = re.search(r"fields\s*:\s*vec!\[([^\]]*)\]", seg)
            uniques.append((un.group(1) if un else "?", rt.norm(uf.group(1)) if uf else "?"))
        for um in re.finditer(r"\bunique\s*\(", bm):
            args, _ = _args(body, um.end() - 1)
            if args:
                fl = re.search(r"\[(.*)\]", args[1]) if len(args) > 1 else None
                uniques.append((_string(args[0]), rt.norm(fl.group(1)) if fl else (args[1] if len(args) > 1 else "")))
        checks = []
        for cm in re.finditer(r"\bNamedCheck\s*\{", bm):
            cc = rt.match_close(bm, cm.end() - 1)
            seg = body[cm.end():cc - 1]
            cn = re.search(r'name\s*:[^,]*?"([^"]+)"', seg)
            ck = re.search(r"check\s*:\s*(.*)$", seg, re.S)
            checks.append((cn.group(1) if cn else "?", rt.norm(ck.group(1)).rstrip(",") if ck else "?"))
        def field_name(ref, fields=fields):
            ref = ref.strip()
            val = consts.get(ref, ref)
            try:
                return fields[int(val)]["name"]
            except (ValueError, IndexError):
                return ref
        uniques = [(u, ", ".join(field_name(x) for x in f.split(",") if x.strip())) for (u, f) in uniques]
        checks = [(c, render_check(t, field_name)) for (c, t) in checks]
        out.append({"name": name, "fields": fields, "uniques": uniques, "checks": checks,
                    "line": rt.line_of(text, mm.start())})
    return out


def _route_path(expr: str) -> str:
    e = rt.norm(expr)
    if not re.match(r"^root\(\)", e):
        return e
    path = ""
    for mm in re.finditer(r"\.(\w+)\(([^)]*)\)", e):
        meth, arg = mm.group(1), mm.group(2)
        if meth == "lit":
            path += "/" + _string(arg)
        elif meth == "param":
            path += "/{" + _string(arg) + "}"
        else:
            path += f"/<{meth} {arg}>"
    return path or "/"


def routes(text: str) -> dict:
    """Functions returning `RouteN` (typed routes): name -> path."""
    out = {}
    lx = rt.lex(text)
    for mm in re.finditer(r"\bfn\s+(\w+)\s*\(\s*\)\s*->\s*Route\d\b[^{]*\{", lx.masked):
        close = rt.match_close(lx.masked, mm.end() - 1)
        out[mm.group(1)] = {"path": _route_path(text[mm.end():close - 1]), "line": rt.line_of(text, mm.start())}
    return out


REG_KINDS = {
    "page": "GET page (read-only, `&S`)", "page_wasm": "GET Wasm page (read-only, `&S`)",
    "get": "GET (read-only, `&S`)", "post": "POST (write, `&mut S`)", "form": "POST (write, `&mut S`)",
    "post_read": "POST (read-only, `&S`)", "post_pub": "POST (public write)",
    "put": "PUT (write)", "patch": "PATCH (write)", "delete": "DELETE (write)",
    "procedure": "procedure (read)", "procedure_mut": "procedure (write)", "channel": "channel",
    "duplex": "WebSocket (first-message admission)", "layout": "layout", "routes": "routes added by a helper",
}


def _registration(method: str, args: list):
    """What one builder call registers, or None. `SecureBuilder` (server/src/secure.rs) spells the
    rule in the method: `public_X(target, handler)`, `X_for(target, guard, handler)` and
    `X_on(target, guard, .., handler)`; `channel_for(chan, guard, audience)` has no handler.
    A handler written in place is cut to its parameters (`|cx, _| ..`): no body is reported."""
    mm = re.match(r"(public_)?(\w+?)(_for|_on)?$", method)
    base, guarded = mm.group(2), bool(mm.group(3))
    if base not in REG_KINDS:
        return None
    inline = re.match(r"(?:move\s*)?\|[^|]*\|", args[-1]) if args else None
    if inline:
        args = args[:-1] + [inline.group(0) + " .."]
    rest = args[1:]
    handler = rest.pop() if rest and not (guarded and base == "channel") else ""
    rule = "public" if mm.group(1) else ", ".join(rest)
    # `procedure_on` takes a write procedure; there is no `procedure_mut_on`.
    kind = REG_KINDS["procedure_mut" if method == "procedure_on" else base]
    return {"method": method, "base": base, "kind": kind, "args": args, "rule": rule, "handler": handler}


def registrations(text: str) -> list:
    """The registrations (`.page_for(..)`, `.public_post(..)`, `.channel_for(..)`, ..) chained on
    `Router::secure(..)`, `Router::public()` or `Router::builder()` (also `Router::<App>::secure(..)`),
    and those chained later in the same block on a variable that `let` binds to such a chain.
    Every router in the text counts, one that a self-check builds too: `fn` says where it is."""
    m = rt.lex(text).masked
    bodies = _fn_bodies(m)
    found, seen = {}, set()

    def follow(start, k):
        """Read the chain at `k` of the expression that begins at `start`, then its variable's."""
        if start in seen:
            return
        seen.add(start)
        while True:
            mm = re.match(r"[\s?]*\.(\w+)\s*(::\s*<)?", m[k:])
            if not mm:
                break
            at = k + mm.start(1)
            k = _angle_close(m, k + mm.end() - 1) if mm.group(2) else k + mm.end()
            call = re.match(r"\s*\(", m[k:])
            if not call or mm.group(1) == "build":
                return  # a field, or the finished router: no longer the builder
            args, k = _args(text, k + call.end() - 1)
            reg = _registration(mm.group(1), args)
            if reg:
                fn = [name for name, a, b in bodies if a < at < b]
                found[at] = {**reg, "line": rt.line_of(text, at), "fn": fn[-1] if fn else ""}
        # `let b = ..` or, for `second_factor_gate()`, `let (b, key) = ..`
        var = re.search(r"\blet\s+(?:\(\s*)?(?:mut\s+)?(\w+)\s*(?:,[^()=;]*\)\s*)?(?::[^=;]*)?=\s*$", m[:start])
        if var:
            for use in re.finditer(r"(?<![\w.])" + var.group(1) + r"(?=\s*\.)", m[k:_block_end(m, k)]):
                follow(k + use.start(), k + use.end())

    for bm in re.finditer(r"\bRouter\s*::\s*", m):
        k = bm.end()
        if m.startswith("<", k):
            k = _angle_close(m, k)
        start = re.compile(r"(?:\s*::\s*)?(?:secure|public|builder)\s*\(").match(m, k)
        if start:
            follow(bm.start(), rt.match_close(m, start.end() - 1))
    return [found[at] for at in sorted(found)]


def _fn_bodies(masked: str) -> list:
    """(name, start, end) of each function body, outer before inner. A function with contract
    clauses is left out: its first brace is not its body."""
    out = []
    for mm in re.finditer(r"\bfn\s+(\w+)(?:\[[^\]]*\]|[^{;\[])*\{", masked):
        if not re.search(r"\b(?:" + "|".join(rt.CLAUSE_KEYWORDS) + r")\b[^{]*\{$", mm.group(0)):
            out.append((mm.group(1), mm.end() - 1, rt.match_close(masked, mm.end() - 1)))
    return out


def _block_end(masked: str, pos: int) -> int:
    """The end of the `{ .. }` block that `pos` is in."""
    depth = 0
    for k in range(pos, len(masked)):
        if masked[k] == "{":
            depth += 1
        elif masked[k] == "}":
            depth -= 1
            if depth < 0:
                return k
    return len(masked)


def _enclosing_fn(lx, pos) -> str:
    fm = None
    for fm in re.finditer(r"\bfn\s+(\w+)", lx.masked[:pos]):
        pass
    return fm.group(1) if fm else ""


def procedures(text: str) -> list:
    out = []
    lx = rt.lex(text)
    for mm in re.finditer(r"\bProcedure::(read|write)\s*\(", lx.masked):
        args, _ = _args(text, mm.end() - 1)
        if args and args[0].startswith('"'):
            a = args[1] if len(args) > 1 else ""
            if re.search(r"\bshape\b", a):
                a = _nearest_shape(text, lx, mm.start()) or a
            out.append({"name": _string(args[0]), "kind": mm.group(1), "args": a,
                        "result": args[2] if len(args) > 2 else "", "line": rt.line_of(text, mm.start()),
                        "fn": _enclosing_fn(lx, mm.start())})
    for mm in re.finditer(r"\bform_proc\s*\(", lx.masked):
        args, _ = _args(text, mm.end() - 1)
        if len(args) == 2 and args[1].startswith('"'):
            out.append({"name": _string(args[1]), "kind": "write",
                        "args": f"record derived from the form plan `{args[0]}`",
                        "result": "record (form issues)", "line": rt.line_of(text, mm.start()),
                        "fn": _enclosing_fn(lx, mm.start())})
    return out


def _nearest_shape(text, lx, pos) -> str:
    """The nearest `codec::shape(&[..])` before `pos` in the same function, rendered."""
    fn_start = lx.masked.rfind("fn ", 0, pos)
    sm = None
    for sm in re.finditer(r"codec::shape\s*\(", lx.masked[fn_start:pos]):
        pass
    if sm is None:
        return ""
    sargs, _ = _args(text, fn_start + sm.end() - 1)
    shape = sargs[0] if sargs else ""
    fields = re.findall(r'\(\s*"(\w+)"\s*,\s*(Bound::\w+(?:\s*\{[^}]*\})?)\s*\)', shape)
    if fields:
        shape = "{" + ", ".join(f"{n}: {rt.norm(b).replace('Bound::', '')}" for n, b in fields) + "}"
    return shape


def channels(text: str) -> list:
    out = []
    lx = rt.lex(text)
    for mm in re.finditer(r"\bChannel::new\s*\(", lx.masked):
        args, _ = _args(text, mm.end() - 1)
        if not args:
            continue
        shape = _nearest_shape(text, lx, mm.start())
        out.append({"name": _string(args[0]), "codec": args[1] if len(args) > 1 else "", "shape": shape,
                    "line": rt.line_of(text, mm.start()), "fn": _enclosing_fn(lx, mm.start())})
    return out


def find_all(files: dict) -> dict:
    """files: path -> text. Returns every kind of declaration found, with its file."""
    res = {"entities": [], "routes": [], "registrations": [], "procedures": [], "channels": []}
    for path, text in sorted(files.items()):
        for e in entities(text):
            e["file"] = path
            res["entities"].append(e)
        for name, r in routes(text).items():
            res["routes"].append({"name": name, "path": r["path"], "line": r["line"], "file": path})
        for key, fn in (("registrations", registrations), ("procedures", procedures), ("channels", channels)):
            for d in fn(text):
                d["file"] = path
                res[key].append(d)
    return res


def is_empty(decls: dict) -> bool:
    return not any(decls.values())
