"""The planted-bug scripts that once edited a file of the checkout, or a copy that they only knew by its path:

    css/tests/policy_mutants.py, crypto/fernet/scripts/mutate.py, mail/scripts/mutate_test_sink.py,
    client/wasm/proof-checks/check-proofs.sh --bazel --mutants

They must never write into the checkout or into a folder that somebody else made, and a tool that is missing, or that
fails for another reason than the planted bug, must not end in "caught", "refused" or "killed".

Each test runs the real script in a small checkout of its own, with stand-ins for Rattle, Bazel and AnTT. A stand-in
accepts sources that are those of the checkout and refuses all others, as a check that catches every bug would. MODE
makes it fail in some other way, and what the file `during` says happens in its call number AT, when it has read the sources.
It also writes down in what the sources differ: each time that must be one bug of the list, and nothing else. Proves nothing.
"""

import ast
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
IGNORE = shutil.ignore_patterns("build", "target", "bazel-*", ".tmp", "*.log", "__pycache__")
FOREIGN = {"src/lib.rt": "foreign\n", "src/policy.rt": "foreign\n", "src/encode.rt": "foreign\n", "src/keep": "mine\n", "notes": "mine\n"}

# What every stand-in begins with. `same FOLDER AS LIST`: the sources of FOLDER are those of the folder AS. The difference
# becomes the next file of LIST.
COMMON = r'''#!/usr/bin/env bash
same() {
    mkdir -p "$WORK/$3"; local next; next=$(printf '%s/%04d' "$WORK/$3" "$(ls "$WORK/$3" | wc -l)")
    diff -r -U0 -x '*.orig' -x tests "$2" "$1" > "$next"
}
count() { n=$(( $(cat "$WORK/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$WORK/n"; }
replace() { mv "$1" "$WORK/away"; cp -r "$WORK/foreign" "$1"; echo "$1" > "$WORK/replaced"; }   # somebody else, at the path of the copy
during() {   # during COPY: the call number AT; COPY is what the script gave us
    diff -rq "$CHECKOUT/$WATCHED" "$PRISTINE/$WATCHED" > /dev/null || touch "$WORK/checkout-changed"
    [ "$n" != "${AT:-0}" ] || . "$WORK/during"
}
verdict() {   # verdict SAME: what this call is to find: good, bad, broken, silent or nothing
    [ "$n" != "${NOTHING_AT:-}" ] || { echo nothing; return; }
    case ${MODE:-} in
        missing) echo broken;;                                        # no such tool
        broken) [ $n -lt $AT_BUG ] && echo good || echo broken;;      # from the first bug on it fails, whatever it is given
        late) [ $n -lt $AT_BUG ] && echo good || echo bad;;           # from the first bug on it refuses everything
        early) [ $n -lt $GOOD_FROM ] && echo bad || echo good;;       # it refuses everything until the bugs are done
        accepts) echo good;;
        silent|nothing|odd|other) [ $1 = yes ] && echo good || echo $MODE;;
        *) [ $1 = yes ] && echo good || echo bad;;
    esac
}
program() {   # program VERDICT PATH: the program that this build makes
    case $1 in
        good) printf '#!/bin/sh\necho "5 checks, 0 failed"\n' > "$2";;
        bad) failing=$(cat "$WORK/named/$n" 2>/dev/null) || failing="FAIL a check"   # the check that the bug names, if it does
             printf '#!/bin/sh\necho "FAIL one more"\ncat << "END"\n%s\nEND\nexit %s\n' "$failing" "${FAILS_WITH:-1}" > "$2";;
        other) printf '#!/bin/sh\necho "FAIL another check"; exit 1\n' > "$2";;
        silent) printf '#!/bin/sh\necho "no room" >&2; exit 1\n' > "$2";;
        broken) echo "error: No space left on device" >&2; exit 1;;
        nothing) exit 0;;                                             # it says that it built, and did not
    esac
    chmod +x "$2"
}
'''

