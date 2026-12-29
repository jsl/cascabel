"""Tests for tools/contracts. Run from the repository root:

    python3 -m unittest discover -s tools/contracts/tests -v

Inputs are the real crates of this repository (core, json, db/schema, examples/board) and two
fixtures under tests/fixtures (`weak`: one seeded misleading contract per lint check; `good`:
nothing to flag). Temporary files go under tools/contracts/.tmp (or $CONTRACT_TOOLS_TMP),
never /tmp. No test runs Bazel; mutate's builds are exercised with a fake build function.
"""

import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout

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

    def test_classify(self):
        killed = "error: `x` has goals that its tactic doesn't prove\n    goal returns, line 3 : ⟦result ≡ 1⟧"
        self.assertEqual(mutate.classify(1, killed)[:1], ("killed",))
        self.assertEqual(mutate.classify(1, killed)[2], ["contract"])
        loop = "    goal loop-b-init, line 150 : is_valid_name.loop-b {}"
        self.assertEqual(mutate.classify(1, loop)[2], ["proof"])
        ovf = "    goal overflow_add-i, line 9 : (i + 1) < 2 ^ 64"
        self.assertEqual(mutate.classify(1, ovf)[2], ["safety"])
        self.assertEqual(mutate.classify(1, "    goal loop-i-smaller, line 455 : (m)")[2], ["totality"])
        self.assertEqual(mutate.classify(1, loop)[3], ["loop-b-init"])
        self.assertEqual(mutate.classify(0, "")[0], "survived")
        self.assertEqual(mutate.classify(1, "error: expected `;`")[0], "invalid")
        self.assertEqual(mutate.classify("timeout", "")[0], "timeout")

    def test_sample_is_even_and_bounded(self):
        self.assertEqual(mutate.sample(list(range(10)), 3), [0, 3, 6])
        self.assertEqual(mutate.sample(list(range(2)), 5), [0, 1])


if __name__ == "__main__":
    unittest.main()
