"""For the planted-bug scripts: a copy of a crate that only this run made, a build that counts only if Bazel says
that it built the target, and an end with 2 if a source file of this checkout (of a type that sources.py lists) changes
during the run: every bug is planted in a new copy, so a refusal could be of that change, and not of the bug.
"""
import atexit, importlib.util, os, shutil, subprocess, sys

sys.dont_write_bytecode = True   # nothing new in the checkout

# by its path: crypto/scripts has a sources.py too
_spec = importlib.util.spec_from_file_location("evidence_sources", os.path.join(os.path.dirname(os.path.realpath(__file__)), "sources.py"))
sources = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sources)


def stop(why):
    print("ERROR: " + why, flush=True)
    sys.exit(2)


_watched = {}   # folder: the digests when this run began
_own = []       # what this run itself writes, if it is in the checkout


def watch(folder):
    _watched[os.path.realpath(folder)] = sources.digests(["."], os.path.realpath(folder))


watch(sources.ROOT)


def own(folder):
    """FOLDER was made by this run for its own copies: no source of the checkout, also if it is in the checkout."""
    _own.append(os.path.realpath(folder))


def same_sources():
    """Ends the script with 2 if a source file is new, gone or changed since the script began."""
    for root, before in _watched.items():
        now = sources.digests(["."], root)
        for path in sorted(before.keys() | now.keys()):
            full = os.path.join(root, path)
            if before.get(path) != now.get(path) and not any(full.startswith(mine + os.sep) for mine in _own):
                stop("a source changed during this run, so its results count for nothing: " + ascii(path))


class OwnCopy:
    """The new folder PATH. Ends the script with 2 if there is anything at PATH: os.mkdir decides that, so of two runs
    that start together only one gets the folder. The folder is removed at the end, also after an error, but not if
    the script is killed. Nothing is removed at PATH unless it is still this very folder.

    fill() has a known gap between its check and its copy: a folder that takes the place of this one in between is
    written to. It must not be used before that is closed."""

    def __init__(self, path):
        self.path = os.path.join(os.path.realpath(os.path.dirname(os.path.abspath(path))), os.path.basename(path))
        try:
            os.mkdir(self.path)
        except FileExistsError:
            stop("%s exists. This script does not replace it: remove it by hand (a killed run can leave one), or name a module without it" % path)
        except OSError as e:
            stop("cannot make %s: %s" % (path, e.strerror))
        self.folder = os.open(self.path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        atexit.register(self.remove)
        own(self.path)

    def ours(self):
        try:
            return os.path.samestat(os.lstat(self.path), os.fstat(self.folder))
        except OSError:
            return False

    def empty(self):
        """Removes what is in this folder, through its descriptor: never what another folder of that name has."""
        for _, folders, files, at in os.fwalk(".", topdown=False, dir_fd=self.folder):
            for name in files:
                os.unlink(name, dir_fd=at)
            for name in folders:
                try:
                    os.rmdir(name, dir_fd=at)
                except NotADirectoryError:   # a link to a folder
                    os.unlink(name, dir_fd=at)

    def fill(self, crate, ignore=(), only=None):
        """The folder gets the files of CRATE as they are now, and nothing else: without the names that match IGNORE,
        and at the top only the names in ONLY."""
        if not self.ours():
            stop("%s is no longer the folder that this run made" % self.path)
        self.empty()
        skip = shutil.ignore_patterns(*ignore)
        shutil.copytree(crate, self.path, dirs_exist_ok=True, ignore=lambda at, names: skip(at, names) | (
            {n for n in names if n not in only} if only is not None and at == crate else set()))

    def remove(self):
        try:
            self.empty()
            if self.ours():
                os.rmdir(self.path)
        except OSError as e:
            print("not removed: %s: %s" % (self.path, e), file=sys.stderr)


def build(bazel, module, *targets, timeout=None):
    """(exit status, output) of the verified build of TARGETS. A bazelrc can ask for less than the proof, or for no
    build at all, and Bazel still exits 0: the options ask for the proof, and an exit 0 that does not name every target
    as built ends the script with 2. It is neither a proof of the unchanged crate nor a planted bug that was accepted.
    So does a source that changed meanwhile."""
    try:
        r = subprocess.run([bazel, "build", "--build", "--build_tag_filters=", "--nobuild_tests_only", "--run_validations",
                            "--output_groups=default", "--show_result=%d" % len(targets), *targets],
                           cwd=module, capture_output=True, text=True, errors="replace", timeout=timeout)
    except OSError as e:
        stop("cannot run %s in %s: %s" % (bazel, module, e.strerror))
    out = r.stdout + r.stderr
    same_sources()
    for target in targets:
        if r.returncode == 0 and "Target %s up-to-date" % target not in out:
            print(out[-2000:])
            stop("Bazel exits 0 without building %s (see your bazelrc files)" % target)
    return r.returncode, out
