"""Copy the published pages from docs/ into the mdBook source folder.

Links between published pages stay relative. Links to anything else in the
repository (source files, PROOF-STATUS files, unpublished docs) are rewritten
to absolute URLs under REPO_URL, so the site has no dead relative links.
"""
import os
import re
import sys

PAGES = [
    "quickstart", "release-notes", "philosophy", "influences", "api", "features", "access-control",
    "concurrency", "wasm", "building", "contracts", "contract-tools",
    "guarantees", "status", "production-evidence", "architecture-roadmap", "css", "mfa",
]
LINK = re.compile(r"\]\(([^)\s]+)\)")


def rewrite(target, repo_root, repo_url, published):
    if re.match(r"^[a-z][a-z0-9+.-]*:", target) or target.startswith("#"):
        return target
    path, _, anchor = target.partition("#")
    if path in published:
        return target
    resolved = os.path.normpath(os.path.join(repo_root, "docs", path))
    rel = os.path.relpath(resolved, repo_root)
    if rel.startswith(".."):
        sys.exit(f"link leaves the repository: {target}")
    kind = "tree" if path.endswith("/") or os.path.isdir(resolved) else "blob"
    url = f"{repo_url}/{kind}/main/{rel}"
    return url + ("#" + anchor if anchor else "")


def main():
    repo_root, stage, repo_url = sys.argv[1], sys.argv[2], sys.argv[3].rstrip("/")
    published = {p + ".md" for p in PAGES}
    for page in PAGES:
        with open(os.path.join(repo_root, "docs", page + ".md"), encoding="utf-8") as f:
            text = f.read()
        text = LINK.sub(lambda m: "](" + rewrite(m.group(1), repo_root, repo_url, published) + ")", text)
        with open(os.path.join(stage, page + ".md"), "w", encoding="utf-8") as f:
            f.write(text)


if __name__ == "__main__":
    main()
