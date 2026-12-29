"""planted.py: a copy that never writes into, or empties, a folder that took its place.

Each test runs a short script against a copy of planted.py in a checkout of its own, with a stand-in for Bazel. "Somebody"
puts a foreign folder in the place of the copy exactly between two calls: an audit hook of Python sees each mkdir and open
before it happens. Afterwards the foreign folder must be byte for byte what it was, and the script must have ended with 2.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATE = {"BUILD.bazel": "rattle_library()\n", "src/lib.rt": "fn f()\n", "src/inner/more.rt": "fn g()\n", "specs/lib.antt": "spec\n"}
# What somebody puts there. None is an empty folder. A call by path would remove or overwrite a file of the first one; it
# would make a file in the second one, make a folder in the third one, and remove the empty folder of the last one.
FOREIGN = {"BUILD.bazel": "# foreign\n", "src/lib.rt": "foreign\n", "src/keep": "untouched\n", "src/inner/more.rt": "foreign too\n"}
FOREIGNS = {"the names of the copy": FOREIGN,
            "other names": {"notes": "mine\n", "src/notes": "mine\n", "src/inner/notes": "mine\n"},
            "a folder less": {"notes": "mine\n", "src/notes": "mine\n"},
            "an empty folder": {"notes": "mine\n", "src/notes": "mine\n", "src/inner": None}}

PRELUDE = '''
import os, shutil, subprocess, sys
sys.path.insert(0, ROOT + "/tools/evidence")
import planted
CRATE, PLACE, MODULE, BAZEL = ROOT + "/mail", ROOT_MODULE + "/mail", ROOT_MODULE, WORK + "/bazel"

plan = []
def hook(event, args):
    if plan and plan[0][0] == event and plan[0][1](args):
        plan.pop(0)[2]()
sys.addaudithook(hook)
def before(event, wanted, action):
    """Once, before the next EVENT whose arguments are WANTED."""
    plan.append((event, wanted, action))
def replace(sub=""):
    """Somebody moves the copy (or SUB of it) away and puts the foreign folder (or its SUB) there."""
    os.rename(os.path.join(PLACE, sub) if sub else PLACE, WORK + "/away")
    if os.path.isdir(os.path.join(FOREIGN, sub)):
        shutil.copytree(os.path.join(FOREIGN, sub), os.path.join(PLACE, sub) if sub else PLACE)
    else:
        shutil.copy(os.path.join(FOREIGN, sub), os.path.join(PLACE, sub))
    print("replaced", flush=True)
def after_mkdir(name, action):
    """ACTION when the folder NAME is made, and before the next file or folder is opened."""
    before("os.mkdir", lambda a: os.path.basename(a[0]) == name, lambda: before("open", lambda a: True, action))
def after_create(name, action):
    """ACTION when the file NAME is made and nothing is written to it yet."""
    real = os.open
    def opened(path, flags, *a, **k):
        new = real(path, flags, *a, **k)
        if os.path.basename(path) == name and flags & os.O_CREAT and os.open is opened:
            os.open = real
            action()
        return new
    os.open = opened
def build():
    return planted.build(BAZEL, MODULE, "//mail:cascabel_mail")[0]
'''

# Proves the target if src/lib.rt of the copy is that of the checkout, and else refuses it as the real compiler does.
BAZEL = '''#!/bin/sh
for target; do :; done
echo "$@" >> "$WORK/builds"
[ ! -f "$WORK/during" ] || . "$WORK/during"
if cmp -s mail/src/lib.rt "$ROOT/mail/src/lib.rt"; then echo "Target $target up-to-date:"; exit 0; fi
echo "ERROR: x:1:1: Checking the theorem of $target failed: (Exit 1): rattle failed"
printf 'error: `f` has goals that its tactic does not prove\\n    goal returns, line 1 : x\\nfound 1 error\\n'
exit 1
'''


def write(folder, files):
    for name, text in files.items():
        path = Path(folder, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.mkdir() if text is None else path.write_text(text)


def tree(folder):
    """Every name in FOLDER: the bytes of a file, the target of a link, None for a folder."""
    return {str(p.relative_to(folder)): os.readlink(p) if p.is_symlink() else p.read_bytes() if p.is_file() else None
            for p in Path(folder).rglob("*")}


class Case(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name).resolve()
        self.root, self.module, self.foreign = self.work / "checkout", self.work / "module", self.work / "foreign"
        self.place = self.module / "mail"
        (self.root / "tools/evidence").mkdir(parents=True)
        for name in ("planted.py", "sources.py"):
            shutil.copy(HERE / name, self.root / "tools/evidence" / name)
        write(self.root / "mail", CRATE)
        write(self.root / "core", {"BUILD.bazel": "x\n", "src/lib.rt": "core\n", "README.md": "text\n"})
        write(self.root / "db", {"schema/BUILD.bazel": "x\n", "schema/src/lib.rt": "schema\n",
                                 "query/BUILD.bazel": "x\n", "query/src/lib.rt": "query\n"})
        write(self.module, {"MODULE.bazel": "", ".bazelrc": ""})
        write(self.foreign, FOREIGN)
        (self.work / "bazel").write_text(BAZEL)
        (self.work / "bazel").chmod(0o755)
        self.env = {"PATH": os.environ["PATH"], "TMPDIR": str(self.work), "WORK": str(self.work), "ROOT": str(self.root)}

    def run_script(self, body, want=None):
        """(exit status, output) of BODY after the prelude. Python runs its clean-up, as after a real script."""
        names = {"ROOT": self.root, "ROOT_MODULE": self.module, "WORK": self.work, "FOREIGN": self.foreign}
        text = "".join("%s = %r\n" % (n, str(v)) for n, v in names.items()) + PRELUDE + textwrap.dedent(body)
        r = subprocess.run([sys.executable, "-B", "-c", text], env=self.env, cwd=self.work, stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, text=True, timeout=120)
        if want is not None:
            self.assertEqual(r.returncode, want, r.stdout)
            self.assertNotIn("Traceback", r.stdout)
        return r.returncode, r.stdout

    def foreign_kept(self, body, sub="", during="", said="replaced\n"):
        """BODY ends with 2, and the foreign folder at the place of the copy (or its SUB there) is as it was: for each
        foreign folder that has SUB as a file, or as a folder with something in it (an empty one is a stated limit)."""
        for name, files in FOREIGNS.items():
            if not sub or files.get(sub) or any(path.startswith(sub + "/") for path in files):
                with self.subTest(foreign=name):
                    self.clear()
                    shutil.rmtree(self.foreign)
                    write(self.foreign, files)
                    self.kept(body, sub, during, said)

    def kept(self, body, sub, during, said):
        (self.work / "during").write_text(during)
        code, out = self.run_script(body)
        self.assertTrue((self.work / "away").exists() if during else said in out, "the moment did not occur: " + out)
        there, was = self.place / sub, self.foreign / sub
        now = tree(there) if there.is_dir() else there.read_bytes() if there.exists() else "gone"
        self.assertEqual(now, tree(was) if was.is_dir() else was.read_bytes(), "the foreign folder was changed: " + out)
        self.assertEqual(code, 2, out)
        self.assertNotIn("result ", out)

    def clear(self):
        """Nothing at the place of the copy, for the next run."""
        for path in (self.place, self.work / "away"):
            if path.is_dir():
                shutil.rmtree(path)
            elif path.exists():
                path.unlink()

    def nothing_left(self):
        self.assertFalse(os.path.lexists(self.place))


class Undisturbed(Case):
    def test_a_run_ends_with_0_and_leaves_no_copy(self):
        _, out = self.run_script('''
            c = planted.OwnCopy(PLACE)
            for bug in (None, "bug one", "bug two", None):
                c.fill(CRATE, ignore=("specs",))
                print(sorted(os.listdir(PLACE)), sorted(os.listdir(PLACE + "/src")))
                if bug: c.write("src/lib.rt", bug)
                print(open(PLACE + "/src/lib.rt").read().strip(), build())
        ''', 0)
        entries = "['BUILD.bazel', 'src'] ['inner', 'lib.rt']\n"
        self.assertEqual(out, "".join(entries + line + "\n" for line in ("fn f() 0", "bug one 1", "bug two 1", "fn f() 0")))
        self.nothing_left()
        self.assertEqual(tree(self.root / "mail").keys(), {"BUILD.bazel", "src", "src/lib.rt", "src/inner", "src/inner/more.rt", "specs", "specs/lib.antt"})

    def test_only_names_the_top(self):
        write(self.root / "mail", {"src/specs/x.antt": "x"})
        _, out = self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE, only=("src",)); print(sorted(os.listdir(PLACE)), sorted(os.listdir(PLACE + "/src")))', 0)
        self.assertEqual(out, "['src'] ['inner', 'lib.rt', 'specs']\n")

    def test_a_smaller_copy_after_a_larger_one(self):
        self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); c.fill(CRATE, only=("src",)); c.check()', 0)
        self.nothing_left()

    def test_a_link_becomes_what_it_leads_to_and_a_program_stays_one(self):
        write(self.root / "mail", {"run.sh": "#!/bin/sh\n"})
        (self.root / "mail/run.sh").chmod(0o755)
        (self.root / "mail/file").symlink_to("src/lib.rt")
        (self.root / "mail/folder").symlink_to("specs")
        _, out = self.run_script('''
            c = planted.OwnCopy(PLACE); c.fill(CRATE)
            print(os.path.islink(PLACE + "/file"), os.path.islink(PLACE + "/folder"), open(PLACE + "/folder/lib.antt").read().strip(), os.access(PLACE + "/run.sh", os.X_OK))
            c.write("run.sh", "x"); c.write("file", "changed"); print(os.access(PLACE + "/run.sh", os.X_OK), open(CRATE + "/src/lib.rt").read().strip())
        ''', 0)
        self.assertEqual(out, "False False spec True\nTrue fn f()\n")
        self.nothing_left()

    def test_removed_before_the_end(self):
        self.run_script('''
            c = planted.OwnCopy(PLACE); c.fill(CRATE); c.remove(); assert not os.path.exists(PLACE)
            os.mkdir(PLACE); os.open(PLACE, os.O_RDONLY)   # somebody else, later; the descriptor can have the number of ours
        ''', 0)
        self.assertTrue(self.place.is_dir())

    def test_a_crate_with_something_that_is_no_file(self):
        (self.root / "mail/dangling").symlink_to("nothing")
        _, out = self.run_script("planted.OwnCopy(PLACE).fill(CRATE)", 2)
        self.assertIn("neither a file nor a folder", out)
        self.nothing_left()


class ReplacedFolder(Case):
    """Moments in which a folder takes the place of the copy, or of a folder in it."""

    def test_there_before_the_run(self):
        self.foreign_kept("shutil.copytree(FOREIGN, PLACE); planted.OwnCopy(PLACE)", said="exists")

    def test_two_runs_at_once(self):
        _, out = self.run_script('''
            c = planted.OwnCopy(PLACE); c.fill(CRATE)
            other = subprocess.run([sys.executable, "-B", "-c", "import sys; sys.path.insert(0, %r); import planted; planted.OwnCopy(%r)" % (ROOT + "/tools/evidence", PLACE)])
            print(other.returncode); c.check()
        ''', 0)
        self.assertTrue(out.endswith("\n2\n"), out)

    def test_between_mkdir_and_open(self):
        self.foreign_kept('after_mkdir("mail", replace); planted.OwnCopy(PLACE).fill(CRATE)')

    def test_between_mkdir_and_open_a_link_to_an_empty_folder(self):
        for sub in ("", "src"):
            with self.subTest(sub):
                self.clear()
                (self.work / "empty").mkdir(exist_ok=True)
                self.run_script('''
                    def link(): os.rmdir(there); os.symlink(WORK + "/empty", there)
                    there = os.path.join(PLACE, %r).rstrip("/"); after_mkdir(os.path.basename(there), link)
                    planted.OwnCopy(PLACE).fill(CRATE)
                ''' % sub, 2)
                self.assertEqual(tree(self.work / "empty"), {})
                self.assertEqual(os.readlink(self.place / sub), str(self.work / "empty"))
                (self.place / sub).unlink()

    def test_between_mkdir_and_open_a_link(self):
        _, out = self.run_script('''
            def link(): os.rmdir(PLACE); os.symlink(FOREIGN, PLACE); print("replaced", flush=True)
            after_mkdir("mail", link); planted.OwnCopy(PLACE).fill(CRATE)
        ''', 2)
        self.assertIn("replaced\n", out)
        self.assertEqual({n: b.decode() for n, b in tree(self.foreign).items() if b is not None}, FOREIGN)
        self.assertEqual(os.readlink(self.place), str(self.foreign))

    def test_between_mkdir_and_open_of_a_folder_in_it(self):
        for sub in ("src", "src/inner"):
            with self.subTest(sub):
                self.foreign_kept('after_mkdir(%r, lambda: replace(%r)); planted.OwnCopy(PLACE).fill(CRATE)' % (os.path.basename(sub), sub), sub)

    def test_before_fill(self):
        self.foreign_kept("c = planted.OwnCopy(PLACE); replace(); c.fill(CRATE)")

    def test_between_the_check_of_fill_and_the_first_file(self):
        self.foreign_kept('''
            c = planted.OwnCopy(PLACE)
            before("open", lambda a: str(a[0]).startswith(CRATE), replace)
            c.fill(CRATE)
        ''')

    def test_between_two_files_of_fill(self):
        for sub in ("", "src"):
            with self.subTest(sub):
                self.foreign_kept('''
                    c = planted.OwnCopy(PLACE)
                    before("open", lambda a: str(a[0]) == CRATE + "/src/inner/more.rt", lambda: replace(%r))
                    c.fill(CRATE)
                ''' % sub, sub)

    def test_before_a_folder_is_made(self):
        for sub in ("", "src"):
            with self.subTest(sub):
                self.foreign_kept('''
                    before("os.mkdir", lambda a: os.path.basename(a[0]) == "inner", lambda: replace(%r))
                    planted.OwnCopy(PLACE).fill(CRATE)
                ''' % sub, sub)

    def test_before_a_removal(self):
        """After the check that comes before it."""
        for event in ("os.remove", "os.rmdir"):
            for last in ("c.fill(CRATE)", 'c.write("src/lib.rt", "bug")', "c.remove(); sys.exit(2)"):
                if event == "os.rmdir" and "write" in last:
                    continue   # it removes no folder
                for sub in ("", "src", "src/inner"):
                    with self.subTest(event, last=last, sub=sub):
                        self.foreign_kept("c = planted.OwnCopy(PLACE); c.fill(CRATE); before(%r, lambda a: True, lambda: replace(%r)); %s"
                                          % (event, sub, last), sub)

    def test_between_the_removal_and_the_create_of_write(self):
        for sub in ("", "src"):
            with self.subTest(sub):
                self.foreign_kept('''
                    c = planted.OwnCopy(PLACE); c.fill(CRATE)
                    before("os.remove", lambda a: True, lambda: before("open", lambda a: True, lambda: replace(%r)))
                    c.write("src/lib.rt", "bug")
                ''' % sub, sub)

    def test_a_file_with_the_same_text(self):
        """It is somebody's file all the same."""
        self.run_script('''
            c = planted.OwnCopy(PLACE); c.fill(CRATE); os.rename(PLACE + "/src/lib.rt", WORK + "/away")
            shutil.copy(WORK + "/away", PLACE + "/src/lib.rt"); c.fill(CRATE)
        ''', 2)
        self.assertEqual((self.place / "src/lib.rt").read_text(), "fn f()\n")

    def test_between_create_and_write_of_fill(self):
        self.foreign_kept('after_create("more.rt", replace); planted.OwnCopy(PLACE).fill(CRATE)')

    def test_before_the_second_fill(self):
        for sub in ("", "src"):
            with self.subTest(sub):
                self.foreign_kept("c = planted.OwnCopy(PLACE); c.fill(CRATE); replace(%r); c.fill(CRATE)" % sub, sub)

    def test_before_write(self):
        for sub in ("", "src", "src/lib.rt"):
            with self.subTest(sub):
                self.foreign_kept('c = planted.OwnCopy(PLACE); c.fill(CRATE); replace(%r); c.write("src/lib.rt", "bug")' % sub, sub)

    def test_between_create_and_write(self):
        for sub in ("", "src", "src/lib.rt"):
            with self.subTest(sub):
                self.foreign_kept('c = planted.OwnCopy(PLACE); c.fill(CRATE); after_create("lib.rt", lambda: replace(%r)); c.write("src/lib.rt", "bug")' % sub, sub)

    def test_a_file_between_the_removal_and_the_create_of_write(self):
        self.run_script('''
            c = planted.OwnCopy(PLACE); c.fill(CRATE)
            def theirs(): open(PLACE + "/src/lib.rt", "w").write("theirs")
            before("os.remove", lambda a: True, lambda: before("open", lambda a: True, theirs)); c.write("src/lib.rt", "bug")
        ''', 2)
        self.assertEqual((self.place / "src/lib.rt").read_text(), "theirs")

    def test_an_empty_folder_at_the_clean_up(self):
        self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); os.rename(PLACE, WORK + "/away"); os.mkdir(PLACE)', 0)
        self.assertTrue(self.place.is_dir())

    def test_during_a_build(self):
        swap = 'mv "$PLACE" "$WORK/away"; cp -r "$WORK/foreign" "$PLACE"'
        for text in ("", 'c.write("src/lib.rt", "bug"); '):   # a build that succeeds, and a refused one
            for sub in ("", "src", "src/lib.rt"):
                with self.subTest(sub, text=text):
                    self.foreign_kept("c = planted.OwnCopy(PLACE); c.fill(CRATE); %sprint('result', build())" % text, sub,
                                      during=swap.replace("$PLACE", "mail/" + sub).replace("/foreign", "/foreign/" + sub))

    def test_before_the_clean_up(self):
        for sub in ("", "src", "src/inner"):
            with self.subTest(sub):
                self.foreign_kept("c = planted.OwnCopy(PLACE); c.fill(CRATE); replace(%r); c.remove(); sys.exit(2)" % sub, sub)


