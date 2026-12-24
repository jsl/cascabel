"""Static findings must be stable and must never imply a build verdict."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import diff
import proof_lint


class ProofLintTests(unittest.TestCase):
    def scan(self, text, rev='one'):
        with tempfile.TemporaryDirectory(dir=diff.scratch_root()) as directory:
            root = Path(directory)
            (root / 'src').mkdir()
            (root / 'src/lib.rt').write_text(text)
            return proof_lint.analyze(root, 'sample', rev)

    def test_stability(self):
        src = 'pub fn f() -> bool { true }'
        result = self.scan(src)
        self.assertEqual(result, self.scan(src))
        self.assertIsNone(result['proof_verdict'])
        issue = result['findings'][0]
        self.assertEqual(issue['check_name'], 'missing-contract')
        moved = self.scan('\n' + src, 'two')['findings'][0]
        self.assertEqual(issue['fingerprint'], moved['fingerprint'])
        self.assertNotEqual(issue['line'], moved['line'])

    def test_partial(self):
        result = self.scan('pub fn f(x: usize) -> usize requires { x > 0 } { x }')
        self.assertIn('precondition-only', [i['check_name'] for i in result['findings']])
        result = self.scan('#![dialect(Rust)]\npub fn f() {}')
        self.assertFalse(result['known_denominators'])
        self.assertEqual(result['findings'][0]['check_name'], 'rust-dialect')

    def test_symlink(self):
        with tempfile.TemporaryDirectory(dir=diff.scratch_root()) as directory:
            root = Path(directory)
            (root / 'src').symlink_to(root)
            with self.assertRaises(ValueError):
                proof_lint.analyze(root, 'sample', 'one')
