"""Negative release checks, independent of live sockets or a running database."""
import copy
import hashlib
import io
import json
import subprocess
import unittest
from unittest.mock import Mock, patch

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
        return p.sqlite_sources(self.expected["web"]["rattle"])

    def foreign(self, verdicts=None, **changed):
        return p.foreign(verdicts=verdicts or copy.deepcopy(self.expected["sqlite"]["verdicts"]),
                         **dict(self.sources(), **changed))

    def test_inventory_roots_and_ffi(self):
        actual = self.inventory()
        self.assertEqual(actual["sqlite"]["fixture"]["builder_sha256"],
                         self.expected["sqlite"]["fixture"]["builder_sha256"],
                         "sqlite.fixture.builder_sha256 for build-sqlite-fixture.sh differs from expected.json")
        self.assertEqual(actual, self.expected)
        foreign = actual["sqlite"]["foreign"]
        self.assertEqual(len(foreign["declarations"]), 26)
        self.assertEqual(foreign["assumptions"],
                         sorted(p.AXIOM_PREFIX + name for name in foreign["declarations"]))
        self.assertEqual(sorted(actual["sqlite"]["verdicts"]), sorted(p.VERDICTS))
        sources = self.sources()
        app = sources["committed"]
        self.assertEqual(foreign["inventory_sha256"], hashlib.sha256(app).hexdigest())
        for target, graph in actual["sqlite"]["verdicts"].items():
            raw = sources.get("committed_check", app) if target == p.SQLITE_CHECK else app
            self.assertEqual(graph["foreign_verdict"],
                             {"sha256": hashlib.sha256(raw).hexdigest(), "symbols": foreign["assumptions"]})
        self.assertEqual(p.bind(self.expected, actual, self.done, {}, {}), list(p.CHECKS))

    def paired_verdicts(self, suffix=b""):
        sources = self.sources()
        body = sources["committed"]
        if "committed_check" in sources:
            body = p.verdict.body(body)
        body += suffix
        # Synthetic executables b"check" and b"sqlite_verdict" with identical clauses.
        check = b"executable: 5 bytes, hash 830cf17637260a674ad09c09cf41a23e\n" + body
        app = b"executable: 14 bytes, hash ff345377fa76374fa8273febdea4a416\n" + body
        verdicts = copy.deepcopy(self.expected["sqlite"]["verdicts"])
        for target, raw in ((p.SQLITE_CHECK, check), (p.SQLITE_VERDICT, app)):
            verdicts[target]["rattle"] = "9e57822798fe1ee3dd8db771fc9cd88ac631c053"
            verdicts[target]["foreign_verdict"]["sha256"] = hashlib.sha256(raw).hexdigest()
        return verdicts, app, check

    def test_each_sqlite_verdict_matches_its_full_inventory(self):
        verdicts, app, check = self.paired_verdicts()
        revision = verdicts[p.SQLITE_CHECK]["rattle"]
        web = dict(self.expected["web"], rattle=revision)
        store = dict(self.expected["store"], rattle=revision)
        with patch.dict(p.SQLITE_SOURCES, committed=Mock(read_bytes=lambda: app)), \
                patch.object(p, "CHECK_INVENTORY") as inventory:
            inventory.is_file.return_value = True
            inventory.read_bytes.return_value = check
            actual = p.inventory(web, store, self.expected["manifest"], verdicts)["sqlite"]
            self.assertEqual(actual["foreign"]["inventory_sha256"], hashlib.sha256(app).hexdigest())
            self.assertEqual(actual["verdicts"], verdicts)
            with self.assertRaisesRegex(ValueError, "different Rattle revisions"):
                p.inventory(web, dict(store, rattle=p.HEADERLESS_RATTLE), self.expected["manifest"], verdicts)
            inventory.is_file.return_value = False
            with self.assertRaisesRegex(ValueError, r"missing reviewed check\.verdict\.axioms"):
                p.inventory(web, store, self.expected["manifest"], verdicts)
        for target, other in ((p.SQLITE_CHECK, app), (p.SQLITE_VERDICT, check)):
            swapped = copy.deepcopy(verdicts)
            swapped[target]["foreign_verdict"]["sha256"] = hashlib.sha256(other).hexdigest()
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "changed assumptions"):
                self.foreign(verdicts=swapped, committed=app, committed_check=check)

    def test_sqlite_verdict_bodies_match_byte_for_byte(self):
        verdicts, app, check = self.paired_verdicts()
        for changed in (check + b"\n", check.replace(b"0 < stmt", b"0 <= stmt", 1)):
            # Even a matching full digest and all the right names cannot hide another body.
            verdicts[p.SQLITE_CHECK]["foreign_verdict"]["sha256"] = hashlib.sha256(changed).hexdigest()
            with self.assertRaisesRegex(ValueError, "different assumptions"):
                self.foreign(verdicts=verdicts, committed=app, committed_check=changed)

    def test_only_archived_sqlite_verdicts_can_be_headerless(self):
        verdicts, app, check = self.paired_verdicts()
        body = p.verdict.body(app)
        with self.assertRaisesRegex(ValueError, "missing reviewed"):
            self.foreign(verdicts=verdicts, committed=app, committed_check=None)
        for invalid in (body, b"invalid\n" + body, app.splitlines(keepends=True)[0] + check):
            verdicts[p.SQLITE_CHECK]["foreign_verdict"]["sha256"] = hashlib.sha256(invalid).hexdigest()
            with self.subTest(start=invalid[:60]), self.assertRaisesRegex(ValueError, "header|heading"):
                self.foreign(verdicts=verdicts, committed=app, committed_check=invalid)
        verdicts[p.SQLITE_VERDICT]["rattle"] = p.HEADERLESS_RATTLE
        with self.assertRaisesRegex(ValueError, "different Rattle revisions"):
            self.foreign(verdicts=verdicts, committed=app, committed_check=check)

    def test_archived_inventory_still_requires_the_conditional_heading(self):
        verdicts, app, _ = self.paired_verdicts()
        invalid = p.verdict.body(app).removeprefix(p.verdict.HEADING)
        for graph in verdicts.values():
            graph["rattle"] = p.HEADERLESS_RATTLE
            graph["foreign_verdict"]["sha256"] = hashlib.sha256(invalid).hexdigest()
        with self.assertRaisesRegex(ValueError, "expected one headerless SQLite inventory"):
            self.foreign(verdicts=verdicts, committed=invalid, committed_check=None)

    def test_matching_sqlite_verdicts_cannot_add_logical_axioms(self):
        verdicts, app, check = self.paired_verdicts(
            b"\nthis verdict is conditional: its proofs may use these axioms\n\nRattle.db_sqlite.Lemma.trust\n")
        with self.assertRaisesRegex(ValueError, "verdict lists logical axioms"):
            self.foreign(verdicts=verdicts, committed=app, committed_check=check)

    def test_build_and_inventory_failures_report_unavailable(self):
        for error in (subprocess.CalledProcessError(1, ["rattle", "--version"]), KeyError("targets"),
                      TypeError("invalid graph"), AttributeError("missing rule attribute"),
                      p.release.ET.ParseError("invalid query XML")):
            with self.subTest(error=error), patch.object(p, "run", side_effect=error), \
                    patch("sys.stderr", new_callable=io.StringIO) as stderr:
                self.assertEqual(p.main(), 2)
                self.assertEqual(stderr.getvalue(), f"Production evidence unavailable: {error}\n")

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
            symbols = verdicts[target]["foreign_verdict"]["symbols"]
            symbols.append(symbols[-1])
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "repeated"):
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
        changed = {}
        for name, raw in self.sources().items():
            if name in ("committed", "committed_check"):
                self.assertIn(clause, raw)
                changed[name] = raw.replace(clause, b"requires { 0 <= stmt }", 1)
        with self.assertRaisesRegex(ValueError, "changed assumptions"):
            self.foreign(**changed)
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
