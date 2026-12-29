"""Tests for tools/contracts. Run from the repository root:

    python3 -m unittest discover -s tools/contracts/tests -v

Inputs are the real crates of this repository (core, json, db/schema, examples/board) and two
fixtures under tests/fixtures (`weak`: one seeded misleading contract per lint check; `good`:
nothing to flag). Temporary files go under tools/contracts/.tmp (or $CONTRACT_TOOLS_TMP),
never /tmp. No test runs Bazel; mutate's builds run a stand-in, which is first on PATH.
"""

import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
REPO = os.path.dirname(os.path.dirname(TOOLS))
sys.path.insert(0, TOOLS)

import declarations  # noqa: E402
import diff  # noqa: E402
import lint  # noqa: E402
import lock  # noqa: E402
import mutate  # noqa: E402
import rattle_text as rt  # noqa: E402
import surface  # noqa: E402

WEAK = os.path.join(HERE, "fixtures", "weak")
GOOD = os.path.join(HERE, "fixtures", "good")


def crate(path):
    return os.path.join(REPO, path)


def scratch():
    return tempfile.mkdtemp(prefix="test-", dir=diff.scratch_root())


class LexTest(unittest.TestCase):
    def test_comments_and_strings_are_masked(self):
        src = 'fn f() { let s = b"}{"; // } comment\n let c = \'}\'; x }'
        lx = rt.lex(src)
        self.assertEqual(len(lx.masked), len(src))
        self.assertNotIn("comment", lx.masked)
        self.assertEqual(rt.match_close(lx.masked, src.index("{")), len(src))

    def test_lifetime_is_not_a_char_literal(self):
        lx = rt.lex("fn f(x: &'static [u8]) -> &'static [u8] { x }")
        self.assertIn("'static", lx.masked)


class ReaderTest(unittest.TestCase):
    def test_core_items_and_clauses(self):
        c = rt.CrateReader(crate("core")).read()
        by = {it.qualname: it for it in c.all_items() if it.kind != "impl"}
        esc = by["escape_text"]
        self.assertTrue(esc.public and esc.total)
        self.assertEqual([(x.kind, x.name) for x in esc.clauses], [("ensures", ""), ("ensures", "safe")])
        self.assertIn("specs.text_safe result", esc.clauses[1].text)
        self.assertEqual(esc.signature, "pub fn escape_text(text: &[u8]) -> Vec<u8>")
        self.assertEqual(by["hex_digit"].clauses[0].kind, "requires")
        self.assertIn("Html::dangerous_raw_html", by)
        self.assertFalse(by["element_bytes"].public)
        self.assertEqual([g.name for g in by["Html"].clauses], ["markup"])

    def test_db_schema_modules_and_unproved(self):
        c = rt.CrateReader(crate("db/schema")).read()
        names = {it.qualname for it in c.all_items()}
        self.assertIn("def::Schema::new", names)
        self.assertIn("example::Note::from_row", names)
        self.assertEqual(rt.read_build(crate("db/schema")).unproved, ["selfcheck"])

    def test_json_ghost_imports_resolve_to_specs(self):
        c = rt.CrateReader(crate("json")).read()
        s = rt.Specs(crate("json"))
        self.assertEqual(c.ghost_imports["encode_spec"], ("Rattle.cascabel_json.specs.Grammar", "encode"))
        dec = next(it for it in c.all_items() if it.qualname == "decode")
        cit = rt.cite(dec, c, s)
        keys = {d.key for d in cit.specs}
        self.assertIn("Grammar.Accepts", keys)
        self.assertIn("Grammar.Rejects", keys)
        self.assertEqual([t.qualname for t in cit.types], ["Error"])
        self.assertEqual(cit.unresolved, [])

    def test_constant_citation_is_followed(self):
        c = rt.CrateReader(crate("core")).read()
        s = rt.Specs(crate("core"))
        it = next(i for i in c.all_items() if i.qualname == "split_urlencoded")
        self.assertIn("MAX_PAIRS", [t.qualname for t in rt.cite(it, c, s).types])

    def test_specs_transitive(self):
        s = rt.Specs(crate("core"))
        sd = s.lookup("escape_text")
        deps, _ = s.deps(sd)
        self.assertIn("escape_text_byte", [d.names[0] for d in deps])

    def test_no_crate_left_unresolved(self):
        for path in ("core", "json", "db/schema"):
            c = rt.CrateReader(crate(path)).read()
            s = rt.Specs(crate(path))
            for it in c.public_items():
                self.assertEqual(rt.cite(it, c, s).unresolved, [], f"{path} {it.qualname}")


