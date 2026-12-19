# File uploads

`files/` handles uploads from the request body to the download response. The details for
agents are in `files/USAGE.md` and what is proved is in `files/PROOF-STATUS.md`. This page
gives the design.

## The path of an upload

1. **Declare.** Each upload field gets an `UploadDecl`. It says the field name, a maximum
   size, the kinds it accepts (from a closed enum: PNG, JPEG, GIF, WebP, PDF, ZIP, UTF-8
   text), and whether it is tenant-private or public. `Uploads::new` checks the set, and
   `limits()` gives the body cap the server should enforce.
2. **Parse.** `receive(&uploads, content_type, body)` takes the boundary from the
   Content-Type and splits the body. The parser is proved:
   - no part's content contains the delimiter;
   - every span is in bounds;
   - the part count and the header size are within the limits.

   Each part's filename is reduced to a safe display name.
3. **Sniff.** The kind is read from the magic bytes. The client's Content-Type and file
   extension are never used. A GIF with script after its header is still a GIF, and it
   is served as an image with `nosniff`.
4. **Store.** The content's SHA-256 (from `cascabel_authz`) names the blob. The path
   builder takes only a `Digest`, and it is proved to return `root/aa/bb/<64 hex>` under
   the root. The write is atomic (temp file, fsync, rename, fsync of the directory), and
   identical content is stored once.
5. **Reference.** Each upload gets a row (account, owner, field, digest, kind, size,
   name, public) in a `cascabel_scope::TenantTable`. Reading, listing and deleting a row
   need evidence from `cascabel_authz`. A blob goes when the last row that names it goes.
6. **Serve.** `download_headers` builds the response headers:
   - Content-Type from the sniffed kind;
   - `attachment` unless the kind is an image and inline was asked;
   - `nosniff`;
   - a sandboxing CSP;
   - same-origin CORP;
   - `private, no-store` or `public, immutable`.

## The server seam (not edited here)

The server needs to:

- cap the request body at `uploads.limits().max_total()` before it reads the body;
- hand the raw `Content-Type` header and the raw body bytes to `receive`;
- send all six headers from a `DownloadHeaders`.

Streaming is possible: `next_part(buf, at, boundary, limits, last=false)` returns
`NeedMore` until a part is complete. The server does not offer a streaming body yet.

## Later

- An S3 `BlobStore`. It needs TLS, SigV4 signing and credentials from config.
- Range requests.
- A locking scheme across processes, for apps that share one root and one database
  between several processes.