class ChangedCopy(Case):
    """The folders are ours, and what is in them is not what this run put there."""

    def refused(self, change, why, left):
        (self.work / "during").write_text(change)
        _, out = self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); c.write("src/lib.rt", "bug"); print("result", build())', 2)
        self.assertIn(why, out)
        self.assertNotIn("result ", out)
        self.assertEqual((self.place / left).read_text(), "theirs\n")   # somebody's text is not removed either

    def test_a_file_edited_in_place(self):
        self.refused("echo theirs > mail/BUILD.bazel", "edited: 'BUILD.bazel'", "BUILD.bazel")

    def test_a_file_added(self):
        self.refused("echo theirs > mail/src/new.rt", "added: 'src/new.rt'", "src/new.rt")

    def test_a_file_gone(self):
        (self.work / "during").write_text("rm mail/specs/lib.antt")
        self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); build()', 2)

    def test_a_copy_in_a_copy_is_not_an_addition(self):
        self.run_script('''
            outer = planted.OwnCopy(PLACE); inner = planted.OwnCopy(PLACE + "/run"); inner.fill(CRATE)
            outer.check(); inner.check(); inner.remove(); outer.remove(); assert not os.path.exists(PLACE)
            outer = planted.OwnCopy(PLACE); inner = planted.OwnCopy(PLACE + "/run"); inner.fill(CRATE)
        ''', 0)
        self.nothing_left()