AGENT_BUILD = COMMON + r'''
count; same "$1/src" "$PRISTINE/css/src" calls && is=yes || is=no
during "$1"
[ -n "${PYTHONDONTWRITEBYTECODE:-}" ] || touch "$WORK/bytecode"   # the real one is Python
mkdir -p "$CASCABEL_AGENT_OUT"; program "$(verdict $is)" "$CASCABEL_AGENT_OUT/css_check"
'''

RATTLE = COMMON + r'''
for a; do case $a in
    cascabel_fernet=*) f=${a#*=}; copy=${f%%/src/lib.rt*} of=crypto/fernet;;
    cascabel_core=*) f=${a#*=}; copy=${f%%/core/src/lib.rt*} of=mail;;
esac; done
while [ $# -gt 0 ]; do [ "$1" != --output ] || out=$2; shift; done
count
if [ $of = mail ]; then same "$copy/mail" "$PRISTINE/mail" calls && is=yes || is=no; else same "$copy/src" "$PRISTINE/$of/src" calls && is=yes || is=no; fi
during "$copy"
program "$(verdict $is)" "$out"
'''

# client_wasm lies in client/wasm of the folder in which Bazel runs, the two small crates at its top.
BAZEL = COMMON + r'''
verb=$1; [ "$verb" != shutdown ] || exit 0
for target; do case $target in //*) break;; esac; done
crate=client/wasm of=client/wasm; [ "$verb" = run ] || { crate=.; of=client/wasm/proof-checks/${target#//:}; }
if [ "$verb" = run ]; then count; else n=0; case ${MODE:-} in broken|late|early) MODE=;; esac; fi   # these are about the trials
[ "$verb" = run ] && list=calls || list=small
same "$crate/src" "$PRISTINE/$of/src" $list && is=yes || is=no
if [ "$verb" = build ]; then   # as if a bazelrc asked for less: without each of these options it need not prove anything
    for option in --build --build_tag_filters= --nobuild_tests_only --run_validations --output_groups=default; do
        case " $* " in *" $option "*) ;; *) echo "INFO: Build completed successfully, 0 total actions"; exit 0;; esac
    done
fi
during "$PWD/$crate"
case $(verdict $is) in
    good) [ "$verb" != run ] || echo "client_wasm passes its trial, given stand-in."; echo "Target $target up-to-date:"; exit 0;;
    nothing) echo "Target //:another up-to-date:"; echo "INFO: Build completed successfully, 0 total actions"; exit 0;;
    odd) printf 'error: `f` has goals that its tactic doesn'"'"'t prove\n'; exit 37;;   # an internal error of Bazel, whatever it printed
    bad) printf 'ERROR: x:1:1: Checking the theorem of %s failed: (Exit 1): rattle failed\nerror: `f` has goals that its tactic doesn'"'"'t prove\nfound 1 error\n' "$target"; exit 1;;
    *) echo "error: No space left on device"; exit 1;;
esac
'''