class SurfaceTest(unittest.TestCase):
    def test_core_surface_has_contracts_and_no_bodies(self):
        md = surface.render(crate("core"), "core")
        self.assertIn("ensures safe { specs.text_safe result ≡ true }", md)
        self.assertIn("### `Lib.escape_text`", md)
        self.assertIn("escape_text (b ∷ rest) = escape_text_byte b ++ escape_text rest", md)
        self.assertNotIn('push_all(out, b"&amp;")', md)  # a body line
        self.assertIn("| `MAX_PAIRS` | const | `256` |", md)
        self.assertIn("unproved modules: none", md)

    def test_db_schema_surface_lists_unproved_and_entities(self):
        md = surface.render(crate("db/schema"), "db/schema")
        self.assertIn("- unproved modules: `selfcheck`\n", md)
        # `selfcheck` is Rust dialect; the fixture has a plain-Rattle module that is unproved.
        self.assertIn("module `extra` is listed `unproved`", surface.render(WEAK))
        self.assertIn("### Entity `note`", md)
        self.assertIn("| check `due_after_created` | `due_day ≥ created_day` | | |", md)

    def test_board_declarations(self):
        md = surface.render(crate("examples/board"), "examples/board")
        self.assertIn("| `lane` | Enum [todo, doing, done] | no | `\"todo\"` |", md)
        self.assertIn("| `stylesheet` | `/assets/board.css` |", md)
        self.assertIn("`card_move` | write | `{id: Int { min: 1, max: MAX_INT }, lane: Str { max_bytes: 8 }}`", md)
        guard = 'Guard::new("card", "view")'
        self.assertIn(f"`&cards_channel()` is guarded by `{guard}, Audience::Tenant`", md)
        self.assertIn(f"| GET page (read-only, `&S`) | `routes::cards() = /cards` | `{guard}` | `cards_page` |", md)
        self.assertIn("| POST (read-only, `&S`) | `routes::login() = /login` | `public` | `login` |", md)
        # Registered on the variable that holds the builder, not in its first chain.
        self.assertIn(f"| GET page (read-only, `&S`) | `routes::home() = /` | `{guard}` | `home` |", md)
        # The self-check builds a router of its own, from `Router::<App>::secure(..)`.
        self.assertRegex(md, r'\| `"/x"` \| `Guard::new\("card", "archive"\)` \| `nothing` \| \d+ in `self_check` \|')
        self.assertRegex(surface.render(crate("examples/production_evidence")),
                         r'\| `"/session"` \| `guard` \| `\\\|cx, _, _\\\| \.\.` \| \d+ in `routes` \|')
        forms = """fn app() {
            let (b, key) = Router::<App<K, V>>::secure(access?)?.second_factor_gate();
            let c = b.public_page::<Path>("/a", show::<K, V>);
            let done = c.limits(x)?.get_for("/b", guard, move |cx, _, _| cx.get("/c")).build();
            done.get("/d");
        }"""
        self.assertEqual([(g["method"], g["args"][0], g["rule"], g["handler"]) for g in declarations.registrations(forms)],
                         [("public_page", '"/a"', "public", "show::<K, V>"),
                          ("get_for", '"/b"', "guard", "move |cx, _, _| ..")])
        self.assertIn("From `BUILD.bazel` (`rattle_binary`)", md)
        self.assertIn("- `proved = False`", md)
        self.assertIn("No `BUILD.bazel`", surface.render(crate("examples/topics")))

    def test_declarations_skip_return_types(self):
        with open(crate("examples/board/src/main.rs"), encoding="utf-8") as fh:
            text = fh.read()
        self.assertEqual([e["name"] for e in declarations.entities(text)], ["card"])