class Write(Case):
    def test_the_same_file_in_another_spelling(self):
        self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); c.write("./src//lib.rt", "bug"); assert open(PLACE + "/src/lib.rt").read() == "bug"; assert build() == 1', 0)
        self.nothing_left()

    def test_what_is_not_a_file_of_the_copy(self):
        (self.work / "module/lib.rt").write_text("theirs")
        for name in ("../lib.rt", "src/../src/lib.rt", "src/../../lib.rt", str(self.place / "src/lib.rt"), "/src/lib.rt", "src", "src/new.rt", "", "."):
            with self.subTest(name):
                _, out = self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); c.write(%r, "bug")' % name, 2)
                self.assertIn("not a file of the copy", out)
                self.nothing_left()
        self.assertEqual((self.work / "module/lib.rt").read_text(), "theirs")

    def test_another_link_to_the_old_file_keeps_its_text(self):
        self.run_script('c = planted.OwnCopy(PLACE); c.fill(CRATE); os.link(PLACE + "/src/lib.rt", WORK + "/theirs"); c.write("src/lib.rt", "bug")', 0)
        self.assertEqual((self.work / "theirs").read_text(), "fn f()\n")

    def test_a_file_that_cannot_be_written_whole_is_removed(self):
        for body in ('c.fill(CRATE)', 'c.fill(CRATE, only=("src",)); c.write("src/lib.rt", "x" * 100000)'):
            with self.subTest(body):
                write(self.root / "mail", {"specs/large": "x" * 100000})
                _, out = self.run_script("import resource; c = planted.OwnCopy(PLACE); resource.setrlimit(resource.RLIMIT_FSIZE, (50000, 50000)); " + body, 2)
                self.assertIn("File too large", out)
                self.nothing_left()


