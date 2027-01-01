"""Exercise the SQLite report with a fake Bazel and two shell programs."""

from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import check
import verdict


class VerdictReportTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix=".sqlite report ")
        self.root = Path(self.enterContext(temporary))
        self.base = self.root / "output base"
        self.bin = self.base / "bazel-out/k8-fastbuild/bin"
        self.trace = self.root / "trace"
        self.script = "db/sqlite/scripts/verdict-report.sh"
        for file in (self.script, "tools/evidence/check.py", "tools/evidence/verdict.py", "db/sqlite/BUILD.bazel",
                     "db/sqlite/axioms.bzl", "db/sqlite/c/cascabel_sqlite.c"):
            (self.root / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(check.ROOT / file, self.root / file)

        self.repo = self.root / "upstream"
        checkout = self.repo / "rattle"
        (checkout / "build").mkdir(parents=True)
        (checkout / "build/rattle").touch(mode=0o700)
        (self.repo / ".gitignore").write_text("rattle/build/\n")

        def git(*args):
            return subprocess.check_output(["git", "-C", self.repo, *args], text=True).strip()

        git("init", "-q")
        git("add", ".gitignore")
        git("-c", "user.name=Test", "-c", "user.email=test@example.org",
            "commit", "--no-gpg-sign", "-qm", "fixture")
        self.revision = git("rev-parse", "HEAD")
        (self.root / "MODULE.bazel").write_text(f'    commit = "{self.revision}",\n')
        (self.base / "external").mkdir(parents=True)
        (self.base / "external/rattle+").symlink_to(checkout)

        vendor = self.root / "db/sqlite/vendor"
        vendor.mkdir()
        (vendor / "sqlite3.c").touch()
        (vendor / "sqlite3.h").touch()
        bazel = self.root / "bazel"
        bazel.write_text("""#!/bin/sh
case "$1 $2" in
    "build "*) echo "$OUTPUT" >&2; exit "$BUILD_STATUS" ;;
    "info bazel-bin") echo "$BIN" ;;
    "info output_base") echo "$BASE" ;;
    *) exit 2 ;;
esac
""")
        bazel.chmod(0o700)
        (self.root / "bazel-bin").symlink_to(self.bin)
        self.output = f"""Target //db/sqlite:db_sqlite up-to-date:
  {self.bin}/db/sqlite/db_sqlite.typing
  {self.bin}/db/query/db_query.typing
Target //db/query:db_query up-to-date:
  {self.bin}/db/query/db_query.typing
"""
        body = (check.ROOT / "db/sqlite/verdict/sqlite_verdict.verdict.axioms").read_bytes()
        if not body.startswith(verdict.HEADING):
            body = verdict.body(body)
        self.inventories = []
        # Fixed header vectors for the two shell scripts below.
        for target, message, digest in (
            ("db/sqlite/verdict:sqlite_verdict", "opened", "78a8ea14f346edf284527c5424876513"),
            ("db/sqlite/check:check", "self-check: all passed (1 checks)", "b2218be16669faa4ba3e2e1c03a2e667"),
        ):
            path = target.replace(":", "/")
            program = self.bin / path
            (self.root / path).parent.mkdir()
            program.parent.mkdir(parents=True)
            code = f"""#!/bin/sh
echo ran >> "$TRACE"
echo '{message}'
""".encode()
            program.write_bytes(code)
            program.chmod(0o700)
            header = f"executable: {len(code)} bytes, hash {digest}\n".encode()
            inventory = program.with_suffix(".verdict.axioms")
            inventory.write_bytes(header + body)
            self.inventories.append(inventory)
            self.output += f"Target //{target} up-to-date:\n  {program}\n  {program}.verdict.axioms\n"

    def report(self, output, *args, build_status=0):
        self.trace.unlink(missing_ok=True)
        return subprocess.run(["bash", self.script, *args], cwd=self.root, capture_output=True, text=True,
                              env={"PATH": "/usr/bin:/bin", "BAZEL": str(self.root / "bazel"), "OUTPUT": output,
                                   "BUILD_STATUS": str(build_status), "BIN": str(self.bin), "BASE": str(self.base),
                                   "SCRATCH": str(self.root / "scratch"), "TRACE": str(self.trace)})

    def test_report_uses_only_the_outputs_bazel_built(self):
        for output, args in [(self.output, []), (self.output.replace(str(self.bin), "bazel-bin"), ["--check"])]:
            result = self.report(output, *args)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.trace.read_text(), "ran\n" * 3)
        # Leave the passing outputs in place. A different configuration or
        # a missing target must stop the script before either program runs.
        app_inventory = f"  {self.inventories[0]}\n"
        without_app_inventory = self.output.replace(app_inventory, "")
        for case, output in (
            ("other configuration", self.output.replace("k8-fastbuild", "k8-opt")),
            ("missing target", self.output.replace("Target //db/query:db_query up-to-date:", "")),
            ("unreported application inventory", without_app_inventory),
            ("application inventory only under check", without_app_inventory + app_inventory),
            ("unreported check inventory", self.output.replace(f"  {self.inventories[1]}\n", "")),
            ("mixed configurations", self.output.replace("k8-fastbuild/bin/db/sqlite/check",
                                                         "k8-opt/bin/db/sqlite/check")),
        ):
            for args in ([], ["--check"]):
                with self.subTest(case=case, args=args):
                    result = self.report(output, *args)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("Bazel did not report", result.stderr)
                    self.assertFalse(self.trace.exists())

    def assert_stopped(self, message, build_status=0):
        report = self.root / "db/sqlite/VERDICT.txt"
        report.unlink(missing_ok=True)
        result = self.report(self.output, build_status=build_status)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertFalse(self.trace.exists())
        self.assertFalse(report.exists())

    def test_failed_build_even_with_all_outputs(self):
        self.assert_stopped("bazel build failed (exit 7)", build_status=7)

    def test_bazel_bin_cannot_resolve_outside_the_output_base(self):
        outside = self.root / "other bin"
        self.bin.rename(outside)
        self.bin.symlink_to(outside)
        self.assert_stopped("bazel-bin is outside output_base")

    def test_failed_self_check_even_with_a_passing_summary(self):
        program = self.bin / "db/sqlite/check/check"
        program.write_bytes(program.read_bytes() + b"exit 7\n")
        suite = self.inventories[1]
        header = b"executable: 79 bytes, hash 345a671f2a1bb581d2d31ea7e42461a6\n"
        suite.write_bytes(header + verdict.body(suite.read_bytes()))
        result = self.report(self.output)
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertIn("db/sqlite/check/check failed (exit 7)", result.stderr)
        self.assertEqual(self.trace.read_text(), "ran\n" * 3)
        self.assertFalse((self.root / "db/sqlite/VERDICT.txt").exists())

    def test_report_checks_the_rattle_checkout_selected_by_bazel(self):
        result = self.report(self.output)
        self.assertEqual(result.returncode, 0, result.stderr)
        report = self.root / "db/sqlite/VERDICT.txt"
        self.assertIn(f"Rattle (MODULE.bazel pin): {self.revision}\n", report.read_text())
        (self.repo / "extra").touch()
        for args in ([], ["--check"]):
            with self.subTest(args=args):
                report.write_bytes(b"preserve\n")
                result = self.report(self.output, *args)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("cannot verify Rattle checkout", result.stderr)
                self.assertFalse(self.trace.exists())
                self.assertEqual(report.read_bytes(), b"preserve\n")
        (self.repo / "extra").unlink()
        (self.root / "MODULE.bazel").write_text('    commit = "' + "0" * 40 + '",\n')
        self.assert_stopped("cannot verify Rattle checkout")

    def test_each_inventory_must_match_its_executable_before_either_runs(self):
        app, suite = self.inventories
        for path, other in ((app, suite), (suite, app)):
            original = path.read_bytes()
            with self.subTest(inventory=path.name):
                path.write_bytes(other.read_bytes())
                self.assert_stopped("verdict executable size or hash mismatch")
            path.write_bytes(original)

    def test_inventory_bodies_must_agree_byte_for_byte(self):
        _, suite = self.inventories
        data = suite.read_bytes()
        clause = b"requires { 0 < stmt }"
        self.assertIn(clause, data)
        suite.write_bytes(data.replace(clause, b"requires { 0 <= stmt }", 1))
        self.assert_stopped("rest on different axioms")

    def test_both_inventories_must_list_each_sqlite_axiom_once(self):
        app, suite = self.inventories
        body = verdict.body(app.read_bytes())
        headers = [path.read_bytes().removesuffix(body) for path in self.inventories]
        heading, first, second, rest = body.split(b"\n\n", 3)
        reordered = b"\n\n".join((heading, second, first, rest))
        for case, changed, message in (
            ("logical", body + b"\nits proofs may use these axioms\n", "lists logical axioms"),
            ("missing", body.replace(first, b"", 1), "differ from SQLITE_AXIOMS"),
            ("duplicate", body + b"\n" + first + b"\n", "differ from SQLITE_AXIOMS"),
            ("wrong path", body.replace(b"db_sqlite::ffi::", b"other::ffi::", 1), "differ from SQLITE_AXIOMS"),
        ):
            with self.subTest(case=case):
                for path, header in zip(self.inventories, headers):
                    path.write_bytes(header + changed)
                self.assert_stopped(message)
        # Order must agree between programs, but need not match axioms.bzl.
        app.write_bytes(headers[0] + reordered)
        suite.write_bytes(headers[1] + body)
        self.assert_stopped("rest on different axioms")
        suite.write_bytes(headers[1] + reordered)
        result = self.report(self.output)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.trace.read_text(), "ran\n" * 3)

    def test_check_reports_each_stale_file_without_rewriting_it(self):
        result = self.report(self.output)
        self.assertEqual(result.returncode, 0, result.stderr)
        for file in [Path("db/sqlite/VERDICT.txt"), *(path.relative_to(self.bin) for path in self.inventories)]:
            path = self.root / file
            original = path.read_bytes()
            with self.subTest(file=file):
                path.write_bytes(b"stale\n")
                result = self.report(self.output, "--check")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"{file} is stale", result.stderr)
                self.assertEqual(path.read_bytes(), b"stale\n")
            path.write_bytes(original)
