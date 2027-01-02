"""Add the front page, and Markdown copies of the docs for agents. home.py SITE OUT"""
import hashlib
import re
import shutil
import sys
from pathlib import Path

site, out = Path(sys.argv[1]), Path(sys.argv[2])
page = (site / "home/index.html").read_text(encoding="utf-8")
for name in ("home.css", "home.js"):
    data = (site / "home" / name).read_bytes()
    stem, ext = name.split(".")
    hashed = f"{stem}-{hashlib.sha256(data).hexdigest()[:10]}.{ext}"
    (out / hashed).write_bytes(data)
    if page.count(f'"/{name}"') != 1:
        sys.exit(f"home/index.html should use /{name} once")
    page = page.replace(f'"/{name}"', f'"/{hashed}"')
(out / "index.html").write_text(page, encoding="utf-8")
for name in ("icon.svg", "card.png"):
    shutil.copy(site / "home" / name, out / name)
shutil.copytree(site / "theme/webfonts", out / "webfonts", dirs_exist_ok=True)
shutil.copy(site / "pages/llms.txt", out / "llms.txt")
docs = out / "docs"
shutil.copy(docs / "404.html", out / "404.html")  # The CDN serves this for any missing page.
(docs / ".nojekyll").unlink(missing_ok=True)
for source in (site / "build/src").glob("*.md"):
    if source.name != "SUMMARY.md":
        shutil.copy(source, docs / source.name)
for url in re.findall(r"https://cascabel\.dev/(docs/[a-z0-9-]+\.[a-z]+)", (out / "llms.txt").read_text(encoding="utf-8") + page):
    if not (out / url).exists():
        sys.exit(f"missing page: {url}")
