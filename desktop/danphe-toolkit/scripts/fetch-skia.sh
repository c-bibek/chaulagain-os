#!/usr/bin/env bash
# Fetches the pinned Skia revision into third_party/skia, and the GN binary
# its build uses. FreeType, HarfBuzz, ICU and the image codecs come from the
# system, so none of Skia's own third-party checkouts are needed.
set -Eeuo pipefail

SKIA_URL=https://skia.googlesource.com/skia
SKIA_BRANCH=chrome/m156
SKIA_REVISION=ea1e651d7a105f5ca327dfd65d28957957279e2e
# bin/fetch-gn downloads GN by a tag that can be moved; these are the SHA-256
# of the binaries that tag named when it was pinned (gn/gn, git_revision
# b2afae122eeb6ce09c52d63f67dc53fc517dbdc8, registered 2024-06-11).
declare -A GN_SHA256=(
  [x86_64]=8fa12442a4d0fc4d754e89ec732aa015cdaf8d4bcbbedf68468c652531ea482c
  [aarch64]=7a7931ee5d782b3e68f4388bc097eef7b51aed6320cdea23c2ca6b807d76854c
)

mkdir -p "$(dirname "$0")/../third_party"
cd "$(dirname "$0")/../third_party"

if [[ ! -d skia/.git ]]; then
  git clone --quiet --filter=blob:none --no-checkout --depth 1 --branch "$SKIA_BRANCH" "$SKIA_URL" skia
fi
cd skia
if [[ "$(git rev-parse --verify --quiet HEAD)" != "$SKIA_REVISION" ]]; then
  git fetch --quiet --filter=blob:none --depth 1 origin "$SKIA_REVISION"
fi
git sparse-checkout set --cone bin build_overrides experimental/ffmpeg gn include modules src \
    third_party
# Forced, so a tracked file changed since (in a restored cache, say) goes back
# to the pinned revision.
git checkout --quiet --force --detach "$SKIA_REVISION"

[[ -x bin/gn ]] || python3 bin/fetch-gn
gn_sha256="${GN_SHA256[$(uname -m)]:-}"
[[ -n "$gn_sha256" ]] || { echo "Error: no GN checksum pinned for $(uname -m)" >&2; exit 1; }
[[ -e bin/gn ]] || { echo "Error: fetch-gn left no bin/gn" >&2; exit 1; }
# fetch-gn also leaves a copy in third_party/gn.
for gn in bin/gn third_party/gn/gn; do
  [[ -e "$gn" ]] || continue
  if ! echo "$gn_sha256  $gn" | sha256sum --check --quiet --strict; then
    rm -f bin/gn third_party/gn/gn
    echo "Error: $gn is not the pinned GN; removed it" >&2
    exit 1
  fi
done
