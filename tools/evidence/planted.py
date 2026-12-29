"""For the planted-bug scripts: a copy of a crate that only this run made, a build that counts only if Bazel says
that it built the target, and an end with 2 if a source file of this checkout (of a type that sources.py lists) changes
during the run: every bug is planted in a new copy, so a refusal could be of that change, and not of the bug.

What this does not cover:
- Another process of the same user can always interfere. What is noticed is what is still so at the next check. After the
  last one a folder that takes the place of a copy is left alone too, but the exit status does not tell.
- An empty folder that takes the place of a new one before it is opened is taken for ours, and removed at the end.
- A file that takes the place of one of ours between the check and its removal is removed. A folder with something in it
  never is. An edit of a file of the checkout between InPlace's check and its write is lost.
- In the checkout itself, names that begin with a dot are not looked at (see sources.py).
- Bazel and the compiler read by path. A change that is undone before the build ends is not seen.
- A killed run (SIGTERM too: Python then runs no clean-up) leaves its copy, and the next run stops until a person removes
  it. InPlace then leaves the planted text in the checkout.
- A folder that only the module has, and its files at the top, are not compared with anything. A script notices a change
  there only if it builds the unchanged crate again at the end.
"""
import atexit, hashlib, importlib.util, os, shutil, subprocess, sys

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


_FOLDER = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
_copies = []   # every OwnCopy that is not removed yet


def _folder(name, at=None):
    """Makes the folder NAME, in the folder with the descriptor AT, and gives the descriptor of it."""
    os.mkdir(name, dir_fd=at)
    new = None
    try:
        new = os.open(name, _FOLDER, dir_fd=at)
        if os.listdir(new):
            raise OSError("%s was replaced before it was opened" % ascii(name))
    except OSError:
        if new is not None:
            os.close(new)
        try:
            os.rmdir(name, dir_fd=at)   # ours, if there was no descriptor left for it; it goes only if it is empty
        except OSError:
            pass
        raise
    return new


def _digest(name, at):
    with open(name, "rb", opener=lambda n, flags: os.open(n, flags | os.O_NOFOLLOW, dir_fd=at)) as f:
        return hashlib.sha256(f.read()).hexdigest()


