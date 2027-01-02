# Docs site

The source for cascabel.dev. The front page is plain HTML, CSS and JavaScript in `home/`.
The docs at `/docs/` are an mdBook over the pages in `../docs/`.

```sh
MDBOOK=/path/to/mdbook ./site/build.sh     # writes site/build/html
```

Repository links use the Cascabel commit at `HEAD`. The quickstart keeps
its v0.2.2 links. For a source archive without Git metadata, set
`CASCABEL_COMMIT` to the full commit ID of the archive.

Before publishing, build from a clean checkout and confirm that the commit
is public in the repository named by `REPO_URL` (default `https://github.com/jsl/cascabel`).

- `pages/SUMMARY.md` sets the navigation, and `pages/index.md` is the docs overview.
- `search_metadata.py` adds a unique description and canonical URL for each public chapter and generates robots.txt and sitemap.xml. Add a description when adding a chapter.
- `stage.py` lists the published pages in `PAGES`. To publish a new doc, add it there
  and to `SUMMARY.md`. Links to other repository files become GitHub URLs.
- `docs/reports/`, `HANDOFF.md` and the crate design notes are not published.
- `home.py` adds the front page, gives its CSS and JavaScript hashed names, and copies each
  docs page as Markdown beside its HTML (`/docs/api.md`) for agents.
- For a release, update the version, the prompt and the proof counts in `home/index.html`, and the
  counts, groups and compiler messages in `home/home.js`. Rebuild each mistake in `examples/hello`
  to get the messages.
- `pages/llms.txt` is served at `/llms.txt` for agents. It links to the Markdown copies. Keep it in step with `SUMMARY.md`.
- `deploy.sh` builds and uploads to S3 (and invalidates CloudFront when
  `CLOUDFRONT_DISTRIBUTION_ID` is set) when run manually.
