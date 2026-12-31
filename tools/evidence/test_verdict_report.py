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
        temporary = tempfile.TemporaryDirectory(prefix=".sqlite report ", dir=check.ROOT)
        self.root = Path(self.enterContext(temporary))
        self.bin = self.root / "bazel-out/k8-fastbuild/bin"
        self.trace = self.root / "trace"
        self.script = "db/sqlite/scripts/verdict-report.sh"
        for file in (self.script, "MODULE.bazel", "tools/evidence/verdict.py", "db/sqlite/BUILD.bazel",
                     "db/sqlite/axioms.bzl", "db/sqlite/c/cascabel_sqlite.c"):
            (self.root / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(check.ROOT / file, self.root / file)
        vendor = self.root / "db/sqlite/vendor"
        vendor.mkdir()
        (vendor / "sqlite3.c").touch()
        (vendor / "sqlite3.h").touch()
        bazel = self.root / "bazel"
        bazel.write_text("""#!/bin/sh
case "$1" in
    build) echo "$OUTPUT" >&2 ;;
    info) echo "$BIN" ;;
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
            program.with_suffix(".verdict.axioms").write_bytes(header + body)
            self.output += f"Target //{target} up-to-date:\n  {program}\n  {program}.verdict.axioms\n"

    def report(self, output, *args):
        self.trace.unlink(missing_ok=True)
        return subprocess.run(["bash", self.script, *args], cwd=self.root, capture_output=True, text=True,
                              env={"PATH": "/usr/bin:/bin", "BAZEL": str(self.root / "bazel"), "OUTPUT": output,
                                   "BIN": str(self.bin), "SCRATCH": str(self.root / "scratch"), "TRACE": str(self.trace)})

    def test_report_uses_only_the_outputs_bazel_built(self):
        for output, args in [(self.output, []), (self.output.replace(str(self.bin), "bazel-bin"), ["--check"])]:
            result = self.report(output, *args)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.trace.read_text(), "ran\n" * 3)
        # Leave the passing outputs in place. A different configuration or
        # a missing target must stop the script before either program runs.
        for case, output in (
            ("other configuration", self.output.replace("k8-fastbuild", "k8-opt")),
            ("missing target", self.output.replace("Target //db/query:db_query up-to-date:", "")),
            ("mixed configurations", self.output.replace("k8-fastbuild/bin/db/sqlite/check",
                                                         "k8-opt/bin/db/sqlite/check")),
        ):
            for args in ([], ["--check"]):
                with self.subTest(case=case, args=args):
                    result = self.report(output, *args)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("Bazel did not report", result.stderr)
                    self.assertFalse(self.trace.exists())