class LockTest(unittest.TestCase):
    def setUp(self):
        self.tmp = scratch()
        self.c = os.path.join(self.tmp, "good")
        shutil.copytree(GOOD, self.c)
        self.lockfile = os.path.join(self.tmp, "CONTRACTS.lock")
        rt._BUILD_CACHE.clear()
        with redirect_stdout(io.StringIO()):
            self.assertEqual(lock.main([self.c, "--lock", self.lockfile]), 0)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def check(self):
        rt._BUILD_CACHE.clear()
        buf = io.StringIO()
        with redirect_stdout(buf):
            code = lock.main([self.c, "--lock", self.lockfile, "--check"])
        return code, buf.getvalue()

    def edit(self, rel, old, new):
        p = os.path.join(self.c, rel)
        t = open(p, encoding="utf-8").read()
        self.assertIn(old, t)
        open(p, "w", encoding="utf-8").write(t.replace(old, new))

    def test_unchanged(self):
        code, out = self.check()
        self.assertEqual(code, 0, out)

    def test_body_edit_is_not_a_contract_change(self):
        self.edit("src/lib.rt", "b >= 48 && b <= 57", "b <= 57 && b >= 48")
        self.assertEqual(self.check()[0], 0)

    def test_cited_constant_changes_the_contract(self):
        self.edit("src/lib.rt", "pub const MAX: usize = 64;", "pub const MAX: usize = 65;")
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertRegex(out, r"changed\s+item short_len\s+\(cited type:MAX changed\)")
        self.assertRegex(out, r"changed\s+type MAX")

    def test_cited_spec_changes_the_contract(self):
        self.edit("specs/Lib.antt", "(38 ∷ 108 ∷ 116 ∷ 59 ∷ [])", "(38 ∷ 108 ∷ 116 ∷ [])")
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertIn("item push_escaped  (cited spec:Lib.escape_byte changed)", out)

    def test_spec_comment_is_not_a_change(self):
        self.edit("specs/Lib.antt", "escape [] = []", "escape [] = []   -- the empty case")
        self.assertEqual(self.check()[0], 0)

    def test_added_removed_and_trust(self):
        self.edit("src/lib.rt", "pub fn is_digit(", "pub fn is_decimal_digit(")
        self.edit("BUILD.bazel", 'deps = ["@rattle//library/std"],', 'deps = ["@rattle//library/std"],\n    unproved = ["lib"],')
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertRegex(out, r"added\s+item is_decimal_digit")
        self.assertRegex(out, r"removed\s+item is_digit")
        self.assertRegex(out, r"changed\s+crate trust")

    def test_lock_round_trip(self):
        text = open(self.lockfile, encoding="utf-8").read()
        parsed = lock.parse(text)
        self.assertEqual(lock.compare(parsed, lock.compute(self.c)), [])


class DiffTest(unittest.TestCase):
    """A throwaway git repository with the good fixture, then a weakening commit."""

    def setUp(self):
        self.tmp = scratch()
        self.repo = os.path.join(self.tmp, "repo")
        shutil.copytree(GOOD, os.path.join(self.repo, "lib"))
        self.git("init", "-q")
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "a")
        p = os.path.join(self.repo, "lib", "src", "lib.rt")
        t = open(p, encoding="utf-8").read()
        t = t.replace("    ensures { (n : ℕ) → result ≡ Some n → n ≡ length bytes.now }\n", "")
        t = t.replace("#[total]\npub fn is_digit(b: u8) -> bool\n", "pub fn is_digit(b: u8) -> bool\n    requires { b < 128 }\n")
        open(p, "w", encoding="utf-8").write(t)
        b = os.path.join(self.repo, "lib", "BUILD.bazel")
        bt = open(b, encoding="utf-8").read().replace('visibility', 'x').replace(
            'deps = ["@rattle//library/std"],', 'deps = ["@rattle//library/std"],\n    axioms = ["Prim.Axiom.lem"],')
        open(b, "w", encoding="utf-8").write(bt)
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qam", "b")

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def git(self, *a):
        subprocess.run(["git", *a], cwd=self.repo, check=True, capture_output=True)

    def run_diff(self, *args):
        cwd = os.getcwd()
        os.chdir(self.repo)
        try:
            buf = io.StringIO()
            with redirect_stdout(buf):
                code = diff.main(list(args))
            return code, buf.getvalue()
        finally:
            os.chdir(cwd)

    def test_weakening_is_flagged(self):
        code, out = self.run_diff("HEAD~1", "HEAD", "lib", "--exit-code")
        self.assertEqual(code, 1)
        self.assertIn("### Needs explicit approval", out)
        self.assertIn("`item short_len`: ensures (unnamed) removed", out)
        self.assertIn("`item is_digit`: requires added or changed: `b < 128`", out)
        self.assertIn("`item is_digit`: #[total] removed", out)
        self.assertIn("BUILD now has `axiom Prim.Axiom.lem`", out)
        self.assertNotIn("for &b in text", out)  # no bodies

    def test_no_change(self):
        code, out = self.run_diff("HEAD", "HEAD", "lib", "--exit-code")
        self.assertEqual(code, 0)
        self.assertIn("No contract changes.", out)

    def test_worktree_mode(self):
        p = os.path.join(self.repo, "lib", "src", "lib.rt")
        t = open(p, encoding="utf-8").read()
        with open(p, "w", encoding="utf-8") as fh:
            fh.write(t.replace("pub const MAX: usize = 64;", "pub const MAX: usize = 63;"))
        code, out = self.run_diff("HEAD", "--worktree", "lib")
        self.assertEqual(code, 0)
        self.assertIn("→ working tree", out)
        self.assertIn("`type MAX`: cited by 1 public contract(s)", out)

    def test_strengthening_reverse_has_no_removal_flag(self):
        code, out = self.run_diff("HEAD", "HEAD~1", "lib")
        self.assertNotIn("ensures (unnamed) removed", out)
        self.assertNotIn("requires added", out)


