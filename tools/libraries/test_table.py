import io
import json
import unittest
from contextlib import redirect_stdout
from unittest.mock import patch

import table


class TestedCounts(unittest.TestCase):
    def test_agent_checks_exclude_failures_and_totals(self):
        fields = {
            "selfcheck_binaries": 2,
            "selfcheck_checks": 20,
            "selfcheck_failed": 3,
            "must_not_compile_refused": 7,
            "must_not_compile_total": 8,
            "must_not_compile_unchecked": 1,
            "planted_refused": 4,
            "planted_total": 5,
        }
        self.assertEqual(table.tested({"tested": fields}), (20, 7, 4))

    def test_main_prints_recorded_checks_and_both_refusal_counts(self):
        library = ("sample", "Sample", "nothing", ["//sample:sample"], "none")
        status = {"tested": {"selfcheck_checks": 1234, "must_not_compile_refused": 7, "planted_refused": 4}}
        with (
            patch.object(table, "LIBRARIES", [library]),
            patch("sys.argv", ["table.py", "verify.md"]),
            patch("builtins.open", side_effect=[io.StringIO(), io.StringIO(json.dumps(status))]),
            redirect_stdout(io.StringIO()) as output,
        ):
            table.main()
        self.assertIn("| 1,234 checks; 7 must-not-compile refused; 4 planted bugs refused |", output.getvalue())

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
                    (None, 4, None),
                )

    def test_explicit_zero_takes_precedence_over_a_legacy_count(self):
        self.assertEqual(
            table.tested({"tested": {"must_not_compile_refused": 0, "broken_refused": 4}}),
            (None, 0, None),
        )

    def test_unrecorded_refusal_count_is_absent(self):
        self.assertEqual(table.tested({}), (None, None, None))
        self.assertEqual(
            table.tested({"tested": {"must_not_compile_total": 5, "must_not_compile_unchecked": 3}}),
            (None, None, None),
        )

    def test_selfcheck_binaries_are_metadata(self):
        for fields, checks in (
            ({"selfcheck_binaries": 2, "selfcheck_checks": 20}, 20),
            ({"selfcheck_binaries": 2, "selfcheck_checks": 0}, 0),
            ({"selfcheck_binaries": 2}, None),
        ):
            with self.subTest(fields=fields):
                self.assertEqual(table.tested({"tested": fields}), (checks, None, None))

    def test_legacy_selfchecks_include_individual_runs(self):
        fields = {"testkit_check": {"passed": 74}, "board_kit": {"passed": 98}, "reference_lines": 150}
        fields["checks_total"] = 172  # Already counted in the two runs.
        self.assertEqual(table.tested({"tested": fields}), (172, None, None))

    def test_agent_planted_refusals_are_independent_of_total(self):
        for fields, planted in (
            ({"planted_refused": 4, "planted_total": 5}, 4),
            ({"planted_refused": 0, "planted_total": 5, "planted_bugs": {"refused": 4}}, 0),
            ({"planted_total": 5}, None),
        ):
            with self.subTest(fields=fields):
                self.assertEqual(table.tested({"tested": fields})[2], planted)

    def test_legacy_planted_refusals(self):
        for status, planted in (
            ({"planted_bugs_refused": 5}, 5),
            ({"tested": {"mutants_refused": 4}}, 4),
            ({"tested": {"planted_bugs_refused_by_verified_build": 3}}, 3),
            ({"tested": {"planted_bugs": {"refused": 0, "accepted": 2}}}, 0),
            ({"tested": {"planted_bugs": "1 of 2 refused"}}, 1),
            ({"tested": {"planted_bugs": "none run"}}, None),
        ):
            with self.subTest(status=status):
                self.assertEqual(table.tested(status)[2], planted)