class FewDescriptors(Case):
    """Each folder is held open. When there are too few descriptors the run stops, and nothing stays behind."""

    def test_more_folders_than_descriptors(self):
        write(self.root / "mail", {"d%d/x.rt" % n: "x" for n in range(300)})
        _, out = self.run_script("import resource; resource.setrlimit(resource.RLIMIT_NOFILE, (128, 128)); planted.OwnCopy(PLACE).fill(CRATE)", 2)
        self.assertIn("Too many open files", out)
        self.nothing_left()

    def test_at_every_number_of_descriptors(self):
        """The last descriptor can be missing at any step."""
        write(self.root / "mail", {"d%d/e/x.rt" % n: "x" for n in range(8)})
        _, out = self.run_script('''
            import resource
            for limit in range(4, 40):
                sys.stdout.flush()
                child = os.fork()
                if child == 0:
                    resource.setrlimit(resource.RLIMIT_NOFILE, (limit, limit))
                    c = planted.OwnCopy(PLACE); c.fill(CRATE); c.write("src/lib.rt", "bug")
                    sys.exit(0)
                code = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
                print("LIMIT", limit, "exit", code, "left" if os.path.lexists(PLACE) else "gone")
                if os.path.lexists(PLACE): shutil.rmtree(PLACE)
        ''', 0)
        ends = {tuple(line.split()[3:]) for line in out.splitlines() if line.startswith("LIMIT")}
        self.assertEqual(ends, {("2", "gone"), ("0", "gone")}, out)


