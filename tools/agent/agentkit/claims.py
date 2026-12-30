"""Which types of a refused line are a claim, or a type that a crate of this repository defines: read from the declarations in the
source files of the copy that was built, never from how a name looks. What cannot be found there is unknown, and unknown is no.

It reads text by patterns; it is not the compiler, and it does not hold against text that is written to mislead it. It keeps a
mismatch in ordinary proof text, which has nothing to do with a claim, from being counted. tools/agent/README.md has the same list
of what is read and what is not, under "What `--planted` counts as refused".

What is read:

- BUILD.bazel of the target's package and of the packages that its labels `//DIR:NAME` lead to: which folder is the crate NAME.
- In a crate's specs/, proofs/ and lemmas/, the .antt files: at the start of a line, or in a `mutual` block, `data NAME` and
  `record NAME`, which define a type; `NAME : ..` with its clauses `NAME .. = ..`, which is known as a claim or a type if the right
  side of one of them is one, or is a function, a pair or a sum with one as a part; and the lines `from M use a, b as c`,
  `from M use *`, `use M as N` and `mod N`.
- In a crate's src/, the .rt and .rs files: `struct NAME` and `enum NAME` at the start of a line. `Rattle.CRATE.types` has them,
  by the module's name if they stand in one: `FieldDecl` in src/openapi.rt is `openapi-FieldDecl`.
- To know which names mean something else in a file: what it is seen to bind as a variable (`_File.bound`, `_is_variable`), and what it
  declares or brings in indented text or in a line of another form (`_File.hidden`). Such a name is unknown in that file.

Everything else is unknown: a definition with other right sides (a `cond`, a `let`, an `elim`, a `λ`, a `¬`, a `where`, another
definition with the claim as its argument, `⊤`, `⊥`), an import of another form, `open`, `instance`, `axiom`, a named block, a name
written `«x»` anywhere in the file, an operator that a crate defines or that the file binds, and all of a file with a comment
inside a comment.
What can be taken for a variable without being one: a name in a typed `λ`, in front of a constructor in the pattern of a case,
between an `elim` and its first `↦`, or in front of a `←` in a tactic's list, the first name that a `mutual` block declares, if a clause
follows, and, in places, a name in a type that goes on over lines in front of a `=`. What binds or brings a name in a way that is not
listed here is not noticed, nor an operator of a library that is not in `_OPERATORS`, nor is a name behind the first dot after a
`λ` that ends a word, if it is the dot of another `λ`, nor, in places, a name in a pattern over several lines that stands above the
line of its `←`, `=` or `↦` or in front of a `;` in a record pattern: the README names the places. A comment that begins right
behind a bracket or a `,` is not seen as one; a `"` in it hides what follows, up to the next `"`.

A printed name is looked up as the compiler prints it: a name that is in scope in the file where the error stands is printed as that
file writes it, a name that is not in scope stands in the line "(to paste this, add: from M use NAME)" below the error, and one that
no line can bring is printed with its whole path."""

from __future__ import annotations

import os
import re

# The language's own relations between terms: those of RattleGenerated.Prelude, the names in scope in every clause. The checker writes
# `≡` as `Path` where it says what a type computes to
RELATIONS = ("≡", "≢", "≤", "<", "≥", ">", "≤ℤ", "<ℤ", "≥ℤ", ">ℤ")
# The libraries that they come from, by any path
_LIBRARIES = {"Prim", "RattleGenerated", "RattleIntegers", "native", "std"}
# Its operators on values, which bind closer than a relation. Any other sign can bind looser, so a side of `→`, `×`, `⊎`
# or `↔` with one is not known, unless the sign has a letter or a digit, such as `∨₁` of a library: that is read as a name
_OPERATORS = {"+", "-", "*", "/", "%", "^", "++", "∷", "&&", "||", "+ℤ", "-ℤ", "*ℤ"}
_KEYWORDS = {"λ", "Σ", "Π", "let", "in", "elim", "as", "do", "where", "unfold"}
# Those that reach as far right as they can, over an arrow or a `×`, and `where`
_FAR = {"λ", "let", "in", "do", "unfold", "where"}
_OPEN = "[({⦃⟦\\[]"
_WORD = r"[^\s(){}⦃⦄.;,@\"«»`]"
_NAME = rf"{_WORD}+(?:\.{_WORD}+)*"
_MARKS = r"^(?:(?:abbrev|pub|unfoldable)\s+)*"
_MARK = r"(?:(?:instance|axiom|pattern|unfoldable|abbrev|pub)\s+)*"
# The beginning of a line that brings names. `from` begins one only in front of a `use`; it can be the name of a function
_LINE = rf"{_MARK}(?:from\s[^:=;]*?\suse|use|open)(?=\s)"
# The beginning of a declaration, with the name that it declares, of another form than `_File` reads
_OTHER = rf"{_MARK}(?:data|record|mod|module|ruleset|instances|unfolding(?=\s+{_WORD}+\s+=\s))\s+({_WORD}+)\s+\S"
_ANTT = re.compile(r"\"(?:\\.|[^\"\\])*\"|\{-.*?-\}|(?<!\S)--[^\n]*", re.S)
_CODE = re.compile(r"//[^\n]*|/\*.*?\*/|r(#*)\".*?\"\1|\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\\n])'", re.S)
_TO_PASTE = re.compile(r"\(to paste this, add: ([^()]*)\)")