# `antt check [--no-cache] FILE|PROJECT`. It says of each file what check-proofs.sh expects (the list COUNTS), and refuses
# a file if one of its folder is not as it was when it was first checked. ANTT_MODE: see `case`, for such a file.
# ANTT_REFUSES: a file that it always refuses.
ANTT = COMMON + r'''
[ "${ANTT_MODE:-}" != missing ] || { echo "error: No space left on device"; exit 1; }
for file; do :; done
says() { echo "$1$2.antt: $3 declaration(s) admitted, 0 rejected, 0 with holes"; }
if [ -d "$file" ]; then
    folder=$file/src
    while read -r name count; do says antt-specs/src/ $name $count; says antt-proofs/src/ $name $count; done < "$WORK/counts"
    echo "checked together: 9 files, 0 not, 9 all"
else
    folder=$PWD/src; name=${file##*/}; name=${name%.antt}
fi
first=$WORK/first-$(cksum <<< "$(realpath "$folder")" | tr -d ' ')
[ -e "$first" ] || cp -r "$folder" "$first"
[ ! -d "$file" ] || exit 0
same "$folder" "$first" antt && is=yes || is=no
goal() { echo "src/$name.antt:1:1: $1: in \`f\`: stand-in"; exit $2; }
[ "${ANTT_MODE:-}" != refuses ] && [ "${ANTT_REFUSES:-}" != "$name" ] && [ ! -e "$WORK/refused-$name" ] || goal TypeMismatch 1
[ $is = yes ] || case ${ANTT_MODE:-} in
    accepts) ;;
    late) touch "$WORK/refused-$name"; goal TypeMismatch 1;;   # from now on it refuses this file, whatever is in it
    limit) goal ResourceLimit 3;;                              # what AnTT does at a limit: it could not tell
    limit-1) goal ResourceLimit 1;;
    goal-3) goal TypeMismatch 3;;
    # an error in each declaration that was edited: at the edited line, or at the first line of the file
    own|own-elsewhere)
        while read -r edited line; do
            of=$(sed -n "1,${line}p" "$folder/$edited" | grep -E '^([a-z]+ )*[^ -]+ (.* )?: ' | tail -1 | sed -E 's/^((unfoldable|abbrev|pub|record) )*([^ ]+) .*/\3/')
            [ "$ANTT_MODE" = own ] || line=1
            echo "src/$edited:$line:1: TypeMismatch: in \`$of\`: stand-in"
        done < <(sed -nE -e 's/^diff .*\/([A-Za-z]+\.antt)$/\1/;T hunk;h;d' -e ':hunk' -e '/^@@/{s/^@@ .*\+([0-9]+).*/\1/;G;s/(.*)\n(.*)/\2 \1/p}' "$(ls "$WORK/antt"/* | tail -1)")
        exit 1;;
    *) goal TypeMismatch 1;;
esac
says src/ $name "$(sed -n "s/^$name //p" "$WORK/counts")"
'''


