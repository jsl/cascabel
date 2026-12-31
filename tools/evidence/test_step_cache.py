import unittest

import check
import metadata


COMPILER = "bazel-out/k8-fastbuild/bin/external/rattle+/rattle"
SCRIPT = f'exec bash external/rattle+/bazel/step_cache.sh {COMPILER} "$@"'
WRAPPER = ["/bin/bash", "-c", SCRIPT, ""]


class StepCacheTests(unittest.TestCase):
    def test_wrapped_and_direct_proofs_report_the_same_exceptions(self):
        for prefix in (WRAPPER, ["/bin/bash", "-c", SCRIPT.replace("k8-fastbuild", "k8-opt"), ""],
                       [COMPILER], ["rattle"]):
            graph = {"targets": [{"id": 1, "label": "//app:app"}], "actions": [
                {"targetId": 1, "mnemonic": "RattleTheorem",
                 "arguments": prefix + ["theorem", "--crate-name", "app", "--unproved-module", "store",
                                        "--sliced", "--then-typing", "--untracked"]},
                {"targetId": 1, "mnemonic": "RattleVerdict",
                 "arguments": prefix + ["verdict", "--crate-name", "app", "--axiom=ffi"]},
            ]}
            with self.subTest(prefix=prefix):
                self.assertEqual(metadata.proof_actions(graph)[2], {
                    "//app:app": {"--unproved-module": {"store"}, "--axiom": {"ffi"}},
                })

    def test_direct_proofs_require_the_same_compiler_as_wrapped_proofs(self):
        for compiler in ("", "/bin/sh", "other/rattle", COMPILER.replace("rattle+", "other+"),
                         COMPILER.replace("k8-fastbuild", "../other")):
            for command in ("theorem", "verdict"):
                with self.subTest(compiler=compiler, command=command), self.assertRaises(ValueError):
                    check.theorem_flags([compiler, command, "--crate-name", "app"], command)

    def test_only_the_pinned_wrapper_can_forward_arguments(self):
        for prefix in (
            ["/bin/sh", "-c", SCRIPT, ""],
            ["/bin/bash", "-x", SCRIPT, ""],
            ["/bin/bash", "-c", SCRIPT, "other"],
            WRAPPER[:-1],
            ["/bin/bash", "-c", SCRIPT.replace("step_cache.sh", "checked.sh"), ""],
            ["/bin/bash", "-c", SCRIPT.replace(COMPILER, "other/rattle"), ""],
            ["/bin/bash", "-c", SCRIPT.replace("k8-fastbuild", "../other"), ""],
            ["/bin/bash", "-c", SCRIPT.replace('"$@"', '"$*"'), ""],
            ["/bin/bash", "-c", SCRIPT + " --axiom hidden", ""],
        ):
            with self.subTest(prefix=prefix), self.assertRaises(ValueError):
                check.theorem_flags(prefix + ["theorem", "--crate-name", "app"])

    def test_partial_proofs_and_mir_outputs_cannot_count_as_full_actions(self):
        for prefix in (WRAPPER, [COMPILER]):
            for command, options in (("theorem", ["--only", "first"]), ("theorem", ["--trial"]),
                                     ("theorem", ["--no-callees"]), ("verdict", ["--mir"]),
                                     ("verdict", ["--unproved"])):
                args = prefix + [command, "--crate-name", "app", "--output", "out"] + options
                with self.subTest(prefix=prefix, options=options), self.assertRaises(ValueError):
                    check.theorem_flags(args, command)

    def test_wrapped_command_and_flag_checks_still_apply(self):
        for args in ([], ["verdict", "--crate-name", "app"], ["theorem", "--crate-name"],
                     ["theorem", "--crate-name", ""], ["theorem", "--crate-name", "app", "--axiom"],
                     ["theorem", "--crate-name", "app", "--unproved-module", "--then-typing"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                check.theorem_flags(WRAPPER + args)
