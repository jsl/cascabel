"""Record the SQLite fixture's actual step arguments without building an image."""
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest


class SQLiteFixture(unittest.TestCase):
    def test_unproved_build_defaults(self):
        script = Path(__file__).with_name("build-sqlite-fixture.sh")
        with tempfile.TemporaryDirectory() as folder:
            tools = Path(folder) / "build"
            tools.mkdir()
            compiler = tools / "rattle"
            compiler.write_text("""#!/bin/bash
printf '%q ' "$@"
echo
if [[ $1 == link ]]; then touch sqlite_fixture; fi
""")
            compiler.chmod(0o755)
            cc = tools / "cc"
            cc.write_text("#!/bin/sh\nexit 0\n")
            cc.chmod(0o755)
            env = dict(os.environ, RATTLE_CHECKOUT=folder, PATH=f"{tools}:{os.environ['PATH']}")
            calls = subprocess.check_output(["bash", script, folder], env=env, text=True)

        library = {"core", "os", "access", "global", "alloc", "heap", "std"}
        seen = set()
        for line in calls.splitlines():
            args = shlex.split(line)
            step = args[0]
            name = args[args.index("--crate-name") + 1]
            seen.add((step, name))
            source = step in ("interface", "bodies")
            for flag, enabled in (("--lossy-casts", source), ("--checks", source and name not in library)):
                values = [args[i + 1] for i, arg in enumerate(args) if arg == flag]
                self.assertEqual(values, [name] if enabled else [], (step, name, flag))
        for step in ("interface", "bodies"):
            for name in library | {"db_schema", "db_sqlite", "sqlite_fixture"}:
                self.assertIn((step, name), seen)