def write(path, text, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(mode)


def tree(folder):
    return {str(p.relative_to(folder)): p.read_bytes() if p.is_file() else None for p in Path(folder).rglob("*")}


def hunks(a, b):
    """The lines of `diff -U0` between the files A and B, without the two names."""
    return subprocess.run(["diff", "-U0", str(a), str(b)], stdout=subprocess.PIPE, encoding="utf-8").stdout.splitlines()[2:]


def differences(folder):
    """What the stand-ins wrote down in FOLDER, for each call {path of the file: its hunks}."""
    calls = []
    for call in sorted(folder.iterdir()):
        files = {}
        for line in call.read_text(encoding="utf-8").splitlines():
            if line.startswith("diff -r "):
                of = files[line.split("/src/")[-1].split("/mail/")[-1]] = []
            elif line.startswith("Only in "):
                files[line] = []
            else:
                of.append(line)
        calls.append({name: lines[2:] for name, lines in files.items()})
    return calls


class Case(unittest.TestCase):
    """The script SCRIPT, in a checkout with the folders FOLDERS. It changes only copies of the folder WATCHED."""
    folders = ()
    watched = ""
    at_bug = 2   # the first call of the stand-in with a planted bug. As many calls as before it come after the last bug

    @classmethod
    def setUpClass(cls):
        # These scripts refuse a folder below /tmp. The checkout's build/ is ignored by git, and is no source.
        base, cls.made = tempfile.gettempdir(), None
        if (os.path.realpath(base) + "/").startswith("/tmp/") or (base + "/").startswith("/tmp/"):
            base = ROOT / "build"
            if not base.exists():
                base.mkdir()
                cls.made = base
        cls.base = Path(tempfile.mkdtemp(prefix="in-place-scripts.", dir=base)).resolve()
        cls.pristine = cls.base / "pristine"
        for name in cls.folders + ("tools/evidence",):
            shutil.copytree(ROOT / name, cls.pristine / name, ignore=IGNORE, symlinks=True)
        for name in ("build.sh", "MODULE.bazel", ".bazelrc", ".bazelversion"):
            shutil.copy(ROOT / name, cls.pristine / name)
        write(cls.pristine / "tools/agent/build", AGENT_BUILD, 0o755)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.base)
        if cls.made:
            try:
                cls.made.rmdir()
            except OSError:   # somebody else uses it now
                pass

    def setUp(self):
        self.work = Path(tempfile.mkdtemp(prefix="case.", dir=self.base))
        self.addCleanup(shutil.rmtree, self.work)
        self.checkout, self.out = self.work / "checkout", self.work / "out"
        shutil.copytree(self.pristine, self.checkout, symlinks=True)
        self.out.mkdir()
        for name, text in FOREIGN.items():
            write(self.work / "foreign" / name, text)
        write(self.work / "during", "")
        write(self.work / "bin/bazel", BAZEL, 0o755)
        write(self.work / "compiler/build/rattle", RATTLE, 0o755)
        (self.work / "compiler/library").mkdir()
        write(self.work / "bin/antt", ANTT, 0o755)
        self.env = {"PATH": "%s:%s" % (self.work / "bin", os.environ["PATH"]), "HOME": str(self.work), "TMPDIR": str(self.work),
                    "LC_ALL": "C.UTF-8", "WORK": str(self.work), "CHECKOUT": str(self.checkout), "PRISTINE": str(self.pristine),
                    "WATCHED": self.watched, "AT_BUG": str(self.at_bug), "OUT": str(self.out), "CASCABEL_AGENT_OUT": str(self.out),
                    "RATTLE_CHECKOUT": str(self.work / "compiler"), "BAZEL": str(self.work / "bin/bazel"), "ANTT": str(self.work / "bin/antt")}

    def run_script(self, during=None, **settings):
        """(exit status, output). DURING: shell commands for the stand-in, in call number AT, or else with the first bug."""
        if during:
            write(self.work / "during", during)
            settings.setdefault("AT", str(self.at_bug))
        # a group of its own: the test of a killed run stops the script with what it started
        r = subprocess.run([str(x) for x in self.command()], cwd=self.work, env={**self.env, **settings}, text=True, errors="replace",
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600, start_new_session=True)
        return r.returncode, r.stdout

    def last_call(self):
        """The number of calls in a run that nobody disturbs; then a new checkout."""
        code, out = self.run_script()
        self.assertEqual(code, 0, out[-2000:])
        last = int((self.work / "n").read_text())
        self.setUp()
        return last

    def alter(self, name, change):
        """Another text in the file NAME of the checkout, from the beginning: the stand-ins take it for the untouched one."""
        other = self.work / "pristine"
        shutil.copytree(self.pristine, other, symlinks=True)
        self.env["PRISTINE"] = str(other)
        text = (self.checkout / name).read_text(encoding="utf-8")
        self.assertNotEqual(change(text), text)
        for root in (self.checkout, other):
            (root / name).write_text(change(text), encoding="utf-8")

    def listed(self):
        """The planted bugs of the script's list, as (name, file, old, new)."""
        text = (self.checkout / self.list[0]).read_text(encoding="utf-8")
        if text.startswith("["):
            return [(m["name"], m["file"], m["old"], m["new"]) for m in json.loads(text)]
        found = next(n.value for n in ast.parse(text).body if isinstance(n, ast.Assign) and ast.unparse(n.targets[0]) == self.list[1])
        return ast.literal_eval(found)

    def expected(self, bugs):
        """[{path: hunks}, ...] for BUGS, a list of (file, the text of it with the bug)."""
        result = []
        for path, text in bugs:
            write(self.work / "with-bug", text)
            result.append({str(path).split("/src/")[-1].split("/mail/")[-1]: hunks(path, self.work / "with-bug")})
        self.assertNotIn([], [lines for bug in result for lines in bug.values()], "a bug that changes nothing")
        return result

    def left(self):
        """What the script made for itself and has not removed."""
        return [p for pattern in ("run.*", "mut.*", "bin.*", "sources.*", "policy-mutants/copy", "client_wasm/client/wasm") for p in self.out.glob(pattern)]

    def not_changed(self):
        self.assertEqual(tree(self.checkout), tree(self.pristine), "the checkout is not as it was")
        self.assertFalse((self.work / "checkout-changed").exists(), "a file of the checkout was changed during the run")

    def nothing_counted(self, code, out):
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, self.counted, "counted a bug that no check caught")