class LintTest(unittest.TestCase):
    def test_every_seeded_case_is_flagged(self):
        fs = lint.lint_crate(WEAK)
        got = {(f.item, f.check) for f in fs}
        expected = {
            ("bare_constant", "bare-constant"), ("suffixed", "suffixed-literal"), ("dash_comment", "dash-dash"),
            ("unspaced", "unspaced-operator"), ("new_in_requires", "new-in-requires"), ("lookalike", "lookalike"),
            ("existential", "struct-existential"), ("never_called", "unsatisfiable-requires"),
            ("contradiction", "unsatisfiable-requires"), ("placeholder", "placeholder-spec"),
            ("parse_thing", "bounds-only-ensures"), ("no_contract", "no-contract"),
            ("nothing_cited", "cites-nothing"), ("power", "caret"), ("writes", "io-without-always"),
            ("specs.found", "spec-tactic"), ("weak_fixture", "build-trust"),
        }
        self.assertEqual(expected - got, set())

    def test_good_fixture_is_clean(self):
        self.assertEqual([f.text() for f in lint.lint_crate(GOOD)], [])

    def test_real_crates_have_few_warnings(self):
        # Keep false positives low: json, db/schema and core raise no warning. Core's parsers
        # did while their ensures only bounded the output; each now says what was parsed.
        self.assertEqual([f for f in lint.lint_crate(crate("json")) if f.level == "warn"], [])
        self.assertEqual([f for f in lint.lint_crate(crate("db/schema")) if f.level == "warn"], [])
        core = [f.item for f in lint.lint_crate(crate("core")) if f.level == "warn"]
        self.assertEqual(core, [])


