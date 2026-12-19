"""Negative release checks, independent of live sockets or a running database."""
import copy
import json
import unittest

import production as p


class ProductionChecks(unittest.TestCase):
    def setUp(self):
        self.expected = json.loads((p.APP/"expected.json").read_text())
        self.observed = copy.deepcopy(self.expected)
        self.done = list(p.CHECKS[:-1])

    def inventory(self, web=None, verdicts=None):
        return p.inventory(web or self.expected["web"], self.expected["store"],
                           self.expected["manifest"],
                           verdicts or self.expected["sqlite"]["verdicts"])

    def sources(self):
        return {name: path.read_bytes() for name, path in p.SQLITE_SOURCES.items()}

    def foreign(self, verdicts=None, **changed):
        return p.foreign(verdicts=verdicts or copy.deepcopy(self.expected["sqlite"]["verdicts"]),
                         **dict(self.sources(), **changed))

    def test_inventory_roots_and_ffi(self):
        actual = self.inventory()
        self.assertEqual(actual, self.expected)
        foreign = actual["sqlite"]["foreign"]
        self.assertEqual(len(foreign["declarations"]), 26)
        self.assertEqual(foreign["assumptions"],
                         sorted(p.AXIOM_PREFIX + name for name in foreign["declarations"]))
        self.assertEqual(sorted(actual["sqlite"]["verdicts"]), sorted(p.VERDICTS))
        for graph in actual["sqlite"]["verdicts"].values():
            self.assertEqual(graph["foreign_verdict"],
                             {"sha256": foreign["inventory_sha256"], "symbols": foreign["assumptions"]})
        self.assertEqual(p.bind(self.expected, actual, self.done, {}, {}), list(p.CHECKS))

    def test_fixture_keeps_its_tested_only_label(self):
        # The harness runs an --unproved image on the system library. It has no verdict of its
        # own, and is not one of the two executables that have a conditional one.
        fixture = self.inventory()["sqlite"]["fixture"]
        self.assertEqual(fixture["assurance"], "tested only, no binary verdict")
        self.assertIn("system", fixture["library"])
        builder = (p.check.HERE/"build-sqlite-fixture.sh").read_text()
        self.assertIn("link --unproved", builder)
        self.assertIn("db/sqlite/c/cascabel_sqlite.c", builder)
        self.assertFalse(any("production_evidence" in target for target in p.VERDICTS))
        changed = copy.deepcopy(self.expected)
        changed["sqlite"]["fixture"]["assurance"] = "conditional verdict"
        with self.assertRaisesRegex(ValueError, "unreviewed sqlite"):
            p.bind(self.expected, changed, self.done, {}, {})

    def test_strict_web_verdict_is_kept(self):
        web = copy.deepcopy(self.expected["web"])
        web["proof_targets"][p.WEB]["kind"] = "_conditional_binary"
        with self.assertRaisesRegex(ValueError, "strict web verdict"):
            self.inventory(web=web)
        web = copy.deepcopy(self.expected["web"])
        web["exceptions"][p.WEB] = {"--axiom": self.expected["sqlite"]["foreign"]["assumptions"]}
        with self.assertRaisesRegex(ValueError, "unexpected axiom"):
            self.inventory(web=web)

    def test_missing_sqlite_assumption(self):
        bzl = self.sources()["bzl"]
        line = b'    "db_sqlite::ffi::cascabel_sqlite_step",\n'
        self.assertEqual(bzl.count(line), 1)
        with self.assertRaisesRegex(ValueError, "without a reviewed assumption.*cascabel_sqlite_step"):
            self.foreign(bzl=bzl.replace(line, b""))
        ffi = self.sources()["ffi"] + b"\nunsafe extern \"C\" {\n    pub safe fn sqlite3_unreviewed() -> c_int;\n}\n"
        with self.assertRaisesRegex(ValueError, "without a reviewed assumption.*sqlite3_unreviewed"):
            self.foreign(ffi=ffi)
        for target in p.VERDICTS:
            verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
            verdicts[target]["foreign_verdict"]["symbols"].remove("db_sqlite::ffi::cascabel_sqlite_step")
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "missing assumptions"):
                self.foreign(verdicts=verdicts)
        verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
        verdicts.pop(p.VERDICTS[0])
        with self.assertRaisesRegex(ValueError, "verdict roots"):
            self.foreign(verdicts=verdicts)

    def test_unexpected_sqlite_assumption(self):
        bzl = self.sources()["bzl"]
        line = b'    "db_sqlite::ffi::cascabel_sqlite_step",\n'
        for extra, message in ((b'    "db_sqlite::ffi::sqlite3_exec",\n', "without an import"),
                               (b'    "db_sqlite::ffi::*",\n', "not one named import"),
                               (b'    "Rattle.db_sqlite.Lemma.trust",\n', "not one named import"),
                               (line, "repeated")):
            with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, message):
                self.foreign(bzl=bzl.replace(line, line + extra))
        for target in p.VERDICTS:
            verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
            verdicts[target]["foreign_verdict"]["symbols"].append("db_sqlite::ffi::sqlite3_exec")
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "unexpected assumptions"):
                self.foreign(verdicts=verdicts)
            verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
            verdicts[target]["exceptions"]["//db/sqlite:db_sqlite"] = {"--axiom": ["extra"]}
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "other than SQLITE_AXIOMS"):
                self.foreign(verdicts=verdicts)
            verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
            verdicts[target]["proof_targets"][target]["kind"] = "_binary"
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "not a conditional verdict"):
                self.foreign(verdicts=verdicts)

    def test_changed_sqlite_assumption(self):
        reviewed = self.expected["sqlite"]["foreign"]
        # A verdict generated from other clauses has another digest, with the same names.
        for target in p.VERDICTS:
            verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
            verdicts[target]["foreign_verdict"]["sha256"] = "0" * 64
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "changed assumptions"):
                self.foreign(verdicts=verdicts)
        clause = b"requires { 0 < stmt }"
        committed = self.sources()["committed"]
        self.assertIn(clause, committed)
        with self.assertRaisesRegex(ValueError, "changed assumptions"):
            self.foreign(committed=committed.replace(clause, b"requires { 0 <= stmt }", 1))
        # A changed declaration, shim or list is new evidence even when every name agrees.
        for name, field in (("ffi", "ffi_sha256"), ("shim", "shim_sha256"), ("bzl", "axioms_sha256")):
            actual = self.foreign(**{name: self.sources()[name] + b"\n"})
            self.assertNotEqual(actual[field], reviewed[field])
            changed = copy.deepcopy(self.expected)
            changed["sqlite"]["foreign"] = actual
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "unreviewed sqlite"):
                p.bind(self.expected, changed, self.done, {}, {})

    def test_drift_is_rejected(self):
        for key in ("web", "store", "sqlite", "manifest", "checks"):
            with self.subTest(key=key):
                changed = copy.deepcopy(self.expected)
                if key in ("web", "store"):
                    changed[key]["contract_locks"].pop("authz")
                elif key == "sqlite":
                    changed[key]["foreign"]["declarations"].append("unreviewed")
                else:
                    changed[key].pop()
                with self.assertRaises(ValueError):
                    p.bind(self.expected, changed, self.done, {}, {})

    def test_incomplete_probes_and_binary_change(self):
        for name in self.done:
            with self.subTest(name=name), self.assertRaises(ValueError):
                p.bind(self.expected, self.observed, [n for n in self.done if n != name], {}, {})
        for field in ("revision", "web_sha256", "sqlite_fixture_sha256", "sqlite_library_sha256",
                      "sqlite_shim_sha256", "sqlite_ffi_sha256"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                p.bind(self.expected, self.observed, self.done, {field: "a"}, {field: "b"})

    def test_new_assumptions_and_layer_reversal(self):
        web = self.observed["web"]
        web["exceptions"][p.WEB] = {"--axiom": ["extra"]}
        with self.assertRaisesRegex(ValueError, "axiom"):
            self.inventory(web=web)
        web["proof_targets"]["//core:cascabel_core"]["requires"].append("//server:cascabel")
        with self.assertRaisesRegex(ValueError, "layer"):
            p.layers(web)
