"""The proof runner must preserve sibling trees even on early failure."""
from pathlib import Path
import subprocess
import tempfile
import unittest

import check_planted as runner
from unittest.mock import patch


class Ownership(unittest.TestCase):
    def test_failed_build_preserves_preexisting_tree(self):
        with tempfile.TemporaryDirectory() as root:
            package = Path(root) / "zip32"
            sentinel = package / "planted_tmp" / "sentinel"
            sentinel.parent.mkdir(parents=True)
            sentinel.write_text("keep")
            (package / "src").mkdir()
            (package / "src/lib.rt").write_text("before")
            (package / "planted.json").write_text(
                '[{"name":"example","file":"src/lib.rt","old":"before","new":"after"}]'
            )
            with patch.object(runner, "__file__", str(package / "scripts/check_planted.py")), \
                 patch.object(subprocess, "run", side_effect=OSError("stop")), \
                 self.assertRaisesRegex(OSError, "stop"):
                runner.main()
            self.assertEqual(sentinel.read_text(), "keep")
            self.assertEqual(list(package.glob("planted_tmp*")), [sentinel.parent])