class MutateTest(unittest.TestCase):
    def mutants(self, name):
        c = rt.CrateReader(GOOD).read()
        it = next(i for i in c.all_items() if i.name == name)
        lx = c.files[it.file]
        return it, lx, mutate.mutants_for(it, lx.text, lx.masked)

    def test_operator_and_literal_mutants(self):
        it, lx, ms = self.mutants("is_digit")
        ops = {m.op for m in ms}
        self.assertIn("swap `>=`→`>`", ops)
        self.assertIn("swap `&&`→`||`", ops)
        self.assertIn("literal +1", ops)
        self.assertIn("early `return true;`", ops)
        for m in ms:
            new = m.apply(lx.text)
            self.assertNotEqual(new, lx.text)
            # only the body changes
            self.assertEqual(new[:it.body[0]], lx.text[:it.body[0]])

    def test_guard_and_statement_mutants(self):
        _, lx, ms = self.mutants("short_len")
        self.assertIn("drop guard (condition false)", {m.op for m in ms})
        _, lx, ms = self.mutants("push_escaped")
        drops = [m for m in ms if m.op == "drop statement"]
        self.assertEqual(len(drops), 5)
        self.assertTrue(all("out.push" in m.orig for m in drops))

    def test_generics_are_not_comparisons(self):
        src = "pub fn f(x: u8) -> Vec<u8>\n{\n    let v: Vec<u8> = Vec::new();\n    v\n}\n"
        lx = rt.lex(src)
        it = rt.Item("fn", "f", (), None, True, [], "", "pub fn f(x: u8) -> Vec<u8>", [], "f.rt", 1, "rt",
                     0, len(src), (src.index("{"), len(src) - 1))
        self.assertFalse([m for m in mutate.mutants_for(it, src, lx.masked) if "<" in m.op])

    HEAD = "ERROR: good/BUILD.bazel:1:1: Checking the theorem of //good:lib failed: (Exit 1): rattle failed\n"
    ERROR = "error: `x` has goals that its tactic doesn't prove\n"
    GOAL = "    goal returns, line 3 : ⟦result ≡ 1⟧\n"

    def classify(self, code, text):
        return mutate.classify(code, text, "//good:lib")

    def test_a_kill_is_an_open_goal_of_the_target(self):
        killed = self.HEAD + self.ERROR + self.GOAL
        self.assertEqual(self.classify(1, killed), ("killed", self.GOAL.strip(), ["contract"], ["returns"], ["theorem"], killed))
        for name, kind in (("loop-b-init", "proof"), ("overflow_add-i", "safety"), ("loop-i-smaller", "totality")):
            self.assertEqual(self.classify(1, killed.replace("returns", name))[2:4], ([kind], [name]))
        self.assertEqual(self.classify(1, killed.replace("theorem", "contracts"))[4], ["contracts"])
        self.assertEqual(self.classify(1, "\x1b[31m" + killed)[0], "killed")   # a bazelrc can ask for colour
        other = killed.replace("//good:lib", "//good:lib.tests").replace("returns", "overflow_add-i")
        for text in (other + killed, killed + other):   # only the target's own output is counted and kept
            self.assertEqual(self.classify(1, text), self.classify(1, killed))

    def test_a_goal_without_a_line(self):
        goal = {"name": "returns", "line": None, "statement": "x"}
        found = {"severity": "error", "target": "//good:lib", "step": "theorem", "message": "m", "goals": [goal]}
        with mock.patch.object(mutate.diag, "parse_rattle", return_value=[found]):
            self.assertEqual(self.classify(1, "text")[1], "goal returns : x")

    def test_any_other_failure_is_invalid(self):
        killed = self.HEAD + self.ERROR + self.GOAL
        other = killed.replace("//good:lib", "//dep:lib")
        for text in (self.GOAL, self.HEAD + self.GOAL, self.HEAD + self.ERROR, self.ERROR + self.GOAL, self.HEAD + self.ERROR + other,
                     killed.replace("theorem", "interface"), killed.replace("error:", "warning:"), "error: expected `;`", ""):
            self.assertEqual(self.classify(1, text)[0], "invalid", text)
        self.assertEqual(self.classify(37, killed)[0], "invalid")
        self.assertEqual(self.classify(0, "")[0], "survived")
        self.assertEqual(self.classify("timeout", "")[0], "timeout")

    def test_a_failure_of_another_target_alone_ends_the_run(self):
        other = (self.HEAD + self.ERROR + self.GOAL).replace("//good:lib", "//dep:lib")
        said = io.StringIO()
        with self.assertRaises(SystemExit) as end, redirect_stdout(said):
            self.classify(1, other)
        self.assertEqual(end.exception.code, 2)
        self.assertIn("//dep:lib", said.getvalue())

    def test_what_the_log_keeps_is_marked_where_it_is_cut(self):
        here = os.path.realpath(HERE)
        self.assertEqual(mutate.kept(f"at {here}/src/lib.rt", HERE), "at src/lib.rt")
        self.assertEqual(mutate.kept("x" * mutate.KEPT, HERE), "x" * mutate.KEPT)
        self.assertEqual(mutate.kept("x" * (mutate.KEPT + 7), HERE), "x" * mutate.KEPT + "\n[cut here: 7 more characters]")

    def test_sample_is_even_and_bounded(self):
        self.assertEqual(mutate.sample(list(range(10)), 3), [0, 3, 6])
        self.assertEqual(mutate.sample(list(range(2)), 5), [0, 1])