class Module(Case):
    """The other folders of the module are those of this checkout."""

    def result(self, want, why="", place="mail", bug=""):
        _, out = self.run_script('''
            c = planted.OwnCopy(MODULE + "/%s"); c.fill(ROOT + "/%s"); %s
            print("result", planted.build(BAZEL, MODULE, "//x:x", timeout=60)[0])
        ''' % (place, place, bug), want)
        self.assertIn(why, out)
        self.assertEqual("result " in out, want == 0, out)
        self.assertFalse(os.path.lexists(self.module / place))

    def changed_during_a_build(self, change, back, why):
        """The run ends with 2, without a result: after a build that succeeds, and after a refused one."""
        for bug, code in (("", 0), ('c.write("src/lib.rt", "bug")', 1)):
            with self.subTest(bug=bug):
                (self.work / "during").write_text(change)
                self.result(2, why, bug=bug)
                # the same without the change: it is a build that succeeds or is refused, as meant
                (self.work / "during").write_text("")
                subprocess.run(["sh", "-c", back], env=self.env, cwd=self.module, check=True)
                self.result(0, "result %d\n" % code, bug=bug)

    def copy(self, name):
        shutil.copytree(self.root / name, self.module / name)

    def not_built(self):
        self.assertFalse((self.work / "builds").exists())

    def test_a_link_to_this_checkout(self):
        (self.module / "core").symlink_to(self.root / "core")
        self.result(0)

    def test_a_link_to_another_checkout(self):
        shutil.copytree(self.root / "core", self.work / "other")   # equal now, and not ours to rely on
        (self.module / "core").symlink_to(self.work / "other")
        self.result(2, "module/core is not that of the checkout")
        self.not_built()

    def test_an_equal_copy(self):
        self.copy("core")
        self.copy("db")
        shutil.rmtree(self.module / "db/query")   # a whole package that is not there: Bazel says so if it needs it
        (self.module / "core/README.md").unlink()
        self.result(0)

    def test_a_copy_with_another_file(self):
        self.copy("core")
        (self.module / "core/src/lib.rt").write_text("cora\n")   # as long as ours
        self.result(2, "core/src/lib.rt is not that of the checkout")
        self.not_built()

    def test_a_copy_with_one_more_file(self):
        self.copy("core")
        (self.module / "core/src/more.rt").write_text("")
        self.result(2, "core/src/more.rt is not that of the checkout")
        self.not_built()

    def test_a_copy_with_a_name_that_begins_with_a_dot(self):
        for name in ("core/src/.more.rt", "core/src/.more/x.rt"):
            with self.subTest(name):
                self.copy("core")
                write(self.module, {name: ""})
                self.result(2, "core/src/.more")
                self.not_built()
                shutil.rmtree(self.module / "core")

    def test_a_copy_without_a_source(self):
        self.copy("core")
        (self.module / "core/src/lib.rt").unlink()
        self.result(2, "core/src/lib.rt is not that of the checkout")
        self.not_built()

    def test_a_copy_without_a_folder_of_sources(self):
        self.copy("core")
        shutil.rmtree(self.module / "core/src")
        self.result(2, "core/src is not that of the checkout")
        self.not_built()

    def test_changed_during_the_build(self):
        self.copy("core")
        self.changed_during_a_build("echo cora > core/src/lib.rt", "echo core > core/src/lib.rt", "core/src/lib.rt is not that of the checkout")

    def test_a_link_changed_during_the_build(self):
        shutil.copytree(self.root / "core", self.work / "other")
        (self.module / "core").symlink_to(self.root / "core")
        self.changed_during_a_build('ln -sfn "$WORK/other" core', 'ln -sfn "$ROOT/core" core', "module/core is not that of the checkout")

    def test_a_source_of_the_checkout_changed_during_the_build(self):
        """Also one that the module does not have."""
        self.changed_during_a_build('echo cora > "$ROOT/core/src/lib.rt"', 'echo core > "$ROOT/core/src/lib.rt"', "a source changed during this run")

    def test_the_copy_is_in_a_folder_of_the_module(self):
        (self.module / "db").mkdir()
        (self.module / "db/query").symlink_to(self.root / "db/query")
        self.result(0, place="db/schema")

    def test_the_neighbour_of_a_nested_copy_is_of_another_checkout(self):
        shutil.copytree(self.root / "db/query", self.work / "other")
        (self.module / "db").mkdir()
        (self.module / "db/query").symlink_to(self.work / "other")
        self.result(2, "module/db/query is not that of the checkout", place="db/schema")
        self.not_built()

    def test_a_folder_that_the_checkout_does_not_have(self):
        write(self.module, {"mine/BUILD.bazel": "x"})
        self.result(0)

    def test_the_checkout_can_be_named(self):
        other = self.work / "second"
        write(other, {"core/src/lib.rt": "second\n"})
        (self.module / "core").symlink_to(other / "core")
        self.run_script('planted.build(BAZEL, MODULE, "//x:x", root=%r)' % str(other), 0)
        self.run_script('planted.build(BAZEL, MODULE, "//x:x")', 2)

    def test_no_module(self):
        _, out = self.run_script('planted.build(BAZEL, MODULE + "/none", "//x:x")', 2)
        self.assertIn("cannot read the module", out)


