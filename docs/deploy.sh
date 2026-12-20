#!/usr/bin/env bash
#
# Build and publish the portal at docs.murmur.nexus/ and the Murmur docs under
# docs.murmur.nexus/murmur/. The other projects under the domain deploy from
# their own repositories.
#
# Usage:
#   docs/deploy.sh
#
# Requires AWS credentials with write access to the murmur-storage bucket
# and CloudFront invalidation rights on the docs distribution. In CI these
# come from the github-actions-docs-deploy role via OIDC; locally they come
# from your ambient AWS profile.
#
# Target overrides (all optional, useful for staging):
#   DOCS_BUCKET, DOCS_PREFIX, DOCS_DISTRIBUTION

set -euo pipefail

BUCKET="${DOCS_BUCKET:-murmur-storage}"
PREFIX="${DOCS_PREFIX:-docs}"
DISTRIBUTION="${DOCS_DISTRIBUTION:-E3SVCJVONCNVPZ}"

cd "$(dirname "$0")"

echo "==> Building site"
mkdocs build --clean --strict

echo "==> Generating agent artifacts"
# Markdown twins, llms-full.txt, search index, WebMCP bundle, agent-readability
# manifest, sitemap and robots. Writes into site/, so the sync below picks them
# up with everything else. Not --omit=dev: esbuild bundles the WebMCP client.
npm ci --silent
node scripts/agent-artifacts.mjs

echo "==> Building the portal"
mkdocs build --clean --strict -f home/mkdocs.yml
node scripts/assemble-root.mjs

echo "==> Syncing to s3://${BUCKET}/${PREFIX}/murmur"
aws s3 sync site/ "s3://${BUCKET}/${PREFIX}/murmur" \
    --delete \
    --exclude ".DS_Store" \
    --exclude "*/.DS_Store"

# The root once held the Murmur docs. Those pages stay until the edge function
# redirects their addresses, so that no address is ever missing.
# The exclusions keep --delete away from the other projects' folders.
DELETE_ROOT=()
if [[ "$(curl -s -o /dev/null -w '%{http_code}' https://docs.murmur.nexus/reference/cli/)" == 301 ]]; then
    DELETE_ROOT=(--delete)
else
    echo "    old addresses are not redirected yet; keeping the old pages at the root"
    echo "    (publish them with docs/infra/deploy-cloudfront-function.sh)"
fi

echo "==> Syncing the root to s3://${BUCKET}/${PREFIX}"
aws s3 sync home/site/ "s3://${BUCKET}/${PREFIX}" \
    ${DELETE_ROOT[@]+"${DELETE_ROOT[@]}"} \
    --exclude "murmur/*" \
    --exclude "nexus/*" \
    --exclude ".DS_Store" \
    --exclude "*/.DS_Store"

# The api-catalog linkset has no file extension, so the sync above uploads it as
# application/octet-stream. Agents that discover it via the homepage
# `Link: rel="api-catalog"` header expect JSON.
for target in "${PREFIX}" "${PREFIX}/murmur"; do
    aws s3 cp "site/.well-known/api-catalog" "s3://${BUCKET}/${target}/.well-known/api-catalog" \
        --content-type "application/linkset+json" \
        --metadata-directive REPLACE
done

echo "==> Invalidating CloudFront"
INVALIDATION=$(aws cloudfront create-invalidation \
    --distribution-id "$DISTRIBUTION" \
    --paths "/*" \
    --query 'Invalidation.Id' --output text)

echo "==> Done. Invalidation ${INVALIDATION} in flight."
echo "    https://docs.murmur.nexus"
