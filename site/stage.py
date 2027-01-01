"""Copy the published pages from docs/ into the mdBook source folder.

Links between published pages stay relative. Links to anything else in the
repository (source files, PROOF-STATUS files, unpublished docs) are rewritten
to absolute URLs under REPO_URL, so the site has no dead relative links.
"""
import os
import re
import subprocess
import sys

PAGES = [
    "api-layer", "assets", "richtext",
    "quickstart", "release-notes", "philosophy", "influences", "api", "features", "access-control",
    "concurrency", "wasm", "building", "contracts", "contract-tools",
    "guarantees", "status", "production-evidence", "architecture-roadmap", "css", "mfa",
]
ROOT_PAGES = {"CONTRIBUTING.md": "contributing.md", "MODELS.md": "models.md"}
LINK = re.compile(r"`[^`\n]*`|\]\(([^)\s]+)\)")


def rewrite(target, repo_root, repo_url, ref, published, source_dir):
    if re.match(r"^[a-z][a-z0-9+.-]*:", target) or target.startswith("#"):
        return target
    path, _, anchor = target.partition("#")
    resolved = os.path.normpath(os.path.join(source_dir, path))
    rel = os.path.relpath(resolved, repo_root)
    if rel.startswith(".."):
        sys.exit(f"link leaves the repository: {target}")
    if rel in published:
        return published[rel] + ("#" + anchor if anchor else "")
    if not os.path.exists(resolved):
        sys.exit(f"missing source for {target}")
    kind = "tree" if path.endswith("/") or os.path.isdir(resolved) else "blob"
    url = f"{repo_url}/{kind}/{ref}/{rel}"
    return url + ("#" + anchor if anchor else "")


def main():
    repo_root, stage, repo_url = sys.argv[1], sys.argv[2], sys.argv[3].rstrip("/")
    if os.path.exists(os.path.join(repo_root, ".git")):
        commit = subprocess.check_output(
            ["git", "-C", repo_root, "rev-parse", "HEAD"], text=True
        ).strip()
    else:
        commit = os.environ.get("CASCABEL_COMMIT", "")
        if not re.fullmatch("[0-9a-f]{40}", commit):
            sys.exit("Set CASCABEL_COMMIT to the full Cascabel commit for this source archive.")
    published = {f"docs/{p}.md": p + ".md" for p in PAGES}
    published.update(ROOT_PAGES)
    for source, page in published.items():
        ref = "v0.2.2" if page == "quickstart.md" else commit
        source = os.path.join(repo_root, source)
        with open(source, encoding="utf-8") as f:
            text = f.read()

        def link(match):
            if match[1] is None:
                return match[0]
            dest = rewrite(match[1], repo_root, repo_url, ref, published, os.path.dirname(source))
            return "](" + dest + ")"

        with open(os.path.join(stage, page), "w", encoding="utf-8") as f:
            f.write(LINK.sub(link, text))


if __name__ == "__main__":
    main()
