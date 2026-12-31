import unittest

import table


class TestedCounts(unittest.TestCase):
    def test_agent_refusals_are_independent_of_total_and_unchecked(self):
        fields = [
            ("selfcheck_checks", 20),
            ("must_not_compile_refused", 7),
            ("must_not_compile_total", 8),
            ("must_not_compile_unchecked", 0),
        ]
        self.assertEqual(table.tested({"tested": dict(fields)}), (20, 7, None))
        self.assertEqual(table.tested({"tested": dict(reversed(fields))}), (20, 7, None))

    def test_library_script_refusal_fields(self):
        for key in ("broken_demos_refused", "broken_refused", "must_not_compile"):
            with self.subTest(key=key):
                self.assertEqual(
                    table.tested({"tested": {key: 4, "must_not_compile_total": 5}}),
                    (0, 4, None),
                )

    def test_explicit_zero_takes_precedence_over_a_legacy_count(self):
        self.assertEqual(
            table.tested({"tested": {"must_not_compile_refused": 0, "broken_refused": 4}}),
            (0, 0, None),
        )

    def test_unrecorded_refusal_count_is_absent(self):
        self.assertEqual(table.tested({}), (0, None, None))
        self.assertEqual(
            table.tested({"tested": {"must_not_compile_total": 5, "must_not_compile_unchecked": 3}}),
            (0, None, None),
        )