def flat(term):
    """`term` at the same length, with all that stands in brackets blanked."""
    n = 1
    while n:
        term, n = re.subn(rf"{_OPEN}[^](){{}}⦃⦄⟦⟧[]*[])}}⦄⟧]", lambda m: "\0" * len(m[0]), term)
    return term


def _imports(text):
    """What the `from` and `use` lines in `text`, one to a string, bring, and the names that they may bring in a form that is not read.
    The first is a list of (name here, module, name there, whether a `pub` passes it on), with "*" for all names of a module, and None
    for the name there if the name here is a module. The forms: `from M use a, b as c`, `from M use *` and `use M as N`."""
    out, unread = [], set()
    for line in text:
        line = line.strip()
        if m := re.fullmatch(rf"(pub\s+)?from\s+({_NAME})\s+use\s+(.*)", line, re.S):
            for item in m[3].split(","):
                it = item.split()
                if all(re.fullmatch(rf"{_WORD}+", x) for x in it) and (len(it) == 1 or len(it) == 3 and it[1] == "as" and "*" not in it):
                    out.append((it[-1], m[2], it[0], bool(m[1])))
                else:
                    unread |= _every(item)
        elif m := re.fullmatch(rf"(pub\s+)?use\s+({_NAME})\s+as\s+({_WORD}+)", line):
            out.append((m[3], m[2], None, bool(m[1])))
        elif re.match(_LINE, line):
            unread |= _every(line)
    return out, unread