class Build(Case):
    """What Bazel is asked for, and what counts as built."""

    def test_the_options_ask_for_the_proof(self):
        """A bazelrc can ask for less. An option on the command line wins."""
        self.says("//x:x", "//y:y")
        self.run_script('planted.build(BAZEL, MODULE, "//x:x", "//y:y")', 0)
        asked = (self.work / "builds").read_text().split()
        self.assertEqual((asked[0], asked[-2:]), ("build", ["//x:x", "//y:y"]))
        for option in ("--build", "--build_tag_filters=", "--nobuild_tests_only", "--run_validations", "--output_groups=default", "--show_result=2"):
            self.assertIn(option, asked[1:-2])

    def says(self, *targets):
        """Bazel exits 0, and names TARGETS as built."""
        (self.work / "during").write_text("".join("echo 'Target %s up-to-date:'\n" % t for t in targets) + "exit 0\n")

    def test_exit_0_without_a_target_that_was_asked_for(self):
        for built in ((), ("//x:x",), ("//x:x", "//y:yy"), ("//x:x", "//z//y:y")):
            with self.subTest(built):
                self.says(*built)
                _, out = self.run_script('print("result", planted.build(BAZEL, MODULE, "//x:x", "//y:y"))', 2)
                self.assertIn("Bazel exits 0 without building //y:y" if built else "Bazel exits 0 without building //x:x", out)
                self.assertNotIn("result ", out)

    def test_no_target(self):
        self.says()
        _, out = self.run_script('print("result", planted.build(BAZEL, MODULE))', 2)
        self.assertIn("no target to build", out)
        self.assertFalse((self.work / "builds").exists())

    def test_a_build_that_takes_too_long(self):
        body = '''
            c = planted.OwnCopy(PLACE); c.fill(CRATE)
            try: print("result", planted.build(BAZEL, MODULE, "//x:x", timeout=2))
            except subprocess.TimeoutExpired: print("too long")
        '''
        shutil.copytree(self.root / "core", self.module / "core")
        (self.work / "during").write_text("exec sleep 20")
        self.assertEqual(self.run_script(body, 0)[1], "too long\n")
        for change, why in (("echo cora > core/src/lib.rt", "core/src/lib.rt is not that of the checkout"),
                            ("echo x > mail/src/lib.rt", "edited: 'src/lib.rt'"),
                            ('echo x > "$ROOT/core/src/lib.rt"', "a source changed during this run")):
            with self.subTest(change):
                self.clear()
                (self.work / "during").write_text(change + "; exec sleep 20")
                _, out = self.run_script(body, 2)
                self.assertIn(why, out)
                self.assertNotIn("too long", out)
                (self.module / "core/src/lib.rt").write_text("core\n")


