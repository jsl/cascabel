"""Stand-in tests for proved-build.sh, log-source pairing, overlapping writers, and proof consumers.

    python3 -B -m unittest discover -s tools/evidence -p test_proved_build.py

Runs on disposable copies under $TMPDIR with a local stand-in Bazel first on PATH so no real Bazel
or Rattle build is ever started. Proves nothing; verifies build-step evidence and race invariants.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# Stand-in for Bazel. MODE is read from $BIN/mode:
#   ok                 : honest success (Target ... up-to-date + Build completed successfully, exit 0)
#   good               : unchanged -> ok; mutated -> refused proof (+ found 1 error, exit 1)
#   fail_after_summary : prints up-to-date + Build completed successfully, then exits 37
#   exitline           : prints "exit=0" + success lines, then exits 37
#   once               : first build prints "exit=0" + exits 37; later builds succeed
#   fail               : generic build failure, exit 1
#   nothing            : exits 0 without printing Target ... up-to-date
#   less               : ok only if all proof flags are present, else nothing
#   noquery            : build ok, aquery exits 1
#   emptyquery         : build ok, aquery prints nothing and exits 0
#   noisequery         : build ok, aquery shows an action that is not the theorem and exits 0
#   first_skipped      : exits 0 but built only the last target
#   partquery          : build ok, aquery shows the theorem and then exits 1
#   second_skipped     : exits 0 but built only the first target
#   server             : ok, and leaves a process running, as Bazel does
#   library_fail       : all but //mail/mailer fail
#   unproved           : builds the targets, with `proved = False` or `proves_on_build = False` for them
#   unproved_last      : the same, for the last target only
#   unproved_below     : the same, for a crate of another module below the targets
#   unproved_here      : the same, for a crate of this module below the targets
#   alias              : builds another crate, and says so of each target
#   nothing_to_build   : exits 0 and says of each target that there was nothing to build
#   trial_fail         : bazel run (.dev trial) exits 1, build ok
#   mailer_fail        : //mail:cascabel_mail ok, //mail/mailer:cascabel_mailer prints success & exits 37
#   json_fail          : //observe fails with only //json:cascabel_json theorem error (tests old loophole is gone)
#   hold_log           : signals $HOLD_ENTERED, waits for $HOLD_GO, then acts per $HOLD_AFTER (default ok)
BAZEL = r"""#!/usr/bin/env bash
here=${0%/*}
mode=$(cat "$here/mode")
verb=$1; shift
targets=(); for a; do case $a in //*) targets+=("$a");; --) break;; esac; done
all=" $verb $* "
echo "$verb $(pwd -P) $*" >> "$here/calls"
[ "$verb" != build ] || [ -z "${EDIT:-}" ] || echo >> "$EDIT"

case $verb in
    shutdown|info) exit 0;;
    run)
        if [ "$mode" = trial_fail ]; then echo "error: trial failed"; exit 1; fi
        echo "passes its trial"
        exit 0;;
    aquery)
        [ "$mode" != noquery ] || exit 1
        [ "$mode" != emptyquery ] || exit 0
        [ "$mode" != noisequery ] || { echo "action 'Compiling x'"; exit 0; }
        echo "$*" >> "$here/asked"
        echo "INFO: Analyzed target" >&2
        echo "action 'RattleTheorem'"
        echo "  Mnemonic: RattleTheorem"
        if [ -n "${AQUERY_AXIOM:-}" ]; then
            printf '  Command Line: (exec \\\n'; printf '    --axiom \\\n    %s \\\n' $AQUERY_AXIOM
            printf '    --unproved-module \\\n    io-error \\\n    target)\n'
        fi
        [ "$mode" != partquery ] || exit 1
        exit 0;;
    build) ;;
    *) exit 0;;
esac
exec >&2   # as Bazel does
show=1; for a; do case $a in --show_result=*) show=${a#*=};; esac; done
# up [CRATE...]: each target, with the files that Bazel lists for it: those of a crate below it, and its own. A CRATE has no proof.
up() {
    [ ${#targets[@]} -gt "$show" ] || for t in "${targets[@]}"; do
        echo "Target $t up-to-date:"
        own=${t#//}
        for c in external/rattle+/library/core/core below/crate "${own/://}"; do
            at=bazel-bin; [ "${SHOW:-}" != whole ] || at=/ob/execroot/_main/bazel-out/k8-fastbuild/bin   # without the link bazel-bin
            printf "  $at/%s\n" "$c.rtb" "$c.rts" "$c.rti"
            case " $* " in *" $c "*) ;; *) printf "  $at/%s\n" "$c.typing" "$c.tests.theorem";; esac
        done
    done
}

if [ "$mode" = hold_log ]; then
    echo "first writer output"
    [ -z "${HOLD_ENTERED:-}" ] || : > "$HOLD_ENTERED"
    for _ in $(seq 1 300); do [ -n "${HOLD_GO:-}" ] && [ -e "$HOLD_GO" ] && break; sleep 0.05; done
    mode=${HOLD_AFTER:-ok}
fi

if [ "$mode" = less ]; then
    case $all in
        *" --color=no --curses=no --build --build_tag_filters= --nobuild_tests_only --run_validations --output_groups=default --show_result=${#targets[@]} "*)
            mode=ok;;
        *) mode=nothing;;
    esac
fi

cnt_file="$here/count"
n=$(( $(cat "$cnt_file" 2>/dev/null || echo 0) + 1 ))
echo "$n" > "$cnt_file"

case $mode in
    first_skipped)
        targets=("${targets[-1]}"); up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    second_skipped)
        for t in "${targets[@]:1}"; do echo "Target $t was skipped"; done
        targets=("${targets[0]}"); up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    server)   # Bazel leaves a server that has the descriptors it was given
        sleep 20 > /dev/null 2>&1 &
        echo $! > "$here/server"
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    unproved|unproved_last|unproved_below|unproved_here|alias)
        own=("${targets[@]#//}"); own=("${own[@]/://}")
        case $mode in unproved) up "${own[@]}";; unproved_last) up "${own[-1]}";; unproved_below) up external/rattle+/library/core/core;; unproved_here) up below/crate;;
            alias) up | sed 's/^\(  .*\)\./\1_other./';; esac
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    nothing_to_build)
        for t in "${targets[@]}"; do echo "Target $t up-to-date (nothing to build)"; done
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    library_fail)
        case "${targets[*]}" in *mailer*) up; echo "INFO: Build completed successfully, 1 total action"; exit 0;; esac
        echo "ERROR: build failed"
        exit 1;;
    ok|noquery|emptyquery|noisequery|partquery|trial_fail)
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    good)
        crate=${targets[0]#//}; crate=${crate%%:*}; crate=${crate%%/*}
        orig="${ORIG_ROOT:-}/$crate"
        same=yes
        if [ -d "$orig" ]; then
            while IFS= read -r f; do
                cmp -s "$crate/$f" "$orig/$f" || same=no
            done < <(cd "$crate" 2>/dev/null && find . \( -name '*.rt' -o -name '*.rs' -o -name '*.antt' \) -type f)
        fi
        if [ "$same" = no ]; then
            for t in "${targets[@]}"; do
                echo "ERROR: x:1:1: Checking the theorem of $t failed: (Exit 1): rattle failed"
                printf 'error: `f` has goals that its tactic doesn\x27t prove\n    goal returns, line 1 : x\nfound 1 error\n'
            done
            exit 1
        fi
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    fail_after_summary)
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 37;;
    exitline)
        echo "exit=0"
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 37;;
    once)
        if [ "$n" = 1 ]; then
            echo "exit=0"
            up
            echo "INFO: Build completed successfully, 1 total action"
            exit 37
        fi
        up
        echo "INFO: Build completed successfully, 1 total action"
        exit 0;;
    mailer_fail)
        up
        echo "INFO: Build completed successfully, 1 total action"
        case "${targets[*]}" in *mailer*) exit 37;; esac
        exit 0;;
    json_fail)
        echo "ERROR: /m/json/BUILD.bazel:1:1: Checking the theorem of //json:cascabel_json failed: (Exit 1)"
        echo "FAILED: Build did NOT complete successfully"
        exit 1;;
    nothing)
        echo "INFO: Build completed successfully, 0 total actions"
        exit 0;;
    fail)
        echo "ERROR: build failed"
        echo "FAILED: Build did NOT complete successfully"
        exit 1;;
esac
"""


def write(path, text, mode=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)
    if mode is not None:
        os.chmod(path, mode)


def read(path):
    with open(path, encoding="utf-8") as fh:
        return fh.read()


def table_bugs(status):
    """The number of planted bugs that tools/libraries/table.py reads in the file STATUS."""
    sys.path.insert(0, os.path.join(ROOT, "tools/libraries"))
    try:
        import table
    finally:
        sys.path.pop(0)
    return table.tested(json.loads(read(status)))[2]


class ProvedBuildTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.mkdtemp(prefix="proved-build.")
        self.addCleanup(shutil.rmtree, self.work, True)
        self.bin = os.path.join(self.work, "bin")
        os.mkdir(self.bin)
        self.bazel = os.path.join(self.bin, "bazel")
        write(self.bazel, BAZEL, 0o755)
        self.tree = os.path.join(self.work, "tree")
        os.mkdir(self.tree)
        for tool_dir in ("tools/evidence", "tools/agent", "tools/contracts"):
            shutil.copytree(os.path.join(ROOT, tool_dir), os.path.join(self.tree, tool_dir))
        write(os.path.join(self.tree, "MODULE.bazel"), "")
        self.helper = os.path.join(self.tree, "tools/evidence/proved-build.sh")
        self.sources = os.path.join(self.tree, "tools/evidence/sources.py")

    def mode(self, name):
        cnt = os.path.join(self.bin, "count")
        if os.path.exists(cnt):
            os.unlink(cnt)
        write(os.path.join(self.bin, "mode"), name + "\n")

    def copy_crate(self, *names):
        for name in names:
            dst = os.path.join(self.tree, name)
            if not os.path.exists(dst):
                shutil.copytree(os.path.join(ROOT, name), dst)

    def make_module(self, name, *links):
        mod = os.path.join(self.work, name)
        shutil.rmtree(mod, ignore_errors=True)
        os.makedirs(mod)
        for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
            write(os.path.join(mod, f), "")
        for link in links:
            if link == "db":
                os.makedirs(os.path.join(mod, "db"), exist_ok=True)
                os.symlink(os.path.join(self.tree, "db/schema"), os.path.join(mod, "db/schema"))
            else:
                os.symlink(os.path.join(self.tree, link), os.path.join(mod, link))
        return mod

    def env(self, **extra):
        e = {k: os.environ[k] for k in ("HOME", "TMPDIR", "LANG") if k in os.environ}
        e["PATH"] = self.bin + os.pathsep + os.environ.get("PATH", "")
        e["BAZEL"] = self.bazel
        e["PYTHONDONTWRITEBYTECODE"] = "1"
        e["ORIG_ROOT"] = self.tree
        e.update(extra)
        return e

    def run_(self, *cmd, cwd=None, **extra):
        r = subprocess.run(list(cmd), cwd=cwd or self.tree, env=self.env(**extra),
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        return r.returncode, r.stdout

    def tail(self, script, start, before, out, via=None, **extra):
        """Run the proof/status tail of SCRIPT, matching jobs/scripts/test_proof_step.sh."""
        path = os.path.join(self.tree, script)
        lines = read(path).split("\n")
        at = [i for i, ln in enumerate(lines) if (ln == start if start == "# 6" else ln.startswith(start))]
        self.assertTrue(at, f"start {start!r} not found in {script}")
        own = [ln for ln in lines[:at[0]] if re.match(r"(here|root|kit|top|jobs)=", ln)]
        part = os.path.join(self.tree, os.path.dirname(script), "tail-test.sh")
        os.makedirs(out, exist_ok=True)
        write(part, "set -euo pipefail\n" + "\n".join(own) + "\n" + before + "\n" + "\n".join(lines[at[0]:]))
        try:
            return self.run_("bash", os.path.join(via or self.tree, os.path.relpath(part, self.tree)), OUT=out, out=out, **extra)
        finally:
            if os.path.exists(part):
                os.unlink(part)

    def test_proved_build(self):
        self.copy_crate("money")
        mod = self.make_module("m-pb", "money")
        log = os.path.join(self.work, "pb.log")

        # 1. Known-good paired run
        self.mode("ok")
        code, out = self.run_("bash", self.helper, mod, log, "//money:cascabel_money")
        self.assertEqual(code, 0, out)
        self.assertTrue(read(log).endswith("\nproved-build.sh: bazel build exited 0\n"))
        self.assertTrue(os.path.isfile(log + ".sources"))
        self.assertEqual(self.run_("python3", "-B", self.sources, "check", log + ".sources")[0], 0)

        # 2. Proof flags required (`less` mode)
        self.mode("less")
        self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money")[0], 0)

        # 3. Log-source SHA-256 pairing catches tampered log, swapped older log, and missing log
        saved_log = read(log)
        write(log, saved_log + "# tampered\n")
        rc, msg = self.run_("python3", "-B", self.sources, "check", log + ".sources")
        self.assertNotEqual(rc, 0)
        self.assertIn("does not match", msg)
        os.unlink(log)
        rc, msg = self.run_("python3", "-B", self.sources, "check", log + ".sources")
        self.assertNotEqual(rc, 0)
        self.assertIn("missing or unreadable", msg)
        write(log, saved_log)
        self.assertEqual(self.run_("python3", "-B", self.sources, "check", log + ".sources")[0], 0)

        # 4. Old sources caught by sources.py check
        src_lib = os.path.join(self.tree, "money/src/lib.rt")
        orig_src = read(src_lib)
        write(src_lib, orig_src + "\n// edited after build\n")
        try:
            rc, msg = self.run_("python3", "-B", self.sources, "check", log + ".sources")
            self.assertNotEqual(rc, 0)
            self.assertIn("not those that the proof is of", msg)
        finally:
            write(src_lib, orig_src)

        # ... of every kind of source, not only src/*.rt
        for name in ("specs/Facts.antt", "BUILD.bazel", "decl/src/lib.rs"):
            path = os.path.join(self.tree, "money", name)
            before = read(path)
            write(path, before + "\n")
            rc, msg = self.run_("python3", "-B", self.sources, "check", log + ".sources")
            write(path, before)
            self.assertNotEqual(rc, 0, name)
            self.assertIn("money/" + name, msg)

        # 5. Failure after printing success leaves no .sources and no exit-0 marker
        self.mode("fail_after_summary")
        code, out = self.run_("bash", self.helper, mod, log, "//money:cascabel_money")
        self.assertEqual(code, 1, out)
        self.assertFalse(os.path.exists(log + ".sources"))
        self.assertFalse(read(log).endswith("\nproved-build.sh: bazel build exited 0\n"))

        # 6. Nothing built -> exit 2, no .sources
        self.mode("nothing")
        code, out = self.run_("bash", self.helper, mod, log, "//money:cascabel_money")
        self.assertEqual(code, 2, out)
        self.assertFalse(os.path.exists(log + ".sources"))

        # 7. Mid-run source change -> exit 2, no .sources
        self.mode("ok")
        code, out = self.run_("bash", self.helper, mod, log, "//money:cascabel_money", EDIT=src_lib)
        write(src_lib, orig_src)
        self.assertEqual(code, 2, out)
        self.assertFalse(os.path.exists(log + ".sources"))
        self.assertIn("a source changed", out)

        # 8. Foreign folder copy in module -> exit 2; identical copy -> exit 0
        copy_mod = self.make_module("m-copy")
        shutil.copytree(os.path.join(self.tree, "money"), os.path.join(copy_mod, "money"))
        self.mode("ok")
        self.assertEqual(self.run_("bash", self.helper, copy_mod, log, "//money:cascabel_money")[0], 0)
        write(os.path.join(copy_mod, "money/src/lib.rt"), "// foreign\n")
        code, out = self.run_("bash", self.helper, copy_mod, log, "//money:cascabel_money")
        self.assertEqual(code, 2, out)
        self.assertFalse(os.path.exists(log + ".sources"))

        # 9. Missing bazel / missing MODULE.bazel -> exit 2
        self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money", BAZEL="/no/bazel")[0], 2)
        os.unlink(os.path.join(mod, "MODULE.bazel"))
        self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money")[0], 2)

    def test_a_crate_whose_proof_is_off(self):
        """Bazel builds it, exits 0 and says "Target ... up-to-date:". Only the files that it lists show that no proof was asked for."""
        self.copy_crate("civil", "fetch", "testkit", "db/schema")
        mod, log = self.make_module("m-off", "civil", "fetch", "testkit"), os.path.join(self.work, "off.log")
        core = "external/rattle+/library/core/core"
        for targets in (("//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz"), ("//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook"),
                        ("//fetch/shell:cascabel_fetch_shell",), ("//testkit:cascabel_testkit",)):
            first, last = (t[2:].replace(":", "/") for t in (targets[0], targets[-1]))
            for bad, named in (("unproved", first), ("unproved_last", last), ("unproved_below", core), ("unproved_here", "below/crate"), ("alias", first + " (Bazel built something else")):
                with self.subTest(targets=targets, bad=bad):
                    self.mode(bad)
                    code, out = self.run_("bash", self.helper, mod, log, *targets)
                    self.assertEqual(code, 2, out)
                    self.assertIn("without a proof of " + named, out)
                    self.assertIn("up-to-date:", read(log))
                    self.assertNotIn("proved-build.sh: bazel build exited 0", read(log))
                    self.assertFalse(os.path.exists(log + ".sources"))
                    self.assertEqual(self.run_("bash", self.helper, mod, log, *targets, SHOW="whole"), (code, out))
            self.mode("ok")
            for show in ("", "whole"):
                self.assertEqual(self.run_("bash", self.helper, mod, log, *targets, SHOW=show)[0], 0)
        write(os.path.join(self.bin, "awk"), "#!/bin/sh\nexit 1\n", 0o755)   # a list that nobody read is no proof
        self.assertEqual(self.run_("bash", self.helper, mod, log, *targets)[0], 2)
        os.unlink(os.path.join(self.bin, "awk"))
        self.mode("unproved")
        out = os.path.join(self.work, "off-testkit")
        code, text = self.run_("bash", "testkit/scripts/prove.sh", MOD=self.make_module("m-off-tk"), OUT=out)
        self.assertNotEqual(code, 0, text)
        code, text = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=4", out, PROOF_LOG=os.path.join(out, "testkit/proof.log"))
        self.assertEqual(code, 1, text)
        self.assertEqual(json.loads(read(os.path.join(self.tree, "testkit/status.json")))["proved"], [], text)

    def test_overlapping_build_logs(self):
        self.copy_crate("money")
        mod = self.make_module("m-ov", "money")
        log = os.path.join(self.work, "ov.log")
        entered = os.path.join(self.work, "entered")
        go = os.path.join(self.work, "go")

        # Case A: first writer succeeds while second tries to write the same LOG
        self.mode("hold_log")
        p1 = subprocess.Popen(
            ["bash", self.helper, mod, log, "//money:cascabel_money"],
            cwd=self.tree, env=self.env(HOLD_ENTERED=entered, HOLD_GO=go, HOLD_AFTER="ok"),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        end = time.monotonic() + 15
        while not os.path.exists(entered) and time.monotonic() < end:
            time.sleep(0.02)
        self.assertTrue(os.path.exists(entered), "first writer never reached bazel")
        c2, out2 = self.run_("bash", self.helper, mod, log, "//money:cascabel_money")
        self.assertEqual(c2, 2, out2)
        self.assertIn("another run is writing", out2)
        write(go, "")
        out1, _ = p1.communicate(timeout=30)
        self.assertEqual(p1.returncode, 0, out1)
        self.assertEqual(self.run_("python3", "-B", self.sources, "check", log + ".sources")[0], 0)

        # Case B: first writer exits 0 building nothing while second prints success and exits 37
        os.unlink(entered)
        os.unlink(go)
        p1 = subprocess.Popen(
            ["bash", self.helper, mod, log, "//money:cascabel_money"],
            cwd=self.tree, env=self.env(HOLD_ENTERED=entered, HOLD_GO=go, HOLD_AFTER="nothing"),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        end = time.monotonic() + 15
        while not os.path.exists(entered) and time.monotonic() < end:
            time.sleep(0.02)
        self.assertTrue(os.path.exists(entered))
        self.mode("fail_after_summary")
        c2, out2 = self.run_("bash", self.helper, mod, log, "//money:cascabel_money")
        self.assertEqual(c2, 2, out2)
        write(go, "")
        out1, _ = p1.communicate(timeout=30)
        self.assertEqual(p1.returncode, 2, out1)
        self.assertFalse(os.path.exists(log + ".sources"))
        self.assertNotIn("Target //money:cascabel_money up-to-date", read(log))

    def test_race_through_callers(self):
        # Overlapping runs through testkit/scripts/prove.sh and civil/check-with-rattle.sh
        self.copy_crate("testkit", "db/schema", "civil")

        # 1. testkit/scripts/prove.sh race: neither writer proves anything
        mod_a = self.make_module("tk-a")
        mod_b = self.make_module("tk-b")
        out_tk = os.path.join(self.work, "out-tk")
        entered, go = os.path.join(self.work, "tk-entered"), os.path.join(self.work, "tk-go")
        self.mode("hold_log")
        p1 = subprocess.Popen(
            ["bash", "testkit/scripts/prove.sh"],
            cwd=self.tree, env=self.env(MOD=mod_a, OUT=out_tk, HOLD_ENTERED=entered, HOLD_GO=go, HOLD_AFTER="nothing"),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        end = time.monotonic() + 15
        while not os.path.exists(entered) and time.monotonic() < end:
            time.sleep(0.02)
        self.assertTrue(os.path.exists(entered))
        self.mode("fail_after_summary")
        c2, out2 = self.run_("bash", "testkit/scripts/prove.sh", MOD=mod_b, OUT=out_tk)
        self.assertEqual(c2, 2, out2)
        write(go, "")
        out1, _ = p1.communicate(timeout=30)
        self.assertEqual(p1.returncode, 2, out1)
        self.assertFalse(os.path.exists(os.path.join(out_tk, "testkit/proof.log.sources")))
        r = subprocess.run(["python3", "-B", "testkit/scripts/status.py",
                            os.path.join(out_tk, "testkit"), "4", os.path.join(out_tk, "testkit/proof.log")],
                           cwd=self.tree, env=self.env(), capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(json.loads(r.stdout)["proved"], [])
        self.assertIn("not a paired finished proved-build.sh log", r.stderr)

        # 2. civil/check-with-rattle.sh overlapping writer does NOT delete active writer's log
        mod_c = self.make_module("civ-m", "civil")
        mod_cb = self.make_module("civ-b")
        out_c = os.path.join(self.work, "out-civ")
        os.makedirs(out_c)
        entered, go = os.path.join(self.work, "civ-entered"), os.path.join(self.work, "civ-go")
        self.mode("hold_log")
        lines = read(os.path.join(self.tree, "civil/check-with-rattle.sh")).split("\n")
        at = [i for i, l in enumerate(lines) if l.startswith('if [ "${PROOF:-0}" = 1 ]')][0]
        own = [l for l in lines[:at] if re.match(r"(here|root)=", l)]
        part_c = os.path.join(self.tree, "civil/race-part.sh")
        write(part_c, "set -euo pipefail\n" + "\n".join(own) + "\n" + "\n".join(lines[at:]))
        try:
            p1 = subprocess.Popen(
                ["bash", part_c], cwd=self.tree,
                env=self.env(OUT=out_c, out=out_c, PROOF="1", LANE_MODULE=mod_c, MOD=mod_cb,
                             HOLD_ENTERED=entered, HOLD_GO=go, HOLD_AFTER="good"),
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            end = time.monotonic() + 15
            while not os.path.exists(entered) and time.monotonic() < end:
                time.sleep(0.02)
            self.assertTrue(os.path.exists(entered))
            self.mode("fail_after_summary")
            c2, out2 = self.run_("bash", part_c, OUT=out_c, out=out_c, PROOF="1", LANE_MODULE=mod_c, MOD=mod_cb)
            self.assertNotEqual(c2, 0, out2)
            self.assertIn("another run is writing", out2)
            self.mode("good")
            write(go, "")
            out1, _ = p1.communicate(timeout=60)
            self.assertEqual(p1.returncode, 0, out1)
            self.assertTrue(json.loads(read(os.path.join(self.tree, "civil/status.json")))["proved"])
        finally:
            os.unlink(part_c)

    def test_testkit_status(self):
        self.copy_crate("testkit", "db/schema")
        mod = self.make_module("m-tk")
        out = os.path.join(self.work, "o-tk")
        log = os.path.join(out, "testkit/proof.log")

        # Known-good paired run
        self.mode("ok")
        self.assertEqual(self.run_("bash", "testkit/scripts/prove.sh", MOD=mod, OUT=out)[0], 0)
        rc, cout = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=4", out, PROOF_LOG=log)
        self.assertEqual(rc, 0, cout)
        st = json.loads(read(os.path.join(self.tree, "testkit/status.json")))
        self.assertTrue(st["proved"])
        self.assertEqual(st["tested"]["planted_bugs"], "none run")

        # A changed proof.log beside its list is refused by status.py and by check-with-rattle.sh
        orig_log = read(log)
        write(log, "INFO: nothing built\n" + orig_log)
        rc, cout = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=4", out, PROOF_LOG=log)
        self.assertNotEqual(rc, 0, cout)
        r = subprocess.run(["python3", "-B", "testkit/scripts/status.py", os.path.join(out, "testkit"), "4", log],
                           cwd=self.tree, env=self.env(), capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(json.loads(r.stdout)["proved"], [])
        self.assertIn("not a paired finished proved-build.sh log", r.stderr)

        # Failing trial invalidates proof.log and proof.log.sources
        self.mode("trial_fail")
        rc, pout = self.run_("bash", "testkit/scripts/prove.sh", MOD=mod, OUT=out)
        self.assertNotEqual(rc, 0, pout)
        self.assertFalse(os.path.exists(log))
        self.assertFalse(os.path.exists(log + ".sources"))

    def test_fetch(self):
        self.copy_crate("fetch", "core", "authz")
        mod = self.make_module("m-fetch", "fetch", "core", "authz")
        out = os.path.join(self.work, "o-fetch")
        os.makedirs(out)
        log = os.path.join(out, "p.log")
        before = 'refused=7; echo "fetch_check: 5 passed, 0 failed" > "$out/fetch_check.out"'

        # Known-good paired run; MUTANT_LOG ignored (planted_bugs is always "none run")
        self.mode("ok")
        self.assertEqual(self.run_("bash", self.helper, mod, log,
                                   "//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook")[0], 0)
        fake_mut = os.path.join(out, "mut.log")
        write(fake_mut, "REFUSED fake\nmutants: 1 refused of 1\n")
        rc, cout = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', before, out,
                             PROOF_LOG=log, MUTANT_LOG=fake_mut)
        self.assertEqual(rc, 0, cout)
        st = json.loads(read(os.path.join(self.tree, "fetch/status.json")))
        self.assertEqual(st["proved"], ["cascabel_fetch", "cascabel_webhook"])
        self.assertEqual(st["tested"]["planted_bugs"], "none run")
        self.assertNotIn("planted_bugs_refused", st["tested"])

        # Untied SHELL_LOG refused; paired SHELL_LOG accepted
        untied_shell = os.path.join(out, "shell-untied.log")
        write(untied_shell, "cascabel_fetch_shell passes its trial\n")
        rc, _ = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', before, out,
                          PROOF_LOG=log, SHELL_LOG=untied_shell)
        self.assertNotEqual(rc, 0)
        shell_log = os.path.join(out, "shell.log")
        self.assertEqual(self.run_("bash", self.helper, mod, shell_log, "//fetch/shell:cascabel_fetch_shell")[0], 0)
        rc, cout = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', before, out,
                             PROOF_LOG=log, SHELL_LOG=shell_log)
        self.assertEqual(rc, 0, cout)
        self.assertEqual(json.loads(read(os.path.join(self.tree, "fetch/status.json")))["proved"],
                         ["cascabel_fetch", "cascabel_webhook", "cascabel_fetch_shell"])

        # Stale/swapped PROOF_LOG refused
        write(log, read(log) + "\n")
        rc, _ = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', before, out, PROOF_LOG=log)
        self.assertNotEqual(rc, 0)

        # Failure after printing success refused
        self.mode("fail_after_summary")
        self.run_("bash", self.helper, mod, log, "//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook")
        rc, _ = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', before, out, PROOF_LOG=log)
        self.assertNotEqual(rc, 0)

    def test_civil(self):
        self.copy_crate("civil")
        mod = self.make_module("m-civ", "civil")
        broken = self.make_module("m-civ-b")
        out = os.path.join(self.work, "o-civ")

        # Known-good PROOF=1 run
        self.mode("good")
        rc, cout = self.tail("civil/check-with-rattle.sh", 'if [ "${PROOF:-0}" = 1 ]', "", out,
                             PROOF="1", LANE_MODULE=mod, MOD=broken)
        self.assertEqual(rc, 0, cout)
        st = json.loads(read(os.path.join(self.tree, "civil/status.json")))
        self.assertTrue(st["proved"])
        self.assertEqual(st["tested"]["planted_bugs"]["accepted"], 0)
        self.assertGreater(st["tested"]["planted_bugs"]["refused"], 0)

        # Without PROOF=1: does NOT reuse previous proof.log or mutate.log; planted_bugs == "none run"
        rc, cout = self.tail("civil/check-with-rattle.sh", 'if [ "${PROOF:-0}" = 1 ]', "", out,
                             PROOF="0", LANE_MODULE=mod, MOD=broken)
        self.assertEqual(rc, 0, cout)
        st = json.loads(read(os.path.join(self.tree, "civil/status.json")))
        self.assertEqual(st["proved"], [])
        self.assertEqual(st["tested"]["planted_bugs"], "none run")

        # exit=0 in output and fails-once both refused
        for bad in ("exitline", "once", "fail_after_summary"):
            with self.subTest(bad=bad):
                self.mode("good")   # an earlier run that was proved
                self.assertEqual(self.tail("civil/check-with-rattle.sh", 'if [ "${PROOF:-0}" = 1 ]', "", out,
                                           PROOF="1", LANE_MODULE=mod, MOD=broken)[0], 0)
                self.mode(bad)
                rc, _ = self.tail("civil/check-with-rattle.sh", 'if [ "${PROOF:-0}" = 1 ]', "", out,
                                  PROOF="1", LANE_MODULE=mod, MOD=broken)
                self.assertNotEqual(rc, 0)
                st = json.loads(read(os.path.join(self.tree, "civil/status.json")))
                self.assertEqual(st["tested"]["planted_bugs"], "none run")
                self.assertEqual(st["proved"], [])

    def test_files_lists_mail_money_observe_ratelimit(self):
        self.copy_crate("files", "authz", "ws", "lists", "mail", "core", "money", "observe", "json", "ratelimit")

        # files: ok (no mutants -> "none run"), fail_after_summary refused
        m_f = self.make_module("m-files", "files", "authz", "ws")
        o_f = os.path.join(self.work, "o-files")
        head_f = "pure_checks=5; store_checks=3; refused=6"
        self.mode("ok")
        rc, out = self.tail("files/check-with-rattle.sh", "proved=false", head_f, o_f, BAZEL_MODULE=m_f, PROVE="1", MUTATE="0")
        self.assertEqual(rc, 0, out)
        st = json.loads(read(os.path.join(self.tree, "files/status.json")))
        self.assertTrue(st["proved"])
        self.assertEqual(st["tested"]["planted_bugs"], "none run")
        self.mode("fail_after_summary")
        self.assertNotEqual(self.tail("files/check-with-rattle.sh", "proved=false", head_f, o_f, BAZEL_MODULE=m_f, PROVE="1")[0], 0)

        # lists: ok, fail_after_summary refused
        m_l = self.make_module("m-lists", "lists")
        o_l = os.path.join(self.work, "o-lists")
        self.mode("ok")
        rc, out = self.tail("lists/check-with-rattle.sh", "# 6", 'mod=$MOD', o_l, MOD=m_l, VERIFY="1")
        self.assertEqual(rc, 0, out)
        self.mode("fail_after_summary")
        self.assertNotEqual(self.tail("lists/check-with-rattle.sh", "# 6", 'mod=$MOD', o_l, MOD=m_l, VERIFY="1")[0], 0)

        # mail: ok (no mutants -> "none run"), mailer_fail -> shell.proved False and exit 1
        m_mail = self.make_module("m-mail", "mail", "core")
        o_mail = os.path.join(self.work, "o-mail")
        os.makedirs(o_mail)
        before_mail = "refused=3; printf 'STATUS-TESTED {}\\nmail self-check: 5 passed, 0 failed\\n' > \"$OUT/mail_check.log\"; MUTANTS=0; PROOF=1; mutants_asked=; proof_asked=1"
        self.mode("ok")
        rc, out = self.tail("mail/check-with-rattle.sh", "proof=not-run", before_mail, o_mail, LANE=m_mail)
        self.assertEqual(rc, 0, out)
        st = json.loads(read(os.path.join(self.tree, "mail/status.json")))
        self.assertTrue(st["proved"])
        self.assertTrue(st["shell"]["proved"])
        self.assertEqual(st["tested"]["planted_bugs"], "none run")
        self.mode("mailer_fail")
        rc, out = self.tail("mail/check-with-rattle.sh", "proof=not-run", before_mail, o_mail, LANE=m_mail)
        self.assertNotEqual(rc, 0, out)
        shell = json.loads(read(os.path.join(self.tree, "mail/status.json")))["shell"]
        self.assertEqual((shell["proved"], shell["verified_build"]), (False, "blocked"))

        # money: ok (with aquery axiom), failed aquery refused, fail_after_summary refused
        m_mon = self.make_module("m-money", "money")
        o_mon = os.path.join(self.work, "o-money")
        os.makedirs(o_mon)
        self.mode("ok")
        rc, out = self.tail("money/check-with-rattle.sh", 'verdict="not run"', "checks=5; refused=3; MUTATE=0", o_mon,
                            PROOF_MODULE=m_mon, PYTHON="python3", PROVE="1", AQUERY_AXIOM="Prim.Axiom.test Prim.Axiom.two")
        self.assertEqual(rc, 0, out)
        st = json.loads(read(os.path.join(o_mon, "status.json")))
        self.assertTrue(st["proved"])
        self.assertEqual((st["axioms"], st["unproved_modules"]), (["Prim.Axiom.test", "Prim.Axiom.two"], ["io-error"]))
        first = next(ln for ln in read(os.path.join(self.tree, "money/check-with-rattle.sh")).split("\n") if ln.startswith('mkdir -p "$OUT"'))
        write(os.path.join(o_mon, "mutants.json"), "[]")
        self.tail("money/check-with-rattle.sh", 'verdict="not run"', first + "\nchecks=5; refused=3", o_mon, PROVE="0", MUTATE="0", PYTHON="python3")
        self.assertFalse(os.path.exists(os.path.join(o_mon, "mutants.json")), "a count of an earlier run")
        for bad in ("noquery", "emptyquery", "fail_after_summary"):
            with self.subTest(money_bad=bad):
                self.mode(bad)
                rc, _ = self.tail("money/check-with-rattle.sh", 'verdict="not run"', "checks=5; refused=3; MUTATE=0",
                                  o_mon, PROOF_MODULE=m_mon, PYTHON="python3", PROVE="1")
                self.assertNotEqual(rc, 0)

        # observe: ok (no mutants -> "none run"), failed aquery refused, old json_fail loophole refused
        tpl_obs = self.make_module("m-obs-tpl")
        o_obs = os.path.join(self.work, "o-obs")
        self.mode("ok")
        rc, out = self.tail("observe/check-with-rattle.sh", 'proved_json="[]"', "checks=5; refused=3; PROVE=1; MUTATE=0",
                            o_obs, TEMPLATE=tpl_obs)
        self.assertEqual(rc, 0, out)
        st = json.loads(read(os.path.join(self.tree, "observe/status.json")))
        self.assertEqual(st["verdict"], "proved")
        self.assertEqual(st["tested"]["planted_bugs"], "none run")
        for bad in ("noquery", "emptyquery", "json_fail", "fail_after_summary"):
            with self.subTest(observe_bad=bad):
                self.mode(bad)
                p_rc, p_out = self.run_("bash", "observe/scripts/prove.sh", os.path.join(o_obs, "direct-" + bad),
                                        TEMPLATE=tpl_obs)
                self.assertNotEqual(p_rc, 0, p_out)
                self.assertIn("VERDICT: FAILS", p_out)
                self.assertEqual(json.loads(read(os.path.join(o_obs, "direct-" + bad, "proved.json"))), [])
                rc, _ = self.tail("observe/check-with-rattle.sh", 'proved_json="[]"',
                                  "checks=5; refused=3; PROVE=1; MUTATE=0", o_obs, TEMPLATE=tpl_obs)
                self.assertNotEqual(rc, 0)

        # ratelimit: ok, fail_after_summary refused, 0 passed checks refused
        m_rl = self.make_module("m-rl", "ratelimit")
        o_rl = os.path.join(self.work, "o-rl")
        self.mode("ok")
        rc, out = self.tail("ratelimit/check-with-rattle.sh", 'verified="not run"', "passed=5; failed=0; refused=3",
                            o_rl, MODULE_DIR=m_rl, VERIFY="1")
        self.assertEqual(rc, 0, out)
        self.assertTrue(json.loads(read(os.path.join(self.tree, "ratelimit/status.json")))["proved"])
        self.mode("fail_after_summary")
        self.assertNotEqual(self.tail("ratelimit/check-with-rattle.sh", 'verified="not run"',
                                      "passed=5; failed=0; refused=3", o_rl, MODULE_DIR=m_rl, VERIFY="1")[0], 0)
        self.mode("ok")
        self.assertNotEqual(self.tail("ratelimit/check-with-rattle.sh", 'verified="not run"',
                                      "passed=0; failed=0; refused=3", o_rl, MODULE_DIR=m_rl, VERIFY="0")[0], 0)

    def test_verify_nonzero_exit(self):
        # verify.sh printing a passing table and exiting 37 must be rejected by agentkit/verify.py
        mod = os.path.join(self.work, "vmod")
        os.makedirs(mod)
        write(os.path.join(mod, "MODULE.bazel"), "")
        strict_seen = os.path.join(self.work, "strict.seen")
        write(os.path.join(mod, "verify.sh"), f"""#!/usr/bin/env bash
echo "${{VERIFY_STRICT:-unset}}" > "{strict_seen}"
echo "| Crate | Verdict | Axioms | Unproved modules | Time |"
echo "|---|---|---|---|---|"
for t; do echo "| \\`$t\\` | proved | none | none | 1s |"; done
echo "$# of $# crates proved. Logs: $LOGS"
exit "${{EXIT_CODE:-0}}"
""", 0o755)
        logs = os.path.join(self.work, "vlogs")
        code = f"""
import json, sys
sys.path.insert(0, {os.path.join(self.tree, 'tools/agent')!r})
from agentkit import verify as vf
r = vf.run_verify({mod!r}, ['//money:cascabel_money'], {logs!r}, '/none')
print(json.dumps({{'status': r['status'], 'crates': len(r['crates'])}}))
"""
        rc, out = self.run_("python3", "-B", "-c", code, EXIT_CODE="0")
        self.assertEqual(rc, 0, out)
        self.assertEqual(json.loads(out), {"status": "passed", "crates": 1})
        self.assertEqual(read(strict_seen).strip(), "0")

        for bad in ("1", "2", "37"):   # verify.sh itself ends with 1 or 2
            rc, out = self.run_("python3", "-B", "-c", code, EXIT_CODE=bad)
            self.assertEqual(rc, 0, out)
            self.assertEqual(json.loads(out), {"status": "error", "crates": 0})

    # Runs python3; before the last check of LATE_LIST (a finished LOG.sources) it changes LATE_FILE.
    LATE = r"""#!/usr/bin/env bash
for last; do :; done
case " $* " in *"/sources.py check "*) case $last in *"$LATE_LIST")
    n=$(( $(cat "$LATE_COUNT" 2>/dev/null || echo 0) + 1 )); echo $n > "$LATE_COUNT"
    [ $n != "$LATE_AT" ] || echo "// late" >> "$LATE_FILE";; esac;; esac
exec python3 "$@"
"""

    def late(self, crate, name="proof.log.sources", at=1):
        write(os.path.join(self.bin, "late-python"), self.LATE, 0o755)
        count = os.path.join(self.bin, "late-count")
        if os.path.exists(count):
            os.unlink(count)
        return {"PYTHON": os.path.join(self.bin, "late-python"), "LATE_LIST": name, "LATE_COUNT": count,
                "LATE_AT": str(at), "LATE_FILE": os.path.join(self.tree, crate, "src/lib.rt")}

    MAIL = ("refused=3; printf 'STATUS-TESTED {}\\nmail self-check: 5 passed, 0 failed\\n' > \"$OUT/mail_check.log\"; "
            "MUTANTS=${MUTANTS:-0}; PROOF=1; mutants_asked=; proof_asked=1")
    FETCH = 'refused=7; echo "fetch_check: 5 passed, 0 failed" > "$out/fetch_check.out"'

    def steps(self):
        """The proof step of each script that writes a status file: (crate, script, start, before, status file, variables)."""
        self.copy_crate("civil", "files", "authz", "ws", "mail", "core", "money", "observe", "json", "ratelimit")
        out = lambda c: os.path.join(self.work, "s-" + c)
        crate = lambda c: os.path.join(self.tree, c, "status.json")
        m = lambda c, *links: self.make_module("s-m-" + c, *links)
        return {
            "civil": ("civil", 'if [ "${PROOF:-0}" = 1 ]', "", crate("civil"), out("civil"),
                      dict(PROOF="1", LANE_MODULE=m("civil", "civil"), MOD=m("civil-b"))),
            "files": ("files", "proved=false", "pure_checks=5; store_checks=3; refused=6", crate("files"), out("files"),
                      dict(PROVE="1", BAZEL_MODULE=m("files", "files", "authz", "ws"))),
            "mail": ("mail", "proof=not-run", self.MAIL, crate("mail"), out("mail"), dict(LANE=m("mail", "mail", "core"))),
            "money": ("money", 'verdict="not run"', "checks=5; refused=3; MUTATE=${MUTATE:-0}", os.path.join(out("money"), "status.json"),
                      out("money"), dict(PROVE="1", PYTHON="python3", PROOF_MODULE=m("money", "money"))),
            "observe": ("observe", 'proved_json="[]"', "checks=5; refused=3; PROVE=${PROVE:-1}; MUTATE=${MUTATE:-0}", crate("observe"),
                        out("observe"), dict(TEMPLATE=m("observe"))),
            "ratelimit": ("ratelimit", 'verified="not run"', "passed=5; failed=0; refused=3", crate("ratelimit"), out("ratelimit"),
                          dict(VERIFY="1", MODULE_DIR=m("ratelimit", "ratelimit"))),
        }

    def step(self, case, **more):
        """Exit code, output, and whether the status file is still the one of an earlier run."""
        crate, start, before, status, out, variables = case
        write(status, "earlier\n")
        code, text = self.tail(crate + "/check-with-rattle.sh", start, before, out, **{**variables, **more})
        return code, text, read(status) == "earlier\n"

    def test_source_changed_after_the_proof(self):
        """The last check before the status file: a source that changes after proved-build.sh ended."""
        lists = {"money": ["verified.log.sources"], "ratelimit": ["verified.log.sources"], "mail": ["proof.log.sources", "proof-mailer.log.sources"],
                 "observe": ["build.log.sources"]}
        for crate, case in self.steps().items():
            with self.subTest(crate=crate):
                self.mode("good" if crate == "civil" else "ok")
                code, text, earlier = self.step(case)
                self.assertEqual((code, earlier), (0, False), text)
            for name in lists.get(crate, ["proof.log.sources"]):
                for at in ((1, 2) if crate == "observe" else (1,)):   # prove.sh checks too
                    with self.subTest(crate=crate, list=name, at=at):
                        late = self.late(crate, name, at)
                        source = read(late["LATE_FILE"])
                        code, text, earlier = self.step(case, **late)
                        write(late["LATE_FILE"], source)
                        self.assertNotEqual(code, 0, text)
                        self.assertIn("not those that the proof is of", text)
                        self.assertTrue(earlier, text)

    UNPROVED = ("unproved", "unproved_last", "unproved_below", "unproved_here", "alias")   # Bazel exits 0 and says "up-to-date" in each

    def test_no_proof_no_status(self):
        """Nothing built, a module with another source, an answer of aquery that ends with an error: the status file is left alone."""
        modules = {"civil": "LANE_MODULE", "files": "BAZEL_MODULE", "mail": "LANE", "money": "PROOF_MODULE", "ratelimit": "MODULE_DIR"}
        for crate, case in self.steps().items():
            for bad in ("nothing", "nothing_to_build", *self.UNPROVED, *(["partquery", "noisequery"] if crate in ("money", "observe") else []), "other source"):
                with self.subTest(crate=crate, bad=bad):
                    more = {}
                    if bad == "other source":
                        # prove.sh of observe has its module in OUT/proof
                        module = self.make_module("other-" + crate) if crate in modules else os.path.join(case[4], "proof")
                        more = {modules[crate]: module} if crate in modules else {}
                        shutil.rmtree(module, ignore_errors=True)
                        shutil.copytree(os.path.join(self.tree, crate), os.path.join(module, crate))
                        write(os.path.join(module, "MODULE.bazel"), "")
                        write(os.path.join(module, crate, "src/lib.rt"), "// another source\n")
                    self.mode("ok" if bad == "other source" else bad)
                    code, text, earlier = self.step(case, **more)
                    self.assertNotEqual(code, 0, text)
                    self.assertTrue(earlier, text)
        self.copy_crate("lists")   # it writes no status file: the exit status is all
        module = self.make_module("other-lists")
        shutil.copytree(os.path.join(self.tree, "lists"), os.path.join(module, "lists"))
        lists = lambda: self.tail("lists/check-with-rattle.sh", "# 6", "mod=$MOD", os.path.join(self.work, "o-n"), MOD=module, VERIFY="1")
        for bad in ("nothing", "nothing_to_build", *self.UNPROVED):
            self.mode(bad)
            self.assertNotEqual(lists()[0], 0)
        self.mode("ok")
        code, text = lists()
        self.assertEqual(code, 0, text)
        write(os.path.join(module, "lists/src/lib.rt"), "// another source\n")
        self.assertNotEqual(lists()[0], 0)

    def test_proof_asked_for_without_a_module(self):
        cases = self.steps()
        self.mode("ok")
        for crate, more in (("mail", dict(LANE="/no/module")), ("money", dict(PROOF_MODULE="/no/module")), ("ratelimit", dict(MODULE_DIR="/no/module")),
                            ("files", dict(MUTATE="1", PROVE="0")), ("money", dict(MUTATE="1", PROVE="0")), ("observe", dict(MUTATE="1", PROVE="0")),
                            ("ratelimit", dict(MUTATE="1", VERIFY="0")), ("ratelimit", dict(MUTATE="1", VERIFY="", MODULE_DIR="/no/module"))):
            with self.subTest(crate=crate, more=more):
                code, text, earlier = self.step(cases[crate], **more)
                self.assertNotEqual(code, 0, text)
                self.assertTrue(earlier, text)
        crate, start, before, status, out, variables = cases["mail"]   # it writes the file, says not-run, and fails
        before = before.replace("PROOF=1; mutants_asked=; proof_asked=1", "PROOF=1; mutants_asked=1; proof_asked=")
        code, text = self.tail("mail/check-with-rattle.sh", start, before, out, LANE="/no/module", MUTANTS="1")
        self.assertNotEqual(code, 0, text)
        self.assertEqual(json.loads(read(status))["proved"], [])

    def test_failed_library_and_accepted_bug(self):
        cases = self.steps()
        self.mode("library_fail")
        code, text, _ = self.step(cases["mail"])
        self.assertEqual(code, 1, text)
        st = json.loads(read(cases["mail"][3]))
        self.assertEqual((st["verified_build"], st["proved"], st["shell"]["proved"]), ("failed", [], True))
        self.mode("ok")   # it accepts every planted bug
        code, text, _ = self.step(cases["civil"])
        self.assertEqual(code, 1, text)
        self.assertGreater(json.loads(read(cases["civil"][3]))["tested"]["planted_bugs"]["accepted"], 0)
        code, text, _ = self.step(cases["ratelimit"], MUTATE="1", MOD=self.make_module("s-rl-b"))
        self.assertEqual(code, 1, text)
        for crate, more in (("ratelimit", dict(MUTATE="1", MOD="/no/module")), ("civil", dict(MOD="/no/module"))):   # they cannot be tried
            code, text, earlier = self.step(cases[crate], **more)
            self.assertEqual((code, earlier), (1, True), text)

    def test_planted_bugs_are_counted(self):
        """With planted bugs, on an undisturbed tree: exit 0, every bug refused, and tools/libraries/table.py reads the count."""
        cases = self.steps()
        self.mode("good")
        for crate, links in (("civil", ()), ("files", ("authz", "ws")), ("mail", ("core", "json", "authz", "observe")), ("money", ()),
                             ("observe", ("json", "authz")), ("ratelimit", ())):
            with self.subTest(crate=crate):
                code, text, earlier = self.step(cases[crate], MUTATE="1", MUTANTS="1", MOD=self.make_module("p-" + crate, *links))
                self.assertEqual((code, earlier), (0, False), text)
                if crate == "ratelimit":   # its script has a list of its own
                    self.assertGreater(table_bugs(cases[crate][3]), 0, text)
                    continue
                bugs = sum(len(json.loads(read(os.path.join(self.tree, crate, sub, "planted.json")))) for sub in (("", "tz") if crate == "civil" else ("",)))
                self.assertEqual(table_bugs(cases[crate][3]), bugs, text)

    def test_observe_reads_trial_and_flags(self):
        case = self.steps()["observe"]
        self.mode("trial_fail")
        code, text, earlier = self.step(case)
        self.assertNotEqual(code, 0, text)
        self.assertTrue(earlier, text)
        self.mode("ok")
        code, text, _ = self.step(case, AQUERY_AXIOM="Prim.Axiom.lem Prim.Axiom.two")
        self.assertEqual(code, 0, text)
        st = json.loads(read(case[3]))
        self.assertEqual((st["axioms"], st["unproved_modules"]), (["Prim.Axiom.lem", "Prim.Axiom.two"], ["io-error"]))
        self.assertIn("Target //observe/shell:cascabel_observe_shell up-to-date", read(os.path.join(case[4], "proof/build.log")))

    def test_fetch_wants_the_log_of_these_targets_and_sources(self):
        self.copy_crate("fetch", "core", "authz")
        mod = self.make_module("f", "fetch", "core", "authz")
        out = os.path.join(self.work, "o-f")
        os.makedirs(out)
        both, one, shell = (os.path.join(out, n) for n in ("both.log", "one.log", "shell.log"))
        self.mode("ok")
        for log, targets in ((both, ["//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook"]), (one, ["//fetch:cascabel_fetch"]),
                             (shell, ["//fetch/shell:cascabel_fetch_shell"])):
            code, text = self.run_("bash", self.helper, mod, log, *targets)
            self.assertEqual(code, 0, text)
        step = lambda **more: self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', self.FETCH, out, **more)
        status = os.path.join(self.tree, "fetch/status.json")
        self.assertEqual(step()[0], 0)
        self.assertEqual(json.loads(read(status))["proved"], [])
        self.assertEqual(step(PROOF_LOG=both, SHELL_LOG=shell)[0], 0)
        for wrong in (dict(PROOF_LOG=one), dict(PROOF_LOG=shell), dict(PROOF_LOG=both, SHELL_LOG=both)):
            with self.subTest(wrong=wrong):
                self.assertNotEqual(step(**wrong)[0], 0)
        with open(os.path.join(self.tree, "fetch/src/lib.rt"), "a", encoding="utf-8") as fh:
            fh.write("// changed after both builds\n")
        write(status, "earlier\n")
        self.assertEqual(self.run_("bash", self.helper, mod, both, "//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook")[0], 0)
        self.assertEqual(step(PROOF_LOG=both, SHELL_LOG=shell)[0], 1)   # one of these sources, one of older ones
        self.assertEqual(json.loads(read(status))["proved"], ["cascabel_fetch", "cascabel_webhook"])
        self.assertEqual(self.run_("bash", self.helper, mod, shell, "//fetch/shell:cascabel_fetch_shell")[0], 0)
        self.assertEqual(step(PROOF_LOG=one, SHELL_LOG=shell)[0], 1)
        self.assertEqual(json.loads(read(status))["proved"], ["cascabel_fetch_shell"])
        with open(os.path.join(self.tree, "fetch/src/lib.rt"), "a", encoding="utf-8") as fh:
            fh.write("// changed again\n")
        for old in (dict(PROOF_LOG=both), dict(SHELL_LOG=shell)):
            with self.subTest(old=old):
                code, text = step(**old)
                self.assertNotEqual(code, 0, text)
                self.assertIn("not those that the proof is of", text)
                self.assertEqual(json.loads(read(status))["proved"], [])

    def test_proved_build_every_target_and_the_module(self):
        self.copy_crate("money")
        log = os.path.join(self.work, "two.log")
        two = ("//money:cascabel_money", "//money/decl:cascabel_money_decl")
        mod = self.make_module("m-copy2")
        copy = os.path.join(mod, "money")
        shutil.copytree(os.path.join(self.tree, "money"), copy)
        build = lambda **more: self.run_("bash", self.helper, mod, log, *two, **more)
        self.mode("ok")
        code, text = build()
        self.assertEqual(code, 0, text)
        self.assertEqual(sorted(n for n in os.listdir(self.work) if n.startswith("two.log")), ["two.log", "two.log.lock", "two.log.sources"])
        self.mode("nothing_to_build")
        self.assertEqual(build()[0], 2)
        self.mode("first_skipped")
        self.assertEqual(build()[0], 2)
        self.mode("second_skipped")
        code, text = build()
        self.assertEqual(code, 2, text)
        self.assertIn("without building " + two[1], text)
        self.assertEqual(sorted(n for n in os.listdir(self.work) if n.startswith("two.log")), ["two.log", "two.log.lock"])
        self.mode("ok")
        lib = os.path.join(copy, "src/lib.rt")
        original = read(lib)
        code, text = build(EDIT=lib)   # the module's copy changes while Bazel runs, the checkout does not
        self.assertEqual(code, 2, text)
        self.assertIn("any more", text)
        self.assertFalse(os.path.exists(log + ".sources"))
        write(lib, original + "\n")   # before the build: Bazel is not even started
        write(log, "an older log\n")
        self.mode("ok")
        code, text = build()
        self.assertEqual((code, os.path.exists(os.path.join(self.bin, "count"))), (2, False), text)
        self.assertNotIn("older", read(log))
        write(lib, original)
        for name in ("BUILD.bazel", "specs/Facts.antt"):   # not only src/*.rt
            other = os.path.join(copy, name)
            text = read(other)
            write(other, text + "\n")
            self.assertEqual(build()[0], 2, name)
            write(other, text)
        extra = os.path.join(copy, "src/extra.rt")
        write(extra, "")
        self.assertEqual(build()[0], 2)
        os.unlink(extra)
        os.unlink(os.path.join(copy, "src/tax.rt"))
        self.assertEqual(build()[0], 2)
        shutil.rmtree(os.path.join(copy, "src"))
        self.assertEqual(build()[0], 2)
        shutil.rmtree(copy)
        self.assertEqual(build()[0], 2)

    def test_small_refusals(self):
        self.copy_crate("money")
        mod, log, target = self.make_module("m-s", "money"), os.path.join(self.work, "small.log"), "//money:cascabel_money"
        build = lambda *args, **more: self.run_("bash", "tools/evidence/proved-build.sh", *args, **more)[0]
        elsewhere = os.path.join(self.work, "elsewhere")
        os.makedirs(os.path.join(elsewhere, "tools/evidence"))
        self.mode("ok")
        self.assertEqual(build(mod, log, target, CDPATH=elsewhere), 0)
        self.assertEqual(build(mod, log), 2)
        self.assertEqual(build(self.make_module("m-empty"), log, target), 2)
        self.assertEqual(build(mod, log + "\n", target), 2)
        self.assertEqual(build(mod, log, target), 0)
        listed = log + ".sources"
        self.assertNotEqual(self.run_("python3", "-B", self.sources, "bind", listed, log)[0], 0)
        write(listed, read(listed) + "log " + "0" * 64 + "\n")
        self.assertNotEqual(self.run_("python3", "-B", self.sources, "check", listed)[0], 0)

    def test_a_server_of_bazel_does_not_keep_the_lock(self):
        self.copy_crate("money")
        mod = self.make_module("m-srv", "money")
        log = os.path.join(self.work, "srv.log")
        self.mode("server")
        try:
            self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money")[0], 0)
            code, text = self.run_("bash", self.helper, mod, log, "//money:cascabel_money", BAZEL="/no/bazel")
            self.assertNotIn("another run is writing", text)
        finally:
            subprocess.run(["kill", read(os.path.join(self.bin, "server")).strip()], check=False)

    def test_testkit_wants_the_log_of_its_target(self):
        self.copy_crate("testkit", "db/schema")
        self.mode("ok")
        out = os.path.join(self.work, "o-other")
        log = os.path.join(out, "testkit/proof.log")
        self.assertEqual(self.run_("bash", self.helper, self.make_module("n-tk", "testkit"), log, "//testkit/shell:other")[0], 0)
        code, text = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=4", out, PROOF_LOG=log)
        self.assertEqual(code, 1, text)
        self.assertEqual(json.loads(read(os.path.join(self.tree, "testkit/status.json")))["proved"], [], text)

    def test_failed_build_after_a_good_one(self):
        """The status file of the good run must not go on saying proved, with or without planted bugs."""
        cases = self.steps()
        planted = lambda c: dict(MUTATE="1", MUTANTS="1", MOD=self.make_module("late-b-" + c))
        for name, more in (("civil", {}), ("mail", {}), ("mail", planted("mail")), ("money", {}), ("money", planted("money")),
                           ("ratelimit", {}), ("ratelimit", planted("ratelimit"))):
            case = cases[name]
            for bad in ("fail", "fail_after_summary", "once"):
                with self.subTest(crate=name, planted=bool(more), bad=bad):
                    self.mode("good")
                    self.assertEqual(self.step(case)[0], 0)
                    self.assertTrue(json.loads(read(case[3]))["proved"])
                    self.mode(bad)
                    code, text = self.tail(name + "/check-with-rattle.sh", case[1], case[2], case[4], **{**case[5], **more})
                    self.assertEqual(code, 1, text)
                    self.assertEqual(json.loads(read(case[3]))["proved"], [], text)
                    self.assertIn(table_bugs(case[3]), (None, 0), text)
                    self.assertIn(json.loads(read(case[3]))["tested"].get("planted_bugs"), (None, "none run", "not run"), text)

    def test_refused_log_after_a_good_one(self):
        """fetch and testkit read a log: one that they refuse leaves no status file that says proved."""
        self.copy_crate("fetch", "core", "authz", "testkit", "db/schema")
        both = ("//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook")
        f_mod, t_mod = self.make_module("r-f", "fetch", "core", "authz"), self.make_module("r-t")
        for crate, before in (("fetch", self.FETCH), ("testkit", "refused=4")):
            out = os.path.join(self.work, "o-r-" + crate)
            log = os.path.join(out, "testkit/proof.log" if crate == "testkit" else "p.log")
            os.makedirs(out)
            source = os.path.join(self.tree, crate, "src/lib.rt")
            original = read(source)
            make = lambda: (self.run_("bash", self.helper, f_mod, log, *both) if crate == "fetch" else
                            self.run_("bash", "testkit/scripts/prove.sh", MOD=t_mod, OUT=out))[0]
            check = lambda: self.tail(crate + "/check-with-rattle.sh", 'echo "== status.json"', before, out, PROOF_LOG=log)
            proved = lambda: json.loads(read(os.path.join(self.tree, crate, "status.json")))["proved"]

            def failed_build():
                self.mode("fail")
                self.assertNotEqual(make(), 0)

            def unbound_list():   # saved by hand, without the hash of the log
                lines = read(log + ".sources").splitlines(True)
                write(log + ".sources", "".join(ln for ln in lines if not ln.startswith("log ")))

            for name, spoil in (("failed build", failed_build), ("changed source", lambda: write(source, original + "// later\n")),
                                ("changed log", lambda: write(log, "x\n" + read(log))), ("list without the hash of the log", unbound_list),
                                ("no log", lambda: os.unlink(log))):
                with self.subTest(crate=crate, log=name):
                    self.mode("ok")
                    self.assertEqual(make(), 0)
                    code, text = check()
                    self.assertEqual(code, 0, text)
                    self.assertTrue(proved())
                    spoil()
                    code, text = check()
                    write(source, original)
                    self.assertEqual(code, 1, text)
                    self.assertEqual(proved(), [])

    def test_each_script_builds_and_asks_for_its_own_targets(self):
        cases = self.steps()
        self.copy_crate("lists")
        cases["lists"] = ("lists", "# 6", "mod=$MOD", os.path.join(self.work, "none"), os.path.join(self.work, "s-lists"),
                          dict(VERIFY="1", MOD=self.make_module("s-m-lists", "lists")))
        self.mode("good")
        for crate, log, targets in (
                ("civil", "proof.log", ("civil:cascabel_civil", "civil/tz:cascabel_civil_tz")), ("files", "proof.log", ("files:cascabel_files",)),
                ("lists", "verify.log", ("lists:cascabel_lists",)), ("mail", "proof.log", ("mail:cascabel_mail",)),
                ("mail", "proof-mailer.log", ("mail/mailer:cascabel_mailer",)), ("money", "verified.log", ("money:cascabel_money",)),
                ("observe", "proof/build.log", ("observe:cascabel_observe", "observe/shell:cascabel_observe_shell")),
                ("ratelimit", "verified.log", ("ratelimit:cascabel_ratelimit",))):
            with self.subTest(crate=crate, log=log):
                case, asked = cases[crate], os.path.join(self.bin, "asked")
                write(asked, "")
                write(os.path.join(self.bin, "calls"), "")
                write(os.path.join(case[4], "mutate.log"), 'REFUSED old\nMUTANTS {"planted":1,"refused":1,"names":[]}\n')   # of an earlier run
                code, text, _ = self.step(case)
                self.assertEqual(code, 0, text)
                for target in targets:
                    self.assertIn("Target //%s up-to-date:" % target, read(os.path.join(case[4], log)))
                if crate in ("money", "observe"):
                    self.assertIn('mnemonic("RattleTheorem", //%s)' % targets[0], read(asked))
                self.assert_calls_in(os.path.join(case[4], "proof") if crate == "observe" else next(
                    v for k, v in case[5].items() if k in ("LANE_MODULE", "BAZEL_MODULE", "LANE", "PROOF_MODULE", "MODULE_DIR") or (crate, k) == ("lists", "MOD")),
                    also=case[5].get("MOD") if crate == "civil" else None)
                if crate == "observe":
                    self.assertIn(" //observe:cascabel_observe.dev ", self.calls("run")[0])
                if crate not in ("civil", "lists"):   # civil runs them
                    self.assertIn(json.loads(read(case[3]))["tested"].get("planted_bugs"), (None, "none run", "not run"))

        self.copy_crate("testkit", "db/schema")
        module = self.make_module("s-m-testkit")
        write(os.path.join(self.bin, "calls"), "")
        self.assertEqual(self.run_("bash", "testkit/scripts/prove.sh", MOD=module, OUT=os.path.join(self.work, "s-testkit"))[0], 0)
        self.assert_calls_in(module)
        self.assertIn(" //testkit:cascabel_testkit.dev ", self.calls("run")[0])

    def calls(self, *verbs):
        return [ln for ln in read(os.path.join(self.bin, "calls")).splitlines() if ln.split(" ")[0] in verbs]

    def assert_calls_in(self, module, also=None):
        """Every build, run and aquery was started in MODULE (or in ALSO, the module of the planted bugs), not where the script was."""
        calls = self.calls("build", "run", "aquery")
        self.assertTrue(calls)
        for call in calls:
            self.assertTrue(any(call.split(" ", 1)[1].startswith(os.path.realpath(m) + " ") for m in (module, also) if m), call)
        self.assertTrue(any(call.startswith("build " + os.path.realpath(module) + " ") for call in calls), calls)

    def test_the_folders_that_a_crate_needs_count_too(self):
        self.copy_crate("files", "authz", "ws")
        mod, log = self.make_module("m-dep", "files", "ws"), os.path.join(self.work, "dep.log")
        shutil.copytree(os.path.join(self.tree, "authz"), os.path.join(mod, "authz"))
        self.mode("ok")
        build = lambda: self.run_("bash", self.helper, mod, log, "//files:cascabel_files")[0]
        self.assertEqual(build(), 0)
        source = os.path.join(self.tree, "authz/src/lib.rt")
        original = read(source)
        check = lambda: self.run_("python3", "-B", self.sources, "check", log + ".sources")[0]
        new = os.path.join(self.tree, "authz/src/new.rt")
        write(new, "")
        self.assertNotEqual(check(), 0)
        os.unlink(new)
        self.assertEqual(check(), 0)
        os.unlink(source)
        self.assertNotEqual(check(), 0)
        write(source, original + "// later\n")
        self.assertNotEqual(self.run_("python3", "-B", self.sources, "check", log + ".sources")[0], 0)
        self.assertEqual(build(), 2)   # the copy in the module is of other sources now

    def test_testkit_keeps_the_status_file_if_status_py_fails(self):
        self.copy_crate("testkit", "db/schema")
        status = os.path.join(self.tree, "testkit/status.json")
        write(status, "earlier\n")
        code, text = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=none; mkdir -p \"$out/testkit\"", os.path.join(self.work, "o-f"))
        self.assertNotEqual(code, 0, text)
        self.assertEqual(read(status), "earlier\n")
        code, text = self.tail("testkit/check-with-rattle.sh", 'echo "== status.json"', "refused=4", self.tree)   # OUT is the checkout
        self.assertEqual(code, 0, text)
        self.assertEqual(json.loads(read(status))["crate"], "cascabel_testkit")

    def test_started_through_the_link_in_the_module(self):
        """The module has the folders of the libraries and not tools/."""
        for crate, case in self.steps().items():
            with self.subTest(crate=crate):
                _, start, before, status, out, variables = case
                mod = self.make_module("via-" + crate, *(n for n in os.listdir(self.tree) if n != "tools" and os.path.isdir(os.path.join(self.tree, n))))
                variables = {k: mod if k in ("LANE_MODULE", "BAZEL_MODULE", "LANE", "PROOF_MODULE", "MODULE_DIR") else v for k, v in variables.items()}
                self.mode("good")
                code, text = self.tail(crate + "/check-with-rattle.sh", start, before, out, via=mod, **variables)
                self.assertEqual(code, 0, text)
                self.assertTrue(json.loads(read(status))["proved"])
        self.copy_crate("lists", "fetch", "testkit", "db/schema")
        mod = self.make_module("via-others", *(n for n in os.listdir(self.tree) if n != "tools" and os.path.isdir(os.path.join(self.tree, n))))
        with self.subTest(crate="lists"):
            code, text = self.tail("lists/check-with-rattle.sh", "# 6", "mod=$MOD", os.path.join(self.work, "v-lists"), via=mod, VERIFY="1", MOD=mod)
            self.assertEqual(code, 0, text)
        for crate, before in (("fetch", self.FETCH), ("testkit", "refused=4")):   # these read a log
            with self.subTest(crate=crate):
                out = os.path.join(self.work, "v-" + crate)
                log = os.path.join(out, "testkit/proof.log" if crate == "testkit" else "p.log")
                if crate == "testkit":
                    mod = self.make_module("via-t", "testkit", "db")   # prove.sh makes these two links itself, also over the one it was started through
                code, text = (self.run_("bash", self.helper, mod, log, "//fetch:cascabel_fetch", "//fetch/webhook:cascabel_webhook") if crate == "fetch" else
                              self.run_("bash", os.path.join(mod, "testkit/scripts/prove.sh"), MOD=mod, OUT=out))
                self.assertEqual(code, 0, text)
                code, text = self.tail(crate + "/check-with-rattle.sh", 'echo "== status.json"', before, out, via=mod, PROOF_LOG=log)
                self.assertEqual(code, 0, text)
                self.assertTrue(json.loads(read(os.path.join(self.tree, crate, "status.json")))["proved"])

    def test_race_keeps_the_first_log(self):
        """The second run takes nothing from the first: its log and list are whole when it ends."""
        self.copy_crate("money")
        mod = self.make_module("m-keep", "money")
        log = os.path.join(self.work, "keep.log")
        self.mode("ok")
        self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money")[0], 0)
        pair = read(log), read(log + ".sources")
        holder = subprocess.Popen(["python3", "-c", "import fcntl, sys; f = open(sys.argv[1], 'a'); fcntl.flock(f, fcntl.LOCK_EX); print('held', flush=True); sys.stdin.read()",
                                   log + ".lock"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        try:
            holder.stdout.readline()
            self.assertEqual(self.run_("bash", self.helper, mod, log, "//money:cascabel_money")[0], 2)
            self.assertEqual((read(log), read(log + ".sources")), pair)
        finally:
            holder.communicate("")

    def test_a_module_that_links_to_another_checkout(self):
        """The usual module has links: one that leads to other sources is refused, at the top and below it, and so is a copy without a BUILD.bazel."""
        self.copy_crate("money")
        log, target = os.path.join(self.work, "link.log"), "//money:cascabel_money"
        other = os.path.join(self.work, "other/money")
        shutil.copytree(os.path.join(self.tree, "money"), other)
        self.mode("ok")
        build = lambda mod: self.run_("bash", self.helper, mod, log, target)
        mod = self.make_module("m-link")
        os.symlink(other, os.path.join(mod, "money"))
        code, text = build(mod)
        self.assertEqual(code, 2, text)
        self.assertIn("is not", text)
        mod = self.make_module("m-link-below")
        copy = os.path.join(mod, "money")
        shutil.copytree(os.path.join(self.tree, "money"), copy)
        self.assertEqual(build(mod)[0], 0)
        shutil.rmtree(os.path.join(copy, "src"))
        os.symlink(os.path.join(other, "src"), os.path.join(copy, "src"))
        self.assertEqual(build(mod)[0], 2)
        os.unlink(os.path.join(copy, "src"))
        shutil.copytree(os.path.join(other, "src"), os.path.join(copy, "src"))
        self.assertEqual(build(mod)[0], 0)
        planted = os.path.join(copy, "planted.json")   # only a status.json may differ
        text = read(planted)
        write(planted, text + "\n")
        self.assertEqual(build(mod)[0], 2)
        write(planted, text)
        for name in ("tools", "money/none"):   # links that lead nowhere
            os.symlink("/no/such/folder", os.path.join(mod, name))
            self.assertEqual(build(mod)[0], 2, name)
            os.unlink(os.path.join(mod, name))
        self.assertEqual(build(mod)[0], 0)
        os.unlink(os.path.join(copy, "BUILD.bazel"))
        self.assertEqual(build(mod)[0], 2)

    def test_modules_that_are_right(self):
        """Not refused: the checkout itself, a relative BAZEL, a build folder, and a copy without a package that is not built or a report, or with another status.json."""
        self.copy_crate("money")
        log, target = os.path.join(self.work, "right.log"), "//money:cascabel_money"
        self.mode("ok")
        code, text = self.run_("bash", self.helper, self.tree, log, target)
        self.assertEqual(code, 0, text)
        mod = self.make_module("m-right")
        copy = os.path.join(mod, "money")
        shutil.copytree(os.path.join(self.tree, "money"), copy)
        shutil.rmtree(os.path.join(copy, "decl"))   # a Bazel package of its own
        os.unlink(os.path.join(copy, "USAGE.md"))
        write(os.path.join(copy, "status.json"), "{}\n")   # the check has written another one since the copy
        write(os.path.join(mod, "build/x"), "")
        write(os.path.join(self.tree, "build/y"), "")
        code, text = self.run_("bash", self.helper, mod, log, target, cwd=self.work, BAZEL="bin/bazel")
        self.assertEqual(code, 0, text)
        os.unlink(os.path.join(copy, "status.json"))
        write(os.path.join(copy, "status.json/src.rt"), "")   # a folder of that name is compared like any other
        self.assertEqual(self.run_("bash", self.helper, mod, log, target)[0], 2)
        self.mode("fail")   # Bazel fails, and a source changed: the failure may be of that change
        source = os.path.join(self.tree, "money/src/lib.rt")
        code, text = self.run_("bash", self.helper, self.tree, log, target, EDIT=source)
        self.assertEqual(code, 2, text)

    def test_fetch_shell_alone(self):
        self.copy_crate("fetch", "core", "authz")
        out = os.path.join(self.work, "o-sh")
        log = os.path.join(out, "shell.log")
        self.mode("ok")
        self.assertEqual(self.run_("bash", self.helper, self.make_module("m-sh", "fetch", "core", "authz"), log, "//fetch/shell:cascabel_fetch_shell")[0], 0)
        for more, proved, still_open in (({}, [], ["cascabel_fetch", "cascabel_webhook", "cascabel_fetch_shell"]),
                                         (dict(SHELL_LOG=log), ["cascabel_fetch_shell"], ["cascabel_fetch", "cascabel_webhook"])):
            with self.subTest(more=more):
                code, text = self.tail("fetch/check-with-rattle.sh", 'echo "== status.json"', self.FETCH, out, **more)
                self.assertEqual(code, 0, text)
                st = json.loads(read(os.path.join(self.tree, "fetch/status.json")))
                self.assertEqual((st["proved"], [x.split(":")[0] for x in st["open"]]), (proved, still_open))

    def test_no_module_and_no_proof_asked_for(self):
        """The default run without a module: "not run" is written. mail's own lines say what was asked for."""
        cases = self.steps()
        self.mode("ok")
        for crate, name, module, exits in (("money", "PROVE", "PROOF_MODULE", 1), ("ratelimit", "VERIFY", "MODULE_DIR", 0)):   # money wants PROVE=0 to be said
            with self.subTest(crate=crate):
                code, text, earlier = self.step(cases[crate], **{name: "", module: "/no/module"})
                self.assertEqual((code, earlier), (exits, False), text)
                self.assertFalse(json.loads(read(cases[crate][3]))["proved"])
        crate, start, before, status, out, variables = cases["mail"]
        own = [ln for ln in read(os.path.join(self.tree, "mail/check-with-rattle.sh")).split("\n") if re.match(r"proof_asked=|mutants_asked=|PROOF=|MUTANTS=", ln)]
        self.assertEqual(len(own), 4)
        before = "\n".join(own) + "\n" + before.split("; MUTANTS=")[0]
        for more, good in (({}, True), (dict(PROOF="1"), False), (dict(MUTANTS="1"), False)):
            with self.subTest(mail=more):
                code, text = self.tail("mail/check-with-rattle.sh", start, before, out, LANE="/no/module", **more)
                self.assertEqual(code == 0, good, text)
        case = cases["ratelimit"]
        code, text = self.tail("ratelimit/check-with-rattle.sh", case[1], "passed=5; failed=1; refused=3", case[4], **case[5])
        self.assertEqual(code, 1, text)

    def test_default_runs(self):
        """With a module and nothing asked for, money, ratelimit and mail prove. Told not to, or not asked, no script builds, and the run passes."""
        cases = self.steps()
        self.copy_crate("lists")
        cases["lists"] = ("lists", "# 6", "mod=/no/module", os.path.join(self.work, "none"), os.path.join(self.work, "d-lists"), {})
        mail = "\n".join(ln for ln in read(os.path.join(self.tree, "mail/check-with-rattle.sh")).split("\n") if re.match(r"proof_asked=|mutants_asked=|PROOF=", ln))
        cases["mail"] = (*cases["mail"][:2], mail + "\n" + self.MAIL.split("; MUTANTS=")[0] + "; MUTANTS=0", *cases["mail"][3:])
        self.mode("ok")
        calls = os.path.join(self.bin, "calls")
        for crate, more, builds in (("money", dict(PROVE=""), True), ("ratelimit", dict(VERIFY=""), True), ("mail", {}, True),
                                    ("money", dict(PROVE="0"), False), ("ratelimit", dict(VERIFY="0"), False), ("mail", dict(PROOF="0"), False),
                                    ("files", dict(PROVE=""), False), ("observe", dict(PROVE="0"), False), ("lists", dict(VERIFY=""), False)):
            with self.subTest(crate=crate, more=more):
                write(calls, "")
                code, text, earlier = self.step(cases[crate], **more)
                self.assertEqual((code, bool(self.calls("build"))), (0, builds), text)
                if crate != "lists":
                    self.assertFalse(earlier)
                    st = json.loads(read(cases[crate][3]))
                    self.assertEqual(bool(st["proved"]), builds, text)
                    if crate in ("observe", "mail", "ratelimit"):   # they also have it in a word
                        self.assertEqual(st.get("verdict", st.get("verified_build")), "proved" if builds else "not-run" if crate == "mail" else "not run")

    def test_an_accepted_bug_fails_every_script(self):
        cases = self.steps()
        self.mode("ok")   # it accepts every planted bug
        for crate, links in (("files", ("authz", "ws")), ("mail", ("core", "json", "authz", "observe")), ("money", ()), ("observe", ("json", "authz"))):
            with self.subTest(crate=crate):
                code, text, earlier = self.step(cases[crate], MUTATE="1", MUTANTS="1", MOD=self.make_module("a-" + crate, *links))
                self.assertIn("ACCEPTED", text)
                self.assertEqual((code, earlier), (1, True), text)

    def test_testkit_relative_out(self):
        self.copy_crate("testkit", "db/schema")
        self.mode("ok")
        code, text = self.run_("bash", "testkit/scripts/prove.sh", MOD=self.make_module("m-rel"), OUT="o-rel")
        self.assertEqual(code, 0, text)
        self.assertTrue(os.path.isfile(os.path.join(self.tree, "o-rel/testkit/proof.log.sources")))

    def test_zero_checks_is_no_pass(self):
        """The lines that read a self-check's count, run on their own: 5 checks pass and 0 do not."""
        for crate, start, log, line in (
                ("fetch", "grep -q '^fetch_check:", "fetch_check.out", "fetch_check: %d passed, 0 failed"),
                ("fetch", "grep -q '^fetch queue", "fetch_queue_check.out", "fetch queue self-check: %d passed, 0 failed"),
                ("files", "count()", "files_check.log", "files_check: %d checks, 0 failed"),
                ("lists", 'grep -q "^lists check:', "lists_check.log", "lists check: %d checks, 0 failed"),
                ("lists", 'grep -q "^lists columns', "lists_columns_check.log", "lists columns check: %d checks, 0 failed"),
                ("lists", 'grep -q "^lists report', "lists_report.log", "lists report example: %d checks, 0 failed"),
                ("money", "checks=$(sed", "money_check.out", "money_check: %d checks, 0 failed"),
                ("observe", "summary=$(", "self_check.log", "observe self-check: %d checks, 0 failed")):
            lines = [ln.strip() for ln in read(os.path.join(ROOT, crate, "check-with-rattle.sh")).split("\n") if ln.strip().startswith(start)]
            self.assertTrue(lines, (crate, start))
            after = {"files": '\nx=$(count files_check "$OUT/files_check.log"); [ -n "$x" ]', "money": '\n[ -n "$checks" ]'}.get(crate, "")
            for text in lines:
                for n in (5, 0):
                    with self.subTest(crate=crate, line=text, n=n):
                        for name in (log, log.replace(".log", "_sqlite.log")):
                            write(os.path.join(self.work, name), line % n + "\n")
                        code, out = self.run_("bash", "-c", "set -euo pipefail\n" + text + after, OUT=self.work, out=self.work)
                        self.assertEqual(code == 0, n == 5, out)

    def test_no_count_and_no_example_is_no_pass(self):
        lines = read(os.path.join(ROOT, "files/check-with-rattle.sh")).split("\n")
        guard = [ln for ln in lines if ln.startswith('[ -n "$pure_checks" ]')]
        self.assertEqual(len(guard), 1)
        for pure, store in (("5", "3"), ("", "3"), ("5", "")):
            code, out = self.run_("bash", "-c", "set -euo pipefail\n" + guard[0], pure_checks=pure, store_checks=store)
            self.assertEqual(code == 0, bool(pure and store), out)
        text = read(os.path.join(ROOT, "lists/check-with-rattle.sh"))
        part = text[text.index("# 5\n"):text.index("# 6\n")]
        for empty in (None, "notes.rs", "report.rs"):   # an example without its marks, and nothing in USAGE.md either
            with self.subTest(empty=empty):
                here = os.path.join(self.work, "lists-" + str(empty))
                usage = read(os.path.join(ROOT, "lists/USAGE.md"))
                for name, mark in (("notes.rs", "usage"), ("report.rs", "usage-columns")):
                    example = read(os.path.join(ROOT, "lists/examples", name))
                    if name == empty:
                        example = "fn main() {}\n"
                        usage = usage.replace("```rust " + mark + "\n", "```rust\n")
                    write(os.path.join(here, "examples", name), example)
                write(os.path.join(here, "USAGE.md"), usage)
                code, out = self.run_("bash", "-c", "set -euo pipefail\n" + part, here=here, out=here)
                self.assertEqual(code == 0, empty is None, out)


if __name__ == "__main__":
    unittest.main()
