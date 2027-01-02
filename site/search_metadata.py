"""Give public mdBook chapters distinct search snippets and canonical links."""
from html import escape
from pathlib import Path
import re
import sys
from xml.etree import ElementTree as ET

HOME = "https://cascabel.dev/"
ORIGIN = HOME + "docs/"
DESCRIPTIONS = {
    "index": "Guides and reference for Cascabel, an experimental web framework written in Rattle: typed routes, forms, interactive pages and the contracts behind them.",
    "quickstart": "Run the Cascabel notes app locally with Rattle, then follow a request from a typed route through the handler to a rendered page.",
    "release-notes": "See what shipped in Cascabel 0.2.2, the experimental Rattle web framework, and which limitations apply to this release.",
    "philosophy": "Read the six design rules behind Cascabel, including how typed declarations keep server and client code in agreement.",
    "influences": "Explore the web frameworks and programming languages that informed Cascabel and where their approaches differ.",
    "api": "Learn the Cascabel API through Rattle examples of routes, handlers, HTML pages and forms.",
    "features": "Connect Rattle client code to Cascabel server procedures, JSON, forms and live updates over WebSockets.",
    "api-layer": "Build JSON APIs in Cascabel with typed endpoints, CORS policies, bearer tokens and OpenAPI descriptions.",
    "assets": "Serve static assets in Cascabel with fingerprinted filenames, caching, compression and byte ranges.",
    "richtext": "Render Markdown as typed HTML in Cascabel and learn what the supported formatting and link policies allow.",
    "access-control": "Configure request authority, sessions and authorization for Cascabel applications written in Rattle.",
    "concurrency": "Understand shared state and the difference between read and write handlers in the Cascabel web server.",
    "wasm": "Learn how Cascabel compiles interactive Rattle client views to WebAssembly and what runs in the browser.",
    "css": "Connect stylesheet classes to Cascabel views and review the limits of CSS checking.",
    "mfa": "Learn how Cascabel handles second-factor sign-in and when a session may be issued.",
    "building": "Set up the pinned Rattle compiler and Bazel, build Cascabel examples and reproduce the verification results on Linux.",
    "contracts": "Write and check Rattle contracts for Cascabel code with worked examples of preconditions and postconditions.",
    "contract-tools": "Inspect contract changes and compare source with reviewed contract locks using Cascabel’s command-line tools.",
    "guarantees": "See which Cascabel guarantees are proved, which depend on assumptions and which are covered by tests.",
    "status": "Read the Cascabel 0.2.2 verification report, including conditional verdicts and the targets that remain unproved.",
    "production-evidence": "Run Cascabel’s production example to check tenant access, durable writes, recovery, shutdown and release evidence.",
    "architecture-roadmap": "Track planned changes to Cascabel’s architecture and the evidence needed to support them.",
    "contributing": "Contribute to Cascabel on GitHub. Learn how to propose features, reproduce bugs and document human and AI contributions.",
    "models": "Read the model credits and attribution notes for the initial release of Cascabel.",
}


def build(root):
    pages = {p.stem for p in root.glob("*.html")}
    extra = {"404", "toc", "print"}
    if pages != DESCRIPTIONS.keys() | extra:
        raise ValueError(f"Update search metadata for {pages ^ (DESCRIPTIONS.keys() | extra)}")
    sitemap = ET.Element("urlset", xmlns="http://www.sitemaps.org/schemas/sitemap/0.9")
    ET.SubElement(ET.SubElement(sitemap, "url"), "loc").text = HOME
    for slug in sorted(pages):
        path = root / f"{slug}.html"
        page = path.read_text(encoding="utf-8")
        if slug in extra:
            if 'name="robots"' not in page:
                page = page.replace("</head>", '<meta name="robots" content="noindex">\n    </head>', 1)
        else:
            url = ORIGIN if slug == "index" else ORIGIN + path.name
            ET.SubElement(ET.SubElement(sitemap, "url"), "loc").text = url
            if slug == "index":
                page = re.sub(r"<title>.*?</title>", "<title>Cascabel docs | Web framework for Rattle</title>", page, count=1)
            title = re.search(r"<title>(.*?)</title>", page)[1]
            description = escape(DESCRIPTIONS[slug])
            tags = [
                f'<meta name="description" content="{description}">',
                f'<link rel="canonical" href="{url}">',
                f'<meta property="og:url" content="{url}">',
                f'<meta property="og:title" content="{title}">',
                f'<meta property="og:description" content="{description}">',
                '<meta property="og:type" content="website">',
                '<meta property="og:image" content="https://cascabel.dev/card.png">',
                '<meta property="og:image:alt" content="Hear it before it bites, beside a snake rattle">',
                '<meta name="twitter:card" content="summary_large_image">',
            ]
            page, count = re.subn(r'<meta name="description"[^>]*>', lambda _: "\n        ".join(tags), page)
            if count != 1:
                raise ValueError(f"Unexpected mdBook description in {path}")
        path.write_text(page, encoding="utf-8")
    ET.indent(sitemap)
    ET.ElementTree(sitemap).write(root.parent / "sitemap.xml", encoding="utf-8", xml_declaration=True)
    (root.parent / "robots.txt").write_text(f"User-agent: *\nAllow: /\nSitemap: {HOME}sitemap.xml\n", encoding="utf-8")


if __name__ == "__main__":
    build(Path(sys.argv[1]))