# A stand-in for bazel. The mode says how it behaves; a build of a copy without a mutant is accepted, except in the two
# modes that say otherwise. //good:lib and //good:second are in the package of the copy, //dep:lib is a crate that it uses,
# //user:lib is one that uses it.
STAND_IN = r'''
import json, os, re, sys
mode, first, args = os.environ["MODE"], os.environ["FIRST"], sys.argv[1:]
target = re.search(r"//[\w./-]+:[\w.-]+", args[-1]).group(0)
if args[0] == "aquery":
    if mode == "no-package":
        sys.exit("ERROR: no such package")
    if mode == "empty-query":
        sys.exit(print("{}"))
    actions = [{"targetId": 1, "mnemonic": "RattleTheorem"}]
    if target == "//good:unproved":   # it compiles, and a crate below it has a proof
        actions = [{"targetId": 1, "mnemonic": "RattleInterface"}, {"targetId": 2, "mnemonic": "RattleTheorem"}]
    wanted = re.search(r'inputs\("\^(.*?)\$"', args[-1])
    if wanted and not (target == "//good:lib" and re.fullmatch(wanted.group(1), "good/src/lib.rt")):
        actions = []
    sys.exit(print(json.dumps({"targets": [{"id": 1, "label": target}, {"id": 2, "label": "//dep:lib"}], "actions": actions})))
count = os.path.join(os.path.dirname(first), "count")
with open(count, "a") as f:
    f.write("x")
n = os.path.getsize(count)
with open("good/src/lib.rt") as f, open(first) as g:
    mutated = f.read() != g.read()
def say(text, code):
    sys.stderr.write(text)
    sys.exit(code)
def refuse(owner, code=1, head=True):
    line = "ERROR: %s/BUILD.bazel:3:15: Checking the theorem of %s failed: (Exit 1): rattle failed\n" % (os.getcwd(), owner)
    say((line if head else "") + "error: `f` has goals that its tactic doesn't prove\n  --> good/src/lib.rt:3:1\n"
        "    goal returns, line 4 : result = value\nfound 1 error\nERROR: Build did NOT complete successfully\n", code)
if mode == "replaced" and n == 2:
    os.rename("good", "was")
    os.makedirs("good/src")
    with open("good/src/lib.rt", "w") as f:
        f.write("foreign")
if mode.startswith("edit ") and n == 2:
    with open(os.path.join(os.path.dirname(first), mode[5:]), "a") as f:
        f.write("-- edited")
if mode == "quiet":
    say("INFO: nothing built\n", 0)
if mode == "all-refused" or mode == "all-refused-later" and n > 1 or mode == "last-refused" and n > 1 and not mutated:
    refuse("//good:lib")
if not mutated or mode == "accept":
    say("Target %s up-to-date:\n  bazel-bin/x\n" % target, 0)
if mode == "dependency":
    refuse("//dep:lib")
if mode == "crash":
    refuse("//good:lib", 37)
if mode == "crash-no-target":
    refuse("", 37, head=False)
if mode == "slow":
    import time
    time.sleep(60)
refuse("//good:lib")
'''

LIB = """#![targets("x86_64-linux")]

#[total]
pub fn f(value: u64) -> u64
    ensures { result ≡ value }
{
    value + 0
}
"""