class OwnCopy:
    """The new folder PATH. Ends the script with 2 if there is anything at PATH: os.mkdir decides that, so of two runs
    that start together only one gets the folder. The folder is removed at the end, also after an error, but not if
    the script is killed.

    Every folder of the copy is held open until it is removed, and `fill`, `write` and the removal go through these
    descriptors: a folder that takes the place of this one, or of one in it, is neither written to nor emptied. Only
    what this run made is removed. If somebody replaced or edited a part of it, the whole copy stays for that person to look
    at, and the next run stops. It takes one descriptor for each folder: with too few (ulimit -n), `fill` ends with 2."""

    def __init__(self, path):
        self.path = os.path.join(os.path.realpath(os.path.dirname(os.path.abspath(path))), os.path.basename(path))
        try:
            self.folder = _folder(self.path)
        except FileExistsError:
            stop("%s exists. This script does not replace it: remove it by hand (a killed run can leave one), or name a module without it" % path)
        except OSError as e:
            stop("cannot make %s: %s" % (path, e.strerror or e))
        self.dirs = {(): self.folder}   # (name, ...): its descriptor; a folder is always before those in it
        self.files = {}                 # (name, ...): its stat result
        self.texts = {}                 # (name, ...): the digest of what this run wrote: an edit in place keeps the inode
        atexit.register(self.remove)
        own(self.path)
        _copies.append(self)

    def ours(self):
        try:
            return os.path.samestat(os.lstat(self.path), os.fstat(self.folder))
        except OSError:
            return False

    def _verify(self):
        """OSError if something of the copy is gone, replaced or edited. Never goes into a folder that took the place of ours."""
        for entries in (self.dirs, self.files):
            for key, item in entries.items():
                if key:
                    found = os.stat(key[-1], dir_fd=self.dirs[key[:-1]], follow_symlinks=False)
                    if not os.path.samestat(os.fstat(item) if entries is self.dirs else item, found):
                        raise OSError("replaced: " + ascii("/".join(key)))
        for key, digest in self.texts.items():
            if _digest(key[-1], self.dirs[key[:-1]]) != digest:
                raise OSError("edited: " + ascii("/".join(key)))

    def check(self):
        """Ends the script with 2 if this copy is not exactly what this run made: Bazel would build that, or did."""
        if not self.ours():
            stop("%s is no longer the folder that this run made" % self.path)
        try:
            self._verify()
            for key, folder in self.dirs.items():
                for name in os.listdir(folder):
                    new = key + (name,)
                    if new not in self.dirs and new not in self.files and not any(c.path == os.path.join(self.path, *new) for c in _copies):
                        raise OSError("added: " + ascii("/".join(new)))
        except OSError as e:
            stop("%s is no longer the copy that this run made: %s" % (self.path, e))

    def empty(self):
        """Removes what this run put into the folder, and only that. OSError, before anything is removed, if some of it is
        not ours any more; and if there is something else in a folder of it, which then stays."""
        self._verify()
        for key in list(self.files):
            os.unlink(key[-1], dir_fd=self.dirs[key[:-1]])
            del self.files[key]
            self.texts.pop(key, None)
        for key in reversed(list(self.dirs)):
            if key:
                os.rmdir(key[-1], dir_fd=self.dirs[key[:-1]])
                os.close(self.dirs.pop(key))

    def _make(self, key, data, mode):
        """Makes the file KEY, which is not there yet."""
        at = self.dirs[key[:-1]]
        with open(key[-1], "wb", opener=lambda name, flags: os.open(name, flags | os.O_EXCL, 0o666, dir_fd=at)) as f:
            os.fchmod(f.fileno(), mode & 0o777)
            self.files[key] = os.fstat(f.fileno())   # before the text, so that a file that cannot be written whole goes too
            f.write(data)
        self.texts[key] = hashlib.sha256(data).hexdigest()   # not before the file is whole

    def _add(self, source, wanted, prefix=()):
        for name in wanted(source, os.listdir(source)):
            path, key = os.path.join(source, name), prefix + (name,)
            if os.path.isdir(path):
                self.dirs[key] = _folder(name, self.dirs[prefix])
                self._add(path, wanted, key)
            elif os.path.isfile(path):
                with open(path, "rb") as f:
                    data, mode = f.read(), os.fstat(f.fileno()).st_mode
                self._make(key, data, mode)
            else:
                raise OSError("neither a file nor a folder: " + ascii(path))

    def fill(self, crate, ignore=(), only=None):
        """The folder gets the files of CRATE as they are now, and nothing else: without the names that match IGNORE,
        and at the top only the names in ONLY. A link becomes what it leads to."""
        self.check()
        skip = shutil.ignore_patterns(*ignore)
        def wanted(at, names):
            left = skip(at, names)
            return [n for n in names if n not in left and (only is None or at != crate or n in only)]
        try:
            self.empty()
            self._add(crate, wanted)
        except OSError as e:
            stop("cannot copy %s to %s: %s" % (crate, self.path, e))
        self.check()

    def write(self, name, text):
        """TEXT in place of the file NAME, a path in this folder without `..`. It becomes a new file: nothing else that
        has the old one as a link changes, and no link on the way is followed."""
        self.check()
        key = tuple(part for part in name.split("/") if part not in ("", "."))   # ./src/lib.rt is src/lib.rt
        if name.startswith("/") or key not in self.files:   # no recorded name is `..`
            stop("not a file of the copy: " + ascii(name))
        data, mode = text.encode("utf-8"), self.files[key].st_mode
        try:
            os.unlink(key[-1], dir_fd=self.dirs[key[:-1]])
            del self.files[key], self.texts[key]
            self._make(key, data, mode)
        except OSError as e:
            stop("cannot write %s in %s: %s" % (ascii(name), self.path, e))
        self.check()

    def remove(self):
        """Also before the end of the script, and then once more at the end, where there is nothing left to do."""
        if self in _copies:
            _copies.remove(self)
        try:
            if self.dirs:
                self.empty()
                if self.ours():
                    os.rmdir(self.path)
        except OSError as e:
            print("not removed: %s: %s" % (self.path, e), file=sys.stderr)
        finally:
            for folder in self.dirs.values():
                os.close(folder)
            self.dirs.clear()