class Shared:
    """The tests that hold for each script."""

    def test_every_bug_caught(self):
        code, out = self.run_script()
        self.assertEqual(code, 0, out[-2000:])
        self.assertRegex(out, self.counted)
        self.assertRegex(out, self.passed)
        self.assertEqual(self.left(), [])
        self.not_changed()

    def test_one_bug_at_a_time(self):
        # A bug that stays in the copy would catch all those after it.
        code, out = self.run_script()
        self.assertEqual(code, 0, out[-2000:])
        bugs = []
        for _, name, old, new in self.listed():
            path = self.pristine / self.prefix / name
            bugs.append((path, path.read_text(encoding="utf-8").replace(old, new)))
        unchanged = [{}] * (self.at_bug - 1)
        self.assertEqual(differences(self.work / "calls"), unchanged + self.expected(bugs) + unchanged)

    def test_text_of_a_bug_is_not_in_the_source(self):
        _, name, old, _ = self.listed()[0]
        self.alter(os.path.join(self.prefix, name), lambda text: text.replace(old, "\n"))
        code, out = self.run_script()
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, self.passed)

    def test_empty_list(self):
        self.alter(self.list[0], lambda text: "[]\n" if text.startswith("[") else
                   re.sub(r"(?ms)^%s = \[.*?^\]$" % self.list[1], self.list[1] + " = []", text))
        self.assertEqual(self.listed(), [])
        code, out = self.run_script()
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, "do(es)? not pass|unchanged source fails")   # it is not that

    def test_a_bug_that_no_check_catches(self):
        code, out = self.run_script(MODE="accepts")
        self.nothing_counted(code, out)

    def test_missing_tool(self):
        self.nothing_counted(*self.run_script(MODE="missing"))

    def test_tool_fails_from_the_first_bug_on(self):
        self.nothing_counted(*self.run_script(MODE="broken"))

    def test_fails_without_a_failed_check(self):
        self.nothing_counted(*self.run_script(MODE="silent"))

    def test_tool_builds_nothing(self):
        self.nothing_counted(*self.run_script(MODE="nothing"))

    def test_one_build_that_builds_nothing(self):
        # The program of the bug before it is still there, or the unchanged source was never checked.
        for call in (1, self.at_bug + 1):
            with self.subTest(call):
                self.setUp()
                code, out = self.run_script(NOTHING_AT=str(call))
                self.assertNotEqual(code, 0, out[-2000:])
                self.assertNotRegex(out, self.passed)

    def test_everything_refused_from_the_first_bug_on(self):
        code, out = self.run_script(MODE="late")   # the unchanged source too
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, self.passed)

    def test_everything_refused_until_the_last_bug(self):
        code, out = self.run_script(MODE="early", GOOD_FROM=str(self.last_call() - self.at_bug + 2))
        self.nothing_counted(code, out)

    def test_somebody_edits_the_checkout(self):
        for name in self.edited:
            with self.subTest(name):
                self.setUp()   # a checkout for each
                code, out = self.run_script('echo "// mine" >> "$CHECKOUT/%s"' % name)
                self.assertEqual((self.checkout / name).read_bytes(), (self.pristine / name).read_bytes() + b"// mine\n", "the edit is lost")
                self.assertNotEqual(code, 0, out[-2000:])
                self.assertNotRegex(out, self.passed)
                self.assertIn("a source changed during this run", out)

    def test_copy_is_replaced(self):
        last = self.last_call()
        for what in ("$1", "$1/" + self.source):
            for call in (self.at_bug, last):
                with self.subTest(what, call=call):
                    self.setUp()
                    code, out = self.run_script('replace "%s"' % what, AT=str(call))
                    place = Path((self.work / "replaced").read_text().strip())
                    self.assertTrue(place.is_dir(), "the foreign folder was removed")
                    self.assertEqual(tree(place), tree(self.work / "foreign"))
                    self.assertNotEqual(code, 0, out[-2000:])
                    self.assertNotRegex(out, self.passed)

    def test_folders_that_were_there_before(self):
        for name in self.places:
            shutil.copytree(self.work / "foreign", self.out / name)
        self.run_script()   # it may stop, or work beside them
        for name in self.places:
            self.assertTrue((self.out / name).is_dir(), "removed " + name)
            self.assertEqual(tree(self.out / name), tree(self.work / "foreign"), name)

    def test_killed_run(self):
        code, out = self.run_script("kill -TERM 0; sleep 60")
        self.assertIn(code, (-signal.SIGTERM, 128 + signal.SIGTERM), out[-2000:])
        self.not_changed()