class MutateRunTest(unittest.TestCase):
    """The script as a whole, with the stand-in. A checkout of its own has the crates `good` and `dep`."""

    def setUp(self):
        self.d = scratch()
        self.addCleanup(shutil.rmtree, self.d, True)
        self.module, self.log = os.path.join(self.d, "module"), os.path.join(self.d, "log.jsonl")
        self.crate, self.md = os.path.join(self.d, "checkout/good"), os.path.join(self.d, "report.md")
        for path, text in {"first": LIB, "checkout/MODULE.bazel": "", "checkout/good/src/lib.rt": LIB, "checkout/good/BUILD.bazel": "# good\n",
                           "checkout/good/specs/Lib.antt": "-- specs\n",
                           "checkout/dep/src/lib.rt": "// dep\n", "checkout/dep/BUILD.bazel": "# dep\n",
                           "module/MODULE.bazel": "", "module/dep/src/lib.rt": "// dep\n", "module/dep/BUILD.bazel": "# dep\n",
                           "bin/bazel": f"#!{sys.executable} -B\n{STAND_IN}"}.items():
            self.write(path, text)
        os.chmod(os.path.join(self.d, "bin/bazel"), 0o755)

    def write(self, path, text):
        path = os.path.join(self.d, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(text)

    def script(self, *args, mode="own"):
        env = dict(os.environ, PATH=os.path.join(self.d, "bin") + os.pathsep + os.environ["PATH"], MODE=mode, FIRST=os.path.join(self.d, "first"))
        return subprocess.run([sys.executable, "-B", os.path.join(TOOLS, "mutate.py"), *args], env=env, capture_output=True, text=True)

    def run_it(self, mode="own", target="//good:lib", subdir="good", extra=()):
        return self.script(self.crate, "--module", self.module, "--subdir", subdir, "--target", target, "--fn", "f",
                           "--report", self.md, "--log", self.log, *extra, mode=mode)

    def outcomes(self):
        if not os.path.exists(self.log):
            return []
        with open(self.log, encoding="utf-8") as fh:
            return [d["outcome"] for d in map(json.loads, fh) if "outcome" in d]

    def stopped(self, r, why):
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn(why, r.stdout + r.stderr)
        self.assertFalse(os.path.exists(self.md), "a report was written")

    def test_a_kill_and_a_survivor(self):
        for mode, outcome in (("own", "killed"), ("accept", "survived")):
            with self.subTest(mode):
                r = self.run_it(mode)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual(set(self.outcomes()), {outcome})
                self.assertFalse(os.path.exists(os.path.join(self.module, "good")), "the copy is left behind")
                os.unlink(self.log)

    def test_a_wrong_target_is_refused(self):
        for target, mode, why in (("//dep:lib", "accept", "a target of the copy"), ("//user:lib", "own", "a target of the copy"),
                                  ("//good", "own", "a target of the copy"), ("//good:unproved", "accept", "no theorem of its own"),
                                  ("//good:second", "accept", "does not read good/src/lib.rt"), ("//good:lib", "empty-query", "no theorem of its own"),
                                  ("//good:lib", "no-package", "no such package")):
            with self.subTest(target, mode=mode):
                self.stopped(self.run_it(mode, target), why)
                self.assertEqual(self.outcomes(), [])

    def test_a_refusal_of_something_else_is_no_kill(self):
        self.stopped(self.run_it("dependency"), "names a failure of //dep:lib and none of //good:lib")
        self.assertEqual(self.outcomes(), [])
        for mode in ("crash", "crash-no-target"):
            with self.subTest(mode):
                os.unlink(self.log)
                self.run_it(mode)
                self.assertEqual(set(self.outcomes()), {"invalid"})

    def test_a_build_of_nothing_is_no_survivor(self):
        self.stopped(self.run_it("quiet"), "without building //good:lib")

    def test_a_slow_build_is_a_timeout(self):
        self.assertEqual(self.run_it("slow", extra=("--timeout", "8", "--max", "1")).returncode, 0)
        self.assertEqual(self.outcomes(), ["timeout"])

    def test_no_report_if_the_unmutated_copy_is_refused(self):
        self.stopped(self.run_it("all-refused"), "baseline build failed")
        self.assertEqual(self.outcomes(), [])

    def test_no_report_if_the_restored_copy_is_refused(self):
        for mode in ("last-refused", "all-refused-later"):
            with self.subTest(mode):
                self.stopped(self.run_it(mode), "the restored copy does not build")
                r = self.script(self.crate, "--from-log", self.log, "--report", self.md)
                self.stopped(r, "not the log of one complete run")
                os.unlink(self.log)
                os.unlink(os.path.join(self.d, "count"))

    def test_no_report_without_a_mutant(self):
        text = LIB.replace("value + 0", "value").replace("-> u64", "-> Wide")
        self.write("checkout/good/src/lib.rt", text)
        self.write("first", text)
        self.stopped(self.run_it(), "no mutant")

    def test_a_source_that_changes_during_the_run_ends_it(self):
        self.stopped(self.run_it("edit checkout/good/specs/Lib.antt"), "a source changed during this run")
        os.unlink(self.log)
        shutil.rmtree(os.path.join(self.module, "dep"))   # a link: the module has the change too
        os.symlink("../checkout/dep", os.path.join(self.module, "dep"))
        os.unlink(os.path.join(self.d, "count"))
        self.stopped(self.run_it("edit checkout/dep/src/lib.rt"), "a source changed during this run")
        os.unlink(self.log)
        os.unlink(os.path.join(self.d, "count"))
        os.rename(os.path.join(self.d, "checkout"), os.path.join(self.d, ".checkout"))   # names that begin with a dot are not looked at
        self.write("MODULE.bazel", "")
        os.unlink(os.path.join(self.d, ".checkout/MODULE.bazel"))
        os.unlink(os.path.join(self.module, "dep"))
        self.crate = os.path.join(self.d, ".checkout/good")
        self.stopped(self.run_it("edit .checkout/good/specs/Lib.antt"), "a source changed during this run")

    def test_the_folders_of_the_module_are_those_of_the_crates_checkout(self):
        self.write("module/dep/src/lib.rt", "// another dep\n")
        self.stopped(self.run_it(), "is not that of the checkout")

    def test_a_folder_that_exists_is_left_alone(self):
        self.write("module/good/keep", "foreign")
        self.stopped(self.run_it(), "exists")
        self.assertEqual(os.listdir(os.path.join(self.module, "good")), ["keep"])

    def test_a_folder_that_takes_the_place_of_the_copy_is_left_alone(self):
        self.stopped(self.run_it("replaced"), "no longer the folder that this run made")
        with open(os.path.join(self.module, "good/src/lib.rt"), encoding="utf-8") as fh:
            self.assertEqual(fh.read(), "foreign")

    def test_no_copy_behind_a_link(self):
        os.makedirs(os.path.join(self.d, "elsewhere"))
        os.symlink("../elsewhere", os.path.join(self.module, "link"))
        self.stopped(self.run_it(subdir="link/good", target="//link/good:lib"), "is a symlink or behind one")
        self.assertEqual(os.listdir(os.path.join(self.d, "elsewhere")), [])

    def test_the_log_names_the_run_and_what_was_counted(self):
        self.assertEqual(self.run_it().returncode, 0)
        with open(self.log, encoding="utf-8") as fh:
            lines = [json.loads(ln) for ln in fh]
        run, rows, end = lines[0]["run"], lines[1:-1], lines[-1]["end"]
        self.assertEqual((run["crate"], run["target"]), (self.crate, "//good:lib"))
        self.assertEqual(sorted(run["sources"]), ["BUILD.bazel", "specs/Lib.antt", "src/lib.rt"])
        self.assertEqual(end, {"mutants": len(rows), "restored": 0})
        self.assertTrue(rows)
        for d in rows:
            self.assertEqual((d["target"], d["steps"], d["goals"]), ("//good:lib", ["theorem"], ["returns"]))
            self.assertIn("Checking the theorem of //good:lib failed", d["output"])
            self.assertIn("goal returns, line 4 : result = value", d["output"])
            self.assertNotIn(self.module, d["output"])
            self.assertRegex(d["output_sha256"], "^[0-9a-f]{64}$")

    def test_a_log_holds_one_run(self):
        self.assertEqual(self.run_it().returncode, 0)
        with open(self.log, "rb") as fh:
            first = fh.read()
        os.unlink(self.md)
        self.stopped(self.run_it("accept"), "a log holds one run")
        with open(self.log, "rb") as fh:
            self.assertEqual(fh.read(), first)

    def test_a_report_from_a_log(self):
        self.assertEqual(self.run_it().returncode, 0)
        with open(self.md, encoding="utf-8") as fh:
            live = fh.read()
        self.assertIn("Target: `//good:lib`", live)
        r = self.script(self.crate, "--from-log", self.log)
        self.assertEqual((r.returncode, r.stdout), (0, live))
        os.unlink(self.md)

        def refused(why, crate=self.crate, log=self.log):
            self.stopped(self.script(crate, "--from-log", log, "--report", self.md), why)
        refused(f"is of a run on {self.crate}, not on", crate=os.path.join(self.d, "checkout/dep"))
        with open(self.log, encoding="utf-8") as fh:
            lines = fh.readlines()
        self.assertGreater(len(lines), 3)
        for name, text in {"empty": [], "without its first line": lines[1:], "without its last line": lines[:-1], "a mutant less": lines[:1] + lines[2:],
                           "two runs": lines + lines, "no mutant": [lines[0], lines[-1]], "another target": [x.replace("//good:lib\", \"steps", "//dep:lib\", \"steps") for x in lines],
                           "a line cut": lines[:-1] + [lines[-1][:9]]}.items():
            with self.subTest(name):
                self.write("other.jsonl", "".join(text))
                refused("other.jsonl", log=os.path.join(self.d, "other.jsonl"))
        self.write("checkout/good/specs/Lib.antt", "-- another spec\n")   # not the file that was mutated
        refused("specs/Lib.antt")

    def test_the_logs_of_the_samples_name_no_run(self):
        old = os.path.join(TOOLS, "samples/mutate/concurrency.jsonl")
        self.stopped(self.script("concurrency", "--from-log", old, "--report", self.md), "not the log of one complete run")


if __name__ == "__main__":
    unittest.main()
