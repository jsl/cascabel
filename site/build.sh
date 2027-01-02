#!/usr/bin/env bash
# Build the docs site into site/build/html.
#   MDBOOK    mdBook binary (default: mdbook on PATH)
#   REPO_URL  where links to repository files point (default: the GitHub repo)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(dirname "$here")"
mdbook="${MDBOOK:-mdbook}"
repo_url="${REPO_URL:-https://github.com/jsl/cascabel}"
stage="$here/build/src"

rm -rf "$here/build"
mkdir -p "$stage/logo" "$stage/webfonts"
cp "$here"/theme/webfonts/* "$stage/webfonts/"
cp "$here"/pages/SUMMARY.md "$here"/pages/index.md "$stage/"
cp "$here/shed/rattlers.png" "$stage/logo/"
cp "$root/docs/logo/cascabel.svg" "$stage/logo/"
python3 -I "$here/stage.py" "$root" "$stage" "$repo_url"
"$mdbook" build "$here"
python3 -I "$here/search_metadata.py" "$here/build/html/docs"
python3 -I "$here/home.py" "$here" "$here/build/html"
echo "site: $here/build/html/index.html"