class Css(Shared, Case):
    folders, watched, source = ("css", "core", "crypto", "assets"), "css", "src"
    counted, passed = r"(?m)^[\w-]+ +caught|[1-9]\d* of \d+ caught", r"policy mutants: (\d+) of \1 caught"
    list, prefix = ("css/tests/policy_mutants.py", "M"), ""
    edited, places = ("css/src/policy.rt", "assets/src/lib.rt"), ("policy-mutants/copy",)

    def command(self):
        return sys.executable, self.checkout / "css/tests/policy_mutants.py"

    def test_no_bytecode_in_the_checkout(self):
        code, out = self.run_script()
        self.assertEqual(code, 0, out[-2000:])
        self.assertFalse((self.work / "bytecode").exists(), "tools/agent/build may write __pycache__ folders into the checkout")

    def test_program_of_an_earlier_run(self):
        write(self.out / "policy-mutants/css_check", "#!/bin/sh\necho FAIL an old one; exit 1\n", 0o755)
        self.nothing_counted(*self.run_script(MODE="nothing"))


class Fernet(Shared, Case):
    folders, watched, source = ("crypto",), "crypto", "src"
    counted, passed = r"(?m)^REFUSED|self-check: [1-9]", r"refused by the self-check: (\d+) of \1$"
    list, prefix = ("crypto/fernet/planted-selfcheck.json", ""), "crypto/fernet"
    edited, places = ("crypto/fernet/src/lib.rt", "crypto/src/lib.rt"), ("clean", "m00", "m01")

    def setUp(self):
        super().setUp()
        self.names(0)

    def names(self, first):
        """The check that each bug names, for the call with it. FIRST: the first bug of the list that is built."""
        for call, bug in enumerate(json.loads((ROOT / self.list[0]).read_text(encoding="utf-8"))[first:], self.at_bug):
            write(self.work / "named" / str(call), "FAIL " + bug["refused_by"] + "\n")

    def test_text_of_a_bug_is_not_in_the_source(self):
        self.names(1)   # all others are refused: only the missing one is wrong
        super().test_text_of_a_bug_is_not_in_the_source()

    def command(self):
        return sys.executable, self.checkout / "crypto/fernet/scripts/mutate.py"

    def test_another_check_fails(self):
        code, out = self.run_script(MODE="other")
        self.nothing_counted(code, out)
        self.assertRegex(out, "(?m)^INVALID .*FAIL another check")

    def test_self_check_ends_with_another_status(self):
        self.nothing_counted(*self.run_script(FAILS_WITH="2"))

    def test_no_result_file_of_other_sources(self):
        self.run_script('echo "// mine" >> "$CHECKOUT/crypto/fernet/src/lib.rt"')
        self.assertFalse((self.out / "mutants.json").exists())

    def test_no_result_file_of_an_earlier_run(self):
        write(self.out / "mutants.json", "{}\n")
        code, out = self.run_script(MODE="missing")
        self.assertNotEqual(code, 0, out)
        self.assertFalse((self.out / "mutants.json").exists())