class _File:
    """The declarations of one .antt file."""

    def __init__(self, text):
        self.text = _ANTT.sub(lambda m: '""' if m[0][0] == '"' else " ", text)
        nested = "{-" in self.text or "-}" in self.text   # comments inside a comment: where they end is not read here
        self.types, self.defined, self.clauses, self.public = [], [], {}, set()
        parts = self._parts(self.text)
        for p in parts:
            if m := re.match(rf"(?:pub\s+)?(?:data|record)\s+({_NAME})(?=\s|$)", p):
                self.types.append(m[1])
            elif m := re.match(rf"{_MARKS}({_NAME})(?:\s+\{{[^{{}}]*\}})?\s+:\s", p):
                self.defined.append(m[1])
            elif m := re.match(rf"({_NAME})(?=\s)", p):
                at = re.search(r"(?<=\s)=(?=\s)", flat(p))
                if at:
                    self.clauses.setdefault(m[1], []).append((p[m.end():at.start()], p[at.end():]))
            if m and re.match(r"(?:\w+\s+)*?pub\s", p):
                self.public.add(m[1])
        # The indented text; what stands behind a `where` or a `;` on its line, as if it stood on the next one
        inside = "\n".join(re.sub(r"(?<=\swhere)[ \t]+(?=\S)|;", "\n ", p).partition("\n")[2] for p in parts)
        self.imports, unread = _imports(parts)
        # The names that indented text, or a line in a form that is not read, declares or brings, and those written `«x»`, which is `x`.
        # They can hide what the file has or imports by the same name. With "*" among them no name of the file is known
        self.hidden = {"*"} if nested else {*unread, *re.findall(rf"«({_WORD}+)»", self.text)}
        self.hidden |= {w for x in re.findall(rf"^[ \t]+({_NAME}(?:[ \t]+{_NAME})*)(?:\s+\{{[^{{}}]*\}})?\s+:\s", inside, re.M) for w in x.split()}
        self.hidden |= {*re.findall(rf"^[ \t]+{_MARK}(?:data|record)\s+({_NAME})", inside, re.M)}
        for x in re.finditer(rf"^([ \t]+){_LINE}", inside, re.M):
            self.hidden |= _every(re.match(rf".*(?:\n(?:{x[1]}[ \t].*|[ \t]*$))*", inside[x.start():], re.M)[0])
        for p in parts:   # declared in a form that is not read, such as `instance NAME : ..` or `mod NAME .. where`
            if (m := re.match(rf"{_MARK}((?:(?!=\s){_WORD}+\s+)+?)(?:\{{[^{{}}]*\}}\s+)?:\s", p) or re.match(_OTHER, p)) and not {*m[1].split()} & {*self.types, *self.defined}:
                self.hidden |= {*m[1].split()}
        self.signs = {w for w in _words(self.text) if "◌" in w}
        self.bound, self._asked = self._bound(), {}
        self.modules = {m[1] for p in parts if (m := re.fullmatch(rf"(?:pub\s+)?mod\s+({_WORD}+)\s*", p))}

    def _bound(self):
        """The names that the file is seen to bind as variables, and more: which ones it binds is not decided here. These are the words
        that stand left of a `=`, a `↦` or a `←` on its line, back to the sign in front of it (`;`, `|`, `in`, `let`, `where`, or
        another of the three); for a `=`, also those on the lines above, if a clause begins its line there and goes on in lines that
        are indented deeper, and for the first `=` behind a `let` all back to the `let`; without a type behind a `:` and without the
        name that a clause defines; and those between a `λ` and the first dot behind it that ends a word. So also a name between an
        `elim` and its first `↦`, such as the type in `as (λ _. Key) [`, and the first name of a `mutual` block, whose own line is taken
        for the start of a clause."""
        shape, lefts = flat(self.text), []
        for line in re.finditer(r"^([ \t]*)\S.*", self.text, re.M):
            sign = re.search(r"\s=(?=\s)", shape[line.start():])   # of a clause, which can have more lines than this one
            own = self.text[line.start():line.start() + sign.start()] if sign else ""
            if all(len(x) - len(x.lstrip()) > len(line[1]) for x in own.split("\n")[1:] if x.strip()):
                lefts.append((own, True))
            at = 0
            for x in re.finditer(r";|(?<!\S)(?:(=|↦|←)|\||in|let|where)(?!\S)", line[0]):
                if x[1] == "=" and re.search(rf"\{{\s*{_NAME}\s*$", line[0][at:x.start()]):   # an argument by its name, `{A = ℕ}`: the line goes on
                    continue
                if x[1]:
                    lefts.append((line[0][at:x.start()], not at and x[1] == "="))
                at = x.end()
        lefts += [(x, False) for x in re.findall(r"\blet\s(.*?)\s=\s", self.text, re.S)]
        signs = {x for n in (*self.defined, *self.types, *self.hidden) if "◌" in n for x in n.split("◌") if x}
        bound = {w for x in re.findall(r"λ(.*?)\.(?=\s|$)", self.text, re.S) for w in _words(x)}
        for left, clause in lefts:
            if left.lstrip()[:1] in {*"→×⊎↔"}:   # a type goes on: no pattern begins so
                continue
            typed = re.search(r"\s:\s", flat(left))
            words = _words(left[:typed.start()] if typed else left)
            if clause and left.split()[:1] == words[:1] and {*words[:1]} & {*self.defined} and not {*words[1:2]} & signs:
                words = words[1:]   # the name that the clause defines; `a ⊙ b = ..` defines `◌⊙◌`, and `a` is a variable
            bound |= {*words}
        return bound

    def binds(self, name):
        """Whether the file is seen to have a variable called `name`, or something that looks like one."""
        if name not in self._asked:
            self._asked[name] = name in self.bound or _is_variable(name, self.text)
        return self._asked[name]

    def _parts(self, text):
        """What begins at the start of a line, each with the lines indented under it; of a `mutual` block, its own parts."""
        out = []
        for p in re.split(r"^(?=\S)", text, flags=re.M):
            head, _, body = p.partition("\n")
            if re.fullmatch(r"(?:abbrev\s+)?mutual\s*", head):
                deep = min((len(x) - len(x.lstrip()) for x in body.split("\n") if x.strip()), default=0)
                out += self._parts("\n".join(x[deep:] for x in body.split("\n")))
            else:
                out.append(p)
        return out