class InPlace:
    """A file of the checkout that a script changes in place and puts back. It is held open, and everything goes through
    that: never into a file that took its place, alone or with its folder. Ends the script with 2 if there is another
    file at PATH, or another text in it than this run put there; that text stays. At the end of the script the first text
    is put back, but an exit status cannot change there: call `restore` before the result counts.

    Another hard link to the file has the planted text too, until it is put back. `build` and `same_sources` take a planted
    source of the checkout for a change of somebody else, and end the script with 2: restore it before you call them."""

    def __init__(self, path):
        self.path = path
        try:
            self.file = open(path, "r+b", buffering=0)
            self.first = self.now = self._text()
        except OSError as e:
            stop("cannot open %s to change it: %s" % (path, e.strerror))
        self.check()   # PATH can be a link
        atexit.register(self._end)

    def _text(self):
        self.file.seek(0)
        return self.file.read()

    def _set(self, data):
        try:
            self.file.seek(0)
            self.file.truncate()
            left = memoryview(data)
            while left:
                left = left[self.file.write(left):]
            self.now = data
        except BaseException as e:
            self.now = self._text()   # a part of DATA: ours, so that the first text can still be put back
            if isinstance(e, OSError):
                stop("cannot write %s: %s" % (self.path, e.strerror))
            raise

    def check(self):
        try:
            same = os.path.samestat(os.lstat(self.path), os.fstat(self.file.fileno()))
        except OSError:
            same = False
        if not same or self._text() != self.now:
            stop("%s is not the file, or has not the text, that this run knows. What somebody else put there is left as it is" % self.path)

    def put(self, data):
        """DATA (bytes) in place of the text."""
        self.check()
        self._set(data)

    def restore(self):
        """The first text again. If our file was moved away, it gets it too, before the script ends with 2."""
        if self.now != self.first and self._text() == self.now:
            self._set(self.first)
        self.check()

    def _end(self):
        if self.now != self.first:
            try:
                self.restore()
            except SystemExit:   # it said why
                pass


def _no_sources(folder):
    """FOLDER has no source file, except in Bazel packages of its own: Bazel fails by itself if it needs one of those."""
    for _, inner, files in os.walk(folder):
        if "BUILD.bazel" in files:
            inner[:] = []
        elif any(name.endswith(sources.SOURCES) for name in files):
            return False
    return True


def _other(there, here):
    """The first path under THERE that is not what this checkout has at HERE, or None. It is the same file or folder, one
    of this run's copies, or a copy of HERE: no file differs, none is added, and no source of a package in it is missing."""
    if any(c.path == there for c in _copies) or os.path.exists(there) and os.path.exists(here) and os.path.samefile(there, here):
        return None
    try:
        if os.path.isdir(there) and not os.path.islink(there) and os.path.isdir(here):
            has = os.listdir(there)
            for name in sorted(has):
                found = _other(os.path.join(there, name), os.path.join(here, name))
                if found:
                    return found
            for name in sorted(set(os.listdir(here)) - set(has)):
                if name.endswith(sources.SOURCES) or not _no_sources(os.path.join(here, name)):
                    return os.path.join(there, name)
            return None
        with open(there, "rb") as a, open(here, "rb") as b:
            return None if a.read() == b.read() else there
    except OSError:
        return there


def same_module(module, root=sources.ROOT):
    """Ends the script with 2 if a folder at the top of MODULE that the checkout ROOT has too is not that folder or a copy
    of it (or one of this run's copies): a refusal could be of another checkout's sources."""
    try:
        module = os.path.realpath(module)
        if os.path.samefile(module, root):
            return
        names = sorted(os.listdir(module))
    except OSError as e:
        stop("cannot read the module %s: %s" % (module, e.strerror))
    for name in names:
        if name != "build" and not name.startswith((".", "bazel-")) and os.path.isdir(os.path.join(root, name)):
            found = _other(os.path.join(module, name), os.path.join(root, name))
            if found:
                stop("%s is not that of the checkout %s, so a refusal could be of it" % (found, root))


def build(bazel, module, *targets, timeout=None, root=sources.ROOT):
    """(exit status, output) of the verified build of TARGETS. A bazelrc can ask for less than the proof, or for no
    build at all, and Bazel still exits 0: the options ask for the proof, and an exit 0 that does not name every target
    as built ends the script with 2. It is neither a proof of the unchanged crate nor a planted bug that was accepted.
    So does a source that changed meanwhile, a copy of this run that is not as the run made it, and a folder of MODULE that
    is not that of the checkout ROOT, before the build or after it, whether it succeeds, fails or takes longer than TIMEOUT.
    If none of that ends the script, a build that took too long raises subprocess.TimeoutExpired."""
    if not targets:
        stop("no target to build in %s" % module)
    same_module(module, root)
    late = None
    try:
        r = subprocess.run([bazel, "build", "--build", "--build_tag_filters=", "--nobuild_tests_only", "--run_validations",
                            "--output_groups=default", "--show_result=%d" % len(targets), *targets],
                           cwd=module, capture_output=True, text=True, errors="replace", timeout=timeout)
    except subprocess.TimeoutExpired as e:
        late = e
    except OSError as e:
        stop("cannot run %s in %s: %s" % (bazel, module, e.strerror))
    same_sources()
    same_module(module, root)
    for copy in _copies:
        copy.check()
    if late:
        raise late
    out = r.stdout + r.stderr
    for target in targets:
        if r.returncode == 0 and "Target %s up-to-date" % target not in out:
            print(out[-2000:])
            stop("Bazel exits 0 without building %s (see your bazelrc files)" % target)
    return r.returncode, out
