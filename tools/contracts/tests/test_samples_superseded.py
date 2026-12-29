"""The committed mutation samples are superseded, and every quote of them says so.

`mutate.py` did not check that a refused proof was the named target's, and its log does not name
the target. So each sample report says "Superseded" before its first count, and each block of a
Markdown file that quotes such a run says "superseded, do not quote", with a link to the section
of `samples/README.md` that gives the reason. A block is a table row, a top-level list item or a
paragraph. A paragraph also speaks for the list or table that follows it: it can name the run that
an item counts, and its mark covers the items.

This finds a quote by the sample's path, by the script's path with a count or a kill rate, or by a
count of "mutation survivors". A count is a number next to a word such as "mutants", "killed" or
"survived". It cannot see a count in other words, one copied without the path (the bare name
`mutate.py` is not enough), one in a later paragraph than the path, or a table whose cells hold
bare numbers. A new run that does name its target changes this test together with its sample.
"""

import glob
import os
import re
import unittest

REPO = os.path.realpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", ".."))
SAMPLES = os.path.join(REPO, "tools", "contracts", "samples")
README = os.path.join(SAMPLES, "README.md")

MARK = ("Superseded. The script that made this did not check that the refused proof was the named target's, "
        "and the log does not name the target. Do not quote these counts.")
COUNT = re.compile(r"\d+\W+(?:mutants?|killed|survived|survivors?|(?:strict )?kill rate)\b"
                   r"|\bkilled\W+(?:all\W+)?\d|\bkill rate\W+(?:(?:of|is|was)\W+)?\d", re.I)
SURVIVORS = re.compile(r"\b(?:\d+|no|zero)\W+mutation survivors?\b", re.I)
SHORT = re.compile(r"(?<!not )\bsuperseded, do not quote\b", re.I)
LINK = re.compile(r"\]\(([^)#\s]*samples/README\.md)#mutate-is-superseded\)")
COMMENT = re.compile(r"<!--.*?-->", re.S)
ITEM = re.compile(r"(?:[-*+]|\d{1,2}\.) ")


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def flat(text):
    return " ".join(text.replace("**", "").split())


def blocks(text):
    """(line number, text, the paragraph that leads to it) of each table row, list item and paragraph."""
    start, lines, lead = 0, [], ""
    for n, line in enumerate(text.split("\n") + [""], 1):
        row = line.startswith("|")
        if lines and (row or not line.strip() or ITEM.match(line)):
            block = "\n".join(lines)
            if ITEM.match(block) or block[0].isspace():
                yield start, block, lead
            else:
                yield start, block, ""
                lead = block
            lines = []
        if row:
            yield n, line, lead
        elif line.strip():
            start = start if lines else n
            lines.append(line)


def quotes(block, lead=""):
    return bool("samples/mutate" in block
                or "tools/contracts/mutate.py" in lead + block and COUNT.search(flat(block))
                or "samples/mutate" in lead and COUNT.search(flat(block))
                or SURVIVORS.search(flat(block)))


def marked(block, folder):
    block = COMMENT.sub("", block)  # a reader of the page does not see it
    return bool(SHORT.search(flat(block))) and any(
        os.path.realpath(os.path.join(folder, link)) == README for link in LINK.findall(block))


def markdown_files():
    """Those of the checkout, without the ignored build output (`build/`, `bazel-*`)."""
    for folder, names, files in os.walk(REPO):
        names[:] = [n for n in names if n != "build" and not n.startswith((".", "bazel-"))]
        if folder == SAMPLES:
            names.remove("mutate")
            files.remove("README.md")
        yield from (os.path.join(folder, f) for f in files if f.endswith(".md"))


class SamplesSupersededTest(unittest.TestCase):
    def test_each_sample_says_so_before_its_first_count(self):
        samples = sorted(glob.glob(os.path.join(SAMPLES, "mutate", "*.md")))
        self.assertTrue(samples)
        for path in samples:
            with self.subTest(os.path.relpath(path, REPO)):
                head = read(path).partition("| Mutants |")[0]
                head = COMMENT.sub("", head)
                self.assertTrue(MARK in flat(head), "no mark before the counts")

    def test_the_readme_says_so_before_its_first_count(self):
        head, table, _ = read(README).partition("| Mutants |")
        self.assertTrue(table)
        head = COMMENT.sub("", head)
        self.assertTrue(MARK in flat(head), "no mark before the counts")
        self.assertIn("\n## `mutate/` is superseded\n", head, "the short marks link to this section")

    def test_each_quote_says_so(self):
        found = 0
        for path in markdown_files():
            folder = os.path.dirname(path)
            for line, block, lead in blocks(read(path)):
                if quotes(block, lead):
                    found += 1
                    with self.subTest("%s:%d" % (os.path.relpath(path, REPO), line)):
                        self.assertTrue(marked(block, folder) or marked(lead, folder),
                                        "quotes a superseded mutation run without the mark")
        self.assertGreater(found, 0)

    def test_what_counts_as_a_quote(self):
        script = "Run of `tools/contracts/mutate.py`"
        for text, expected in ((script + ": 3 mutants.", 1), (script + ", **50% kill rate**.", 1),
                               (script + " killed 2 of 3.", 1),
                               (script + ":\n- **3 mutants**, **2 killed**\n- a note", 1),
                               (script + ":\n\n1. 3 mutants\n\n   2 killed\n", 2),
                               ("0 mutation survivors.", 1), ("No mutation survivors.", 1),
                               (script + ".", 0), ("- 3 mutants of another script", 0),
                               (script + ".\n\nAnother paragraph.\n- 3 mutants", 0)):
            with self.subTest(text):
                self.assertEqual(sum(quotes(block, lead) for _, block, lead in blocks(text)), expected)

    def test_what_counts_as_a_mark(self):
        good = "**Superseded, do not quote these counts** ([why](samples/README.md#mutate-is-superseded))."
        folder = os.path.dirname(SAMPLES)
        self.assertTrue(marked(good, folder))
        self.assertFalse(marked("<!-- " + good + " -->", folder))
        for old, new in (("Superseded", "Not superseded"), ("do not quote", "quote"), (", do not quote these counts", ""),
                         ("#mutate-is-superseded", "#mutate-is-supersede"), ("#mutate-is-superseded", ""),
                         ("samples/", "other/samples/")):
            with self.subTest(new or "without " + old):
                self.assertFalse(marked(good.replace(old, new), folder))


if __name__ == "__main__":
    unittest.main()