class Crates:
    """The crates that a target is built from. `root` is the module's folder and `target` a label in it; without a root there is no
    source to read, and only the language's own relations are known."""

    def __init__(self, root=None, target=None):
        self.root = root
        self._files, self._folders = {}, {}
        todo, seen = [target[2:].split(":")] if root and target else [], set()
        while todo:
            package, name = todo.pop(0)
            if (package, name) in seen:
                continue
            seen.add((package, name))
            text = re.sub(r"#[^\n]*", "", self._read(f"{package}/BUILD.bazel".lstrip("/")) or "")
            if not re.search(rf'\brattle_\w+\s*\(\s*[^()]*?\bname\s*=\s*"{re.escape(name)}"', text):
                continue
            crate = name.split(".")[0]
            if crate not in self._folders:
                self._folders[crate] = package
            elif self._folders[crate] != package and crate != target.split(":")[1].split(".")[0]:
                self._folders[crate] = None   # two folders for one name: neither, unless one is the target's own
            for label in re.findall(r'"(//[^":@]*(?::[^":]+)?)"', text):
                p, _, n = label.partition(":")
                todo.append((p[2:], n or p.split("/")[-1]))

    def _read(self, path):
        if self.root is None:
            return None
        try:
            with open(os.path.join(self.root, path), encoding="utf-8") as f:
                return f.read()
        except (OSError, UnicodeDecodeError):
            return None

    def _file(self, path):
        if path not in self._files:
            text = self._read(path)
            self._files[path] = None if text is None else _File(text)
        return self._files[path]

    def _module(self, module, here):
        """The .antt file of a module's whole path, or of a path that begins at a `mod` line of the file `here`; None if no crate has it."""
        parts = module.split(".")
        if parts[0] != "Rattle":
            file = self._file(here)
            if not file or parts[0] not in file.modules:
                return None
            folder, name = os.path.split(here[:-len(".antt")])
            base = folder if name == "Lib" else f"{folder}/{name}"
        else:
            folder = self._folders.get(parts[1]) if len(parts) > 2 else None
            parts = parts[3:] if parts[2:3] == ["crate"] else parts[2:]
            if folder is None or not parts or parts[0] not in ("specs", "proofs"):
                return None
            base, parts = f"{folder}/{parts[0]}".lstrip("/"), parts[1:] or ["Lib"]
        path = "/".join([base, *parts])
        path = re.sub(r"(^|/)specs/Lemmas/", r"\1lemmas/", path) + ".antt"
        return path if self._file(path) else None

    def _is_code_type(self, folder, name):
        """Whether the crate's code has a struct or enum that `Rattle.CRATE.types` calls `name`."""
        *modules, last = name.split("-")
        base = "/".join([folder, "src", *modules]).lstrip("/")
        files = [f"{base}/{x}" for x in ("lib.rt", "lib.rs", "main.rt", "main.rs")] if not modules else \
            [base + x for x in (".rt", ".rs", "/mod.rt", "/mod.rs")]
        return any(re.search(rf"^(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum)\s+{re.escape(last)}\b", _CODE.sub(" ", self._read(f) or ""), re.M)
                   for f in files)

    def _member(self, module, name, here, seen, glob=False):
        """What `name` is in `module`, as `_find` gives it."""
        parts = module.split(".")
        if parts[0] == "Rattle" and parts[2:] == ["types"]:
            folder = self._folders.get(parts[1])
            return ("type", module, name) if folder is not None and self._is_code_type(folder, name) else None
        path = self._module(module, here)
        return self._find(name, path, (), seen, glob) if path else ("library", module, name) if parts[0] in _LIBRARIES else None

    def _find(self, name, path, more=(), seen=frozenset(), glob=False):
        """The definition that `name` means in the file at `path`, with the import lines `more`, through every import that renames it:
        ("type", where, name), ("clauses", path, name), or ("library", module, name) for a name of the language's libraries. None if none of
        these is found, or several are, if the imports go in a circle, or if the name stands in a form that is not read; "absent" if
        nothing brings the name. With `glob`, what `use *` takes from the file: what stands there without `pub` is None then."""
        if (path, name) in seen:
            return None
        seen = seen | {(path, name)}
        file = self._file(path) if path else None
        lines, unread = _imports(more)
        if {name, name.split(".")[0], "*"} & {*unread, *(file.hidden if file else ())}:
            return None
        lines += file.imports if file else []
        module, _, last = name.rpartition(".")
        if module:
            if self._is_item(module, path, more, seen):
                return None
            whole = next((m for n, m, item, _ in lines if n == module and item is None), module)
            return self._member(whole, last, path, seen)
        declared = [*(("type", path, x) for x in file.types if x == name), *(("clauses", path, x) for x in file.defined if x == name)] if file else []
        if len(declared) > 1 or declared and glob and name not in file.public:
            return None
        found = {*declared, *(self._passed(m, item, path, seen, glob, pub) for n, m, item, pub in lines if n == name and item)}
        if not found:   # what the file names itself covers what a `use *` brings
            stars = {self._passed(m, name, path, seen, glob, pub, True) for _, m, item, pub in lines if item == "*"} - {"absent"}
            found = {x for x in stars if x and x[0] != "library"} or {None for _ in stars}
        else:
            found = {None if x == "absent" else x for x in found}
        return found.pop() if len(found) == 1 else None if found else "absent"

    def _passed(self, module, name, here, seen, glob, pub, star=False):
        """What an import line of the file `here` brings from `module`. If that is asked for a `use *` of the file (`glob`), a line without
        `pub` passes nothing on, and what the name means then is not known."""
        meant = self._member(module, name, here, seen, star)
        return meant if pub or not glob or meant == "absent" else None

    def _is_item(self, module, path, more, seen):
        """Whether a part of the path `module` may be a name of the file that it stands in, or of the module in front of it: then what
        follows it can be a field of a value."""
        parts = module.split(".")
        if parts[0] != "Rattle" and self._find(parts[0], path, more, seen) != "absent":
            return True
        above = [(self._module(".".join(parts[:n]), path), parts[n]) for n in range(1, len(parts))]
        return any(at and self._find(x, at) != "absent" for at, x in above)

    def _binds(self, path, name):
        """Whether the file at `path` may also have a variable called `name`, which a type can mean as well. Yes in some files without
        one: see `_File._bound` and `_is_variable`. For a name with dots, also whether its first part may be a variable."""
        file = self._file(path) if path else None
        return bool(file) and any(file.binds(x) for x in {name, name.split(".")[0]})

    def concerns(self, term, path, message="", computed=False):
        """Whether the type `term`, printed by an error in the file at `path`, is one of these:

        - a type or a claim that a crate defines, or a function, a pair or a sum with one of them as a part;
        - a relation of the language's own between two terms.

        `message` is the whole text of the error, with its terms left out. With `computed`, for what the checker says that a type
        computes to, a relation can be a part too, as it can in the definition of a claim: `Within a b c` computes to
        `a ≤ c × 0 ≤ c`. Everything else is not one. A universe, also under a name that can be followed, and an operator that a crate
        defines or that the file binds make a function, a pair or a sum unknown as a whole, if they stand in it outside all brackets or in
        one of its parts."""
        more = [x for m in _TO_PASTE.finditer(" ".join(message.split())) for x in m[1].split(";")]
        own = {w for x in re.findall(rf"[({{⦃]\s*((?:{_WORD}+\s+)+):\s", term) for w in x.split()}
        return self._judge(term, path, more, computed, True, (), own) is True

    def _judge(self, term, path, more, parts, top, seen, own=frozenset()):
        """True or False; None if it is a universe or has an operator that a crate defines or that the file binds, or has such a part.
        `parts`: whether a relation counts as a part. `own`: the names that the whole type binds."""
        term = " ".join(re.sub(r'"(?:\\.|[^"\\])*"', '"t"', term).split())
        if "…" in term or term.count('"') % 2:   # it was cut
            return False
        shape = flat(term)
        if re.search(r"[](){}⦃⦄⟦⟧[]", shape):
            return False
        words = shape.split()
        if _FAR & {*words}:
            return False
        if self._has_operator(words, path, more, own):
            return None
        signs = [m.start() for m in re.finditer(r"(?<!\S)[→×⊎↔](?!\S)", shape)]
        if signs:
            sides = [self._judge(term[a + 1:b], path, more, parts, parts, seen, own) for a, b in zip([-1, *signs], [*signs, len(term)])]
            return None if None in sides else any(sides)
        if not words:
            return False
        if all(set(w) == {"\0"} for w in words):   # in brackets, or one or more arguments: `(n : ℕ) (k : Key)`
            groups = [term[m.start() + 1:m.end() - 1] for m in re.finditer("\0+", shape)]
            inside = [re.sub(rf"^\s*(?:(?!:\s){_WORD}+\s+)+:\s", "", x) for x in groups]
            if len(groups) > 1 and any(a == b for a, b in zip(groups, inside)):
                return False
            sides = [self._judge(x, path, more, parts, top, seen, own) for x in inside]
            return None if None in sides else any(sides)
        if words[0] == "Type":
            return None
        if any(w in _KEYWORDS or not _is_word(w) and w not in _OPERATORS and w not in RELATIONS for w in words):
            return False
        signs = [w.strip("◌") for n, w in enumerate(words) if w in RELATIONS or n == 0 and w.strip("◌") in RELATIONS]
        if signs:
            return top and len(signs) == 1 and words[0] not in RELATIONS and self._is_languages(f"◌{signs[0]}◌", path, more, own)
        if any(w in _OPERATORS for w in words) or words[0].split(".")[0] in own or self._binds(path, words[0]):
            return False
        meant = self._find(words[0], path, more)
        if words[0] == "Path" and (meant == "absent" or meant and meant[0] == "library"):
            return top and len(words) == 4
        if meant in (None, "absent") or meant[0] == "library" or meant in seen:
            return False
        if meant[0] == "type":
            return True
        holds = [self._judge(right, meant[1], (), True, True, (*seen, meant)) for _, right in self._file(meant[1]).clauses.get(meant[2], ())]
        return None if None in holds else any(holds)

    def _is_languages(self, sign, path, more, own):
        """Whether the operator `sign`, such as `◌≤◌`, is the language's own in the file at `path`, under its own name."""
        meant = self._find(sign, path, more)
        return sign not in own and not self._binds(path, sign) and (meant == "absent" or bool(meant) and meant[0] == "library" and (
            meant[2] == sign or {meant[2].strip("◌"), sign.strip("◌")} <= {*RELATIONS}))

    def _has_operator(self, words, path, more, own):
        """Whether one of `words` is a part of an operator, such as `with` of `◌with◌`, that is neither the language's own nor a
        library's: one that the file at `path`, or a file whose names it takes by `use *`, writes anywhere. It can stand for either side,
        and bind looser than `×`."""
        names, todo, seen = {w for x in more for w in _words(x)} | own, [path], set()
        while todo:
            at = todo.pop()
            file = self._file(at) if at and at not in seen else None
            seen.add(at)
            if file:
                names |= file.signs
                todo += [self._module(m, at) for _, m, item, _ in file.imports if item == "*"]
        for module, _, last in (w.rpartition(".") for w in words[1:]):   # `a M.with b`
            at = self._module(next((m for n, m, item, _ in self._file(path).imports if n == module and item is None), module), path) if module and self._file(path) else None
            if at and any(last in n.split("◌") for n in self._file(at).signs):
                return True
        return any({x for x in n.split("◌") if x} & {*words} and not self._is_languages(n, path, more, own) for n in names if "◌" in n and "." not in n)


def _is_word(word):
    return "\0" in word or "◌" in word or any(c.isalnum() for c in word)


def _words(text):
    return re.findall(_NAME, text)


def _every(text):
    """Every name in `text`, and each part of one with a dot."""
    return {x for w in _words(text) for x in (w, *w.split("."))}


def _is_variable(name, text):
    """Whether `text` may bind `name`: in `(name : T)`, by `λ name.`, or in the pattern of a case, `| some name ↦`. The
    answer is yes too for `T` in `λ (name : T).` and for `name` in `name.A ↦`."""
    word = rf"(?<!{_WORD}){re.escape(name)}(?!{_WORD})"
    return bool(re.search(rf"[({{⦃]\s*(?:{_WORD}+\s+)*?{word}\s+(?:{_WORD}+\s+)*?:\s|λ[^.]*{word}[^.]*\.|[\[|][^\]\[|↦]*{word}[^\]\[|↦]*↦", text))
