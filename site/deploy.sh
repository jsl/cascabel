#!/usr/bin/env bash
# Build the docs site and upload it to S3 (+ optional CloudFront invalidation)
# Run manually with an explicitly configured destination.
#   S3_BUCKET                   destination S3 bucket name (required)
#   CLOUDFRONT_DISTRIBUTION_ID  distribution to invalidate after sync (optional)
#   EXPECTED_AWS_ACCOUNT_ID     fail if active AWS credentials target another account (optional)
#   AWS_PROFILE                 AWS CLI profile to use (optional)
#   MDBOOK                      mdBook binary path (optional; passed to build.sh)
#   PRUNE_OLD_ASSETS            set to 1 to delete obsolete hashed assets after invalidation (optional)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
: "${S3_BUCKET:?set S3_BUCKET}"
command -v aws >/dev/null 2>&1 || { echo "aws CLI not found on PATH" >&2; exit 1; }

bucket="${S3_BUCKET#s3://}"
bucket="${bucket%/}"

account_id="$(aws sts get-caller-identity --query Account --output text)"
if [[ -n "${EXPECTED_AWS_ACCOUNT_ID:-}" && "$account_id" != "$EXPECTED_AWS_ACCOUNT_ID" ]]; then
  echo "error: active AWS account is $account_id, expected $EXPECTED_AWS_ACCOUNT_ID" >&2
  exit 1
fi
echo "deploying to s3://$bucket (AWS account $account_id)"

"$here/build.sh"
out="$here/build/html"

# 1. Upload allow-listed content-hashed assets WITHOUT --delete so live HTML
#    and open tabs (e.g. lazy-loaded searchindex-*.js) never hit 404 during
#    or right after a deploy.
aws s3 sync "$out" "s3://$bucket" \
  --exclude "*" \
  --include "*.css" \
  --include "*.js" \
  --include "*.woff2" \
  --include "*favicon-*.svg" \
  --cache-control "public, max-age=31536000, immutable"

# 2. Sync unhashed entry files and any other assets with short caching.
aws s3 sync "$out" "s3://$bucket" \
  --delete \
  --exclude "*.css" \
  --exclude "*.js" \
  --exclude "*.woff2" \
  --exclude "*favicon-*.svg" \
  --exclude "llms.txt" \
  --exclude "docs/*.md" \
  --cache-control "public, max-age=300, must-revalidate"

# 3. Upload llms.txt with an explicit UTF-8 charset and short caching.
aws s3 cp "$out/llms.txt" "s3://$bucket/llms.txt" \
  --content-type "text/plain; charset=utf-8" \
  --cache-control "public, max-age=300, must-revalidate"

# 4. The Markdown copies of the docs, for agents.
aws s3 cp "$out/docs" "s3://$bucket/docs" --recursive --exclude "*" --include "*.md" \
  --content-type "text/markdown; charset=utf-8" \
  --cache-control "public, max-age=300, must-revalidate"

if [[ -n "${CLOUDFRONT_DISTRIBUTION_ID:-}" ]]; then
  aws cloudfront create-invalidation \
    --distribution-id "$CLOUDFRONT_DISTRIBUTION_ID" \
    --paths "/*"
else
  echo "warning: CLOUDFRONT_DISTRIBUTION_ID not set; skipping cache invalidation" >&2
fi

if [[ "${PRUNE_OLD_ASSETS:-0}" == "1" ]]; then
  aws s3 sync "$out" "s3://$bucket" \
    --delete \
    --exclude "*" \
    --include "*.css" \
    --include "*.js" \
    --include "*.woff2" \
    --include "*favicon-*.svg" \
    --cache-control "public, max-age=31536000, immutable"
fi