class Sink(Shared, Case):
    folders, watched, source = ("core", "json", "authz", "observe", "mail", "db", "jobs"), "mail", "mail"
    counted, passed = r"(?m)^KILLED|MUTANTS [1-9]", r"MUTANTS (\d+)/\1 killed"
    list, prefix = ("mail/scripts/mutate_test_sink.py", "M"), ""
    edited, places = ("mail/mailer/src/testing.rs", "jobs/src/lib.rt"), ("mut",)

    def command(self):
        return sys.executable, self.checkout / "mail/scripts/mutate_test_sink.py"


class Wasm(Shared, Case):
    """The calls that are counted are the trials of client_wasm (src/encode.rt)."""
    folders, watched, source = ("client", "core"), "client/wasm", "src"
    at_bug = 3   # two trials of the unchanged crate, then the first mutant
    counted = r"refused: (cw-|leb_u32|leb_s64|encode_instr)"
    by_antt = r"(?m)^refused: (?!cw-|leb_u32|leb_s64|encode_instr)"
    passed = r"check-proofs: all passed"
    list, prefix = ("client/wasm/proof-checks/encode_mutants.py", "MUTANTS"), "client/wasm"
    edited, places = ("client/wasm/src/encode.rt",), ("client_wasm/client/wasm",)

    def setUp(self):
        super().setUp()
        text = (ROOT / "client/wasm/proof-checks/check-proofs.sh").read_text(encoding="utf-8")
        write(self.work / "counts", "".join("%s %s\n" % x for x in re.findall(r"(\w+)\\?\.antt: (\d+) declaration", text)) + "Ints 97\n")

    def listed(self):
        return [(name, "src/encode.rt", old, new) for name, old, new, _ in super().listed()]

    def command(self):
        return "bash", self.checkout / "client/wasm/proof-checks/check-proofs.sh", "--bazel", "--mutants"

    def test_tool_fails_from_the_first_bug_on(self):
        code, out = self.run_script(MODE="broken")
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotIn("refused: cw-", out)

    def test_everything_refused_until_the_last_bug(self):
        code, out = self.run_script(MODE="early", GOOD_FROM=str(self.last_call() - self.at_bug + 2))
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotIn("refused: cw-", out)

    def test_small_crates_not_built(self):
        code, out = self.run_script(NOTHING_AT="0")
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotIn("bazel build //:wasm_leb: exit 0", out)

    def test_somebody_edits_another_source(self):
        # before the trials begin, in a file that no mutant is made in
        code, out = self.run_script('[ -e "$WORK/edited" ] || echo "// mine" >> "$CHECKOUT/client/wasm_spec/src/lib.rs"; touch "$WORK/edited"', AT="0")
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertIn("a source changed during this run", out)

    def test_antt_refuses_everything(self):
        for mode in ("refuses", "late"):   # late: from the first mutant of a file on
            with self.subTest(mode):
                self.setUp()
                code, out = self.run_script(ANTT_MODE=mode)
                self.assertNotEqual(code, 0, out[-2000:])
                self.assertNotRegex(out, self.passed)
                if mode == "refuses":
                    self.assertNotRegex(out, self.by_antt)

    def test_antt_refuses_one_unchanged_file(self):
        # Only the mutants of that file's check say nothing; those of the other checks still count.
        code, out = self.run_script(ANTT_REFUSES="Valid")
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, self.passed)
        self.assertNotIn("refused: valid-", out)
        self.assertIn("mutant valid-field-local-i64: chk_valid fails on the unchanged file", out)
        self.assertRegex(out, self.by_antt)

    def test_antt_refuses_no_mutant(self):
        for mode in ("accepts", "limit", "limit-1", "goal-3"):
            with self.subTest(mode):
                self.setUp()
                code, out = self.run_script(ANTT_MODE=mode)
                self.assertNotEqual(code, 0, out[-2000:])
                self.assertNotRegex(out, self.passed)
                self.assertNotRegex(out, self.by_antt)

    def test_antt_refuses_the_changed_declaration(self):
        # That is a mutant that does not type-check, unless it changes a theorem: mono-start changes a proof, two others
        # what a theorem states, and there an error counts only outside that text.
        for mode, count in (("own", {"mono-start"}), ("own-elsewhere", {"mono-start", "add-emits-sub", "lt-rel-to-le"})):
            with self.subTest(mode):
                self.setUp()
                code, out = self.run_script(ANTT_MODE=mode)
                self.assertNotEqual(code, 0, out[-2000:])
                self.assertNotRegex(out, self.passed)
                self.assertEqual({line.split()[1] for line in out.splitlines() if re.match(self.by_antt, line)}, count)

    def test_one_edit_at_a_time(self):
        # The mutants that check-proofs.sh makes itself with sed, in its scratch folders.
        code, out = self.run_script()
        self.assertEqual(code, 0, out[-2000:])
        text = (self.checkout / "client/wasm/proof-checks/check-proofs.sh").read_text(encoding="utf-8")
        rust, antt = [], []
        for file, edit in re.findall(r"(?m)^ *refuse \S+ \"([^\"]+)\" '([^']+)' chk_\w+$", text):
            if file.startswith(("$sp/src/", "$proj/src/")):
                folder = self.out / ("spec/antt-proofs/src" if file.startswith("$sp") else "cw/project/src")
                path = folder / file.split("/src/")[1]   # as it was before the first mutant: it is put back each time
            else:
                path = self.pristine / "client/wasm/proof-checks" / file.replace("$out/", "")
            edited = subprocess.run(["sed", edit, str(path)], stdout=subprocess.PIPE, encoding="utf-8", env=self.env, check=True).stdout
            (antt if path.suffix == ".antt" else rust).append((path, edited))
        self.assertEqual([d for d in differences(self.work / "small") if d], self.expected(rust))
        self.assertEqual([d for d in differences(self.work / "antt") if d], self.expected(antt))
        self.assertTrue(rust and antt)
        self.assertEqual(len(rust) + len(antt), len(re.findall(r"(?m)^ *refuse \S+ \"", text)))

    def test_bazel_ends_with_another_error(self):
        self.nothing_counted(*self.run_script(MODE="odd"))

    def test_an_edit_that_does_not_apply(self):
        self.alter("client/wasm/proof-checks/check-proofs.sh", lambda text: text.replace("'s/x = x >> 7;/", "'s/no such text/"))
        code, out = self.run_script()
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertIn("the edit did not apply", out)

    def test_folder_of_another_checkout(self):
        core = self.out / "client_wasm/core"
        with self.subTest("there before the run"):
            shutil.copytree(self.work / "foreign", core)
            code, out = self.run_script()
            self.assertNotEqual(code, 0, out[-2000:])
            self.assertNotIn("refused: cw-", out)
            self.assertFalse((self.work / "n").exists(), "a trial ran")
            self.assertTrue(core.is_dir() and not core.is_symlink(), "the foreign folder was removed")
            self.assertEqual(tree(core), tree(self.work / "foreign"))
        self.setUp()
        with self.subTest("since the last trial"):
            code, out = self.run_script('rm core; cp -r "$WORK/foreign" core', AT=str(self.last_call()))
            self.assertNotEqual(code, 0, out[-2000:])
            self.assertNotRegex(out, self.passed)

    def test_no_antt(self):
        code, out = self.run_script(ANTT_MODE="missing")
        self.assertNotEqual(code, 0, out[-2000:])
        self.assertNotRegex(out, self.by_antt)


if __name__ == "__main__":
    unittest.main()
