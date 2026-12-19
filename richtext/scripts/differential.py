#!/usr/bin/env python3
"""Differential check of cascabel_richtext against the CommonMark spec examples.

    python3 richtext/scripts/differential.py SPEC.json [RENDER_BINARY] [--list] [--json OUT]

SPEC.json is the CommonMark spec's example list (https://spec.commonmark.org/0.31.2/spec.json;
it is CC-BY-SA, so it is not copied into this repository). RENDER_BINARY defaults to
build/agent/richtext_render (built by `tools/agent/check richtext --fast`).

Both outputs are compared structurally: parsed with html.parser into a sequence of start
tags (with attributes), end tags and text, with whitespace between block elements dropped and
runs of whitespace in text made one space. The expected side is first mapped onto this crate's
fixed vocabulary, which is a deliberate difference and not a failure:
  h1..h6 -> h2, h3, h4, h4, h4, h4 (the heading floor of Policy::document());
  blockquote -> div class="blockquote";  the rel attribute on links is ignored.
An example passes when the two sequences are equal. Each failure is put in one category
(by section, and by what the example uses) so deviations can be listed honestly.
"""
import html
import json
import os
import re
import subprocess
import sys
from html.parser import HTMLParser

SEP = b"\x01\x02\x03"
BLOCK = {"p", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "blockquote", "div", "pre", "hr", "table",
         "thead", "tbody", "tr", "th", "td"}


class Canon(HTMLParser):
    def __init__(self, expected):
        super().__init__(convert_charrefs=True)
        self.expected = expected
        self.out = []
        self.in_pre = 0

    def tag(self, t):
        if self.expected:
            if t in ("h1", "h2", "h3", "h4", "h5", "h6"):
                return "h" + str(min(4, int(t[1]) + 1))
            if t == "blockquote":
                return "div"
        return t

    def handle_starttag(self, t, attrs):
        a = [(k, v or "") for k, v in attrs if k != "rel"]
        if self.expected and t == "blockquote":
            a = [("class", "blockquote")]
        if t == "pre":
            self.in_pre += 1
        self.out.append(("start", self.tag(t), tuple(sorted(a))))

    def handle_startendtag(self, t, attrs):
        self.handle_starttag(t, attrs)
        if t not in ("br", "hr", "img", "input"):
            self.handle_endtag(t)

    def handle_endtag(self, t):
        if t == "pre":
            self.in_pre -= 1
        self.out.append(("end", self.tag(t)))

    def handle_data(self, d):
        if self.in_pre:
            self.out.append(("text", d))
        else:
            self.out.append(("text", re.sub(r"\s+", " ", d)))


def canon(markup, expected):
    p = Canon(expected)
    p.feed(markup)
    p.close()
    seq = []
    for item in p.out:
        if item[0] == "text" and seq and seq[-1][0] == "text":
            seq[-1] = ("text", seq[-1][1] + item[1])
        else:
            seq.append(item)
    # whitespace-only text next to a block tag is layout, not content; trim text at block edges
    out = []
    for i, item in enumerate(seq):
        if item[0] == "text":
            prev = seq[i - 1] if i > 0 else None
            nxt = seq[i + 1] if i + 1 < len(seq) else None
            t = item[1]
            if prev is None or (prev[1] in BLOCK and prev[1] != "pre"):
                t = t.lstrip() if not (prev and prev[0] == "start" and prev[1] == "code") else t
            if nxt is None or (nxt[1] in BLOCK and nxt[1] != "pre"):
                t = t.rstrip()
            if t == "":
                continue
            out.append(("text", t))
        else:
            out.append(item)
    return out


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    flags = [a for a in sys.argv[1:] if a.startswith("--")]
    if not args:
        print(__doc__)
        sys.exit(2)
    spec = json.load(open(args[0]))
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    binary = args[1] if len(args) > 1 else os.path.join(root, "build", "agent", "richtext_render")
    out_dir = os.environ.get("CASCABEL_AGENT_OUT", os.path.join(root, "build", "agent"))
    batch = os.path.join(out_dir, "differential-input.bin")
    with open(batch, "wb") as f:
        f.write(SEP.join(e["markdown"].encode("utf-8") for e in spec))
    run = subprocess.run([binary, batch, "html"], capture_output=True, timeout=600)
    outputs = run.stdout.split(SEP)
    if len(outputs) != len(spec):
        print("render binary gave %d outputs for %d examples" % (len(outputs), len(spec)))
        sys.exit(1)
    passed = 0
    by_section = {}
    failures = []
    for e, got in zip(spec, outputs):
        g = got.decode("utf-8", "replace")
        ok = canon(g, False) == canon(e["html"], True)
        s = by_section.setdefault(e["section"], [0, 0])
        s[1] += 1
        if ok:
            passed += 1
            s[0] += 1
        else:
            failures.append({"example": e["example"], "section": e["section"], "markdown": e["markdown"],
                             "expected": e["html"], "got": g})
    total = len(spec)
    print("CommonMark %s examples: %d of %d pass structurally (%.1f%%)" %
          ("0.31.2", passed, total, 100.0 * passed / total))
    for sec, (p, t) in sorted(by_section.items(), key=lambda kv: kv[0]):
        print("  %-40s %3d / %3d" % (sec, p, t))
    if "--list" in flags:
        for f in failures:
            print("--- example %d (%s)\n%r\nexpected: %r\n     got: %r" % (f["example"], f["section"], f["markdown"],
                                                                         f["expected"], f["got"]))
    for flag in flags:
        if flag.startswith("--json="):
            json.dump({"passed": passed, "total": total, "by_section": by_section,
                       "failures": [f["example"] for f in failures]}, open(flag[7:], "w"), indent=1)


if __name__ == "__main__":
    main()