class InPlace(Case):
    """A file of the checkout that is changed and put back."""

    def setUp(self):
        super().setUp()
        self.file = self.root / "mail/src/lib.rt"

    def test_put_and_restore(self):
        self.run_script('''
            f = planted.InPlace(CRATE + "/src/lib.rt")
            f.put(b"a longer planted text\\n"); assert open(f.path).read() == "a longer planted text\\n"
            f.put(b"x"); assert open(f.path).read() == "x"
            f.restore(); assert open(f.path).read() == "fn f()\\n"; f.put(b"y"); f.restore()
        ''', 0)
        self.assertEqual(self.file.read_text(), "fn f()\n")

    def test_put_back_after_an_error(self):
        self.run_script('f = planted.InPlace(CRATE + "/src/lib.rt"); f.put(b"bug"); sys.exit(1)', 1)
        self.assertEqual(self.file.read_text(), "fn f()\n")

    def test_put_back_after_half_a_write(self):
        _, out = self.run_script('''
            import resource
            f = planted.InPlace(CRATE + "/src/lib.rt"); resource.setrlimit(resource.RLIMIT_FSIZE, (50, 50)); f.put(b"x" * 100)
        ''', 2)
        self.assertIn("File too large", out)
        self.assertEqual(self.file.read_text(), "fn f()\n")

    def test_edited_by_somebody(self):
        for after in ('f.restore()', 'f.put(b"next")', "sys.exit(2)"):
            with self.subTest(after):
                self.file.write_text("fn f()\n")
                _, out = self.run_script('f = planted.InPlace(CRATE + "/src/lib.rt"); f.put(b"bug"); open(f.path, "w").write("theirs"); ' + after, 2)
                self.assertIn("is left as it is", out)
                self.assertEqual(self.file.read_text(), "theirs")

    def test_edited_by_somebody_before_the_first_put(self):
        self.run_script('f = planted.InPlace(CRATE + "/src/lib.rt"); open(f.path, "w").write("theirs"); f.put(b"bug")', 2)
        self.assertEqual(self.file.read_text(), "theirs")

    def test_replaced_by_somebody(self):
        """As an editor that writes a new file, or a change of branch, does it. The file that was there gets its text back."""
        for what in ("mail/src", "mail/src/lib.rt"):
            for after in ('f.restore()', 'f.put(b"next")', "sys.exit(2)"):
                with self.subTest(what, after=after):
                    _, out = self.run_script('''
                        f = planted.InPlace(CRATE + "/src/lib.rt"); f.put(b"bug")
                        os.rename(ROOT + "/%s", WORK + "/away"); os.makedirs(CRATE + "/src", exist_ok=True); open(f.path, "w").write("theirs")
                        %s
                    ''' % (what, after), 2)
                    self.assertIn("is left as it is", out)
                    self.assertEqual(self.file.read_text(), "theirs")
                    away = self.work / "away"
                    self.assertEqual((away / "lib.rt" if away.is_dir() else away).read_text(), "fn f()\n")
                shutil.rmtree(away) if away.is_dir() else away.unlink()
                self.file.write_text("fn f()\n")

    def test_a_build_with_a_planted_source_of_the_checkout(self):
        """It ends the script: the text could be anybody's. After `restore` a build counts again."""
        body = 'f = planted.InPlace(CRATE + "/src/lib.rt"); f.put(b"bug"); %s; print("result", planted.build(BAZEL, ROOT, "//mail:x")[0])'
        self.assertIn("a source changed during this run", self.run_script(body % "pass", 2)[1])
        self.assertEqual(self.file.read_text(), "fn f()\n")
        self.assertEqual(self.run_script(body % "f.restore()", 0)[1], "result 0\n")

    def test_a_link(self):
        (self.root / "link").symlink_to(self.file)
        self.run_script('planted.InPlace(ROOT + "/link")', 2)
        self.assertEqual(self.file.read_text(), "fn f()\n")


if __name__ == "__main__":
    unittest.main()
