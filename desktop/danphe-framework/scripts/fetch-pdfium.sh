#!/usr/bin/env bash
# Fetches the pinned PDFium revision into third_party/pdfium, with only the
# folders the library is built from, and the few files of Chromium's build
# and of dragonbox and fast_float it includes into third_party/pdfium-deps.
# FreeType, lcms2, libjpeg, zlib, ICU, OpenJPEG and Abseil come from the
# system.
set -Eeuo pipefail

PDFIUM_URL=https://pdfium.googlesource.com/pdfium
PDFIUM_BRANCH=chromium/8158
PDFIUM_REVISION=99da130a26ad610843d041a509efd8ea68cc05b7
# The revisions PDFium's DEPS names at PDFIUM_REVISION.
CHROMIUM_GIT=https://chromium.googlesource.com
BUILD_REVISION=0c62137b8623a3fab2c6aa5d7c94f719b3aa31f6
DRAGONBOX_REVISION=beeeef91cf6fef89a4d4ba5e95d47ca64ccb3a44
FAST_FLOAT_REVISION=42f254836ee416ffcf2f4e6576260003ac33d48c
# The SHA-256 of every file the gitiles downloads below leave: curl, unlike
# git, checks nothing against the revision it asked for. dragonbox and
# fast_float match their projects' own repositories at these revisions.
DEPS_SHA256='
c6e3501edea0833a2ef1b50f5cd27e151d58198af0523fa4d91ebd62a1be2039  build/build_config.h
40538acaa9b39d0f68e895503752bde340f8ea1cdb67a87bfaee865dba54c5cd  build/buildflag.h
5480d282648ba168b13cd4b78bd928e992ea5a45b4ce17c45c06781025178509  dragonbox/include/dragonbox/dragonbox.h
4f1b5b908f725a755436c0d3fc22a49544c7405ab3cf50e181215f891f8333a9  dragonbox/include/dragonbox/dragonbox_to_chars.h
d3f3607d4e7aa0279322a4a847f8d5f937634b8938daa4c0f785d69981a91120  fast_float/include/fast_float/ascii_number.h
ba39c5d8d8c8fe9ca8d7300aea8392a4367fd60689a9b8e3268aadceca729e53  fast_float/include/fast_float/bigint.h
2dd2dc5f98a8f1a78813e62d47e82a19ebe42af726356723d60f6eb387c6dd38  fast_float/include/fast_float/constexpr_feature_detect.h
5f4d50ddfac62add34b6682fc0cded2af3e875716aeaa3c9bfdee0a87d9e797c  fast_float/include/fast_float/decimal_to_binary.h
69fb10f59005eabf0d44a5caf4733fd97a3838a8ac7090c4dc6e3e9e61a31ac3  fast_float/include/fast_float/digit_comparison.h
fec4c0dc177fb3986a9007824c81fb93338ef83a6dba23325d430174a8686ce1  fast_float/include/fast_float/fast_float.h
c18e0a0a2513215730557cc1dd53541cacd72855ddc0287934e78b364f989edb  fast_float/include/fast_float/fast_table.h
63c9b24f189b98389e2f2b422419e0b037369e9d830fca3558af3980f6f34657  fast_float/include/fast_float/float_common.h
f7435c8f2fafd6ef024869f862eca442963d7bb4fde468b38d46303eddf5a74c  fast_float/include/fast_float/parse_number.h
'

mkdir -p "$(dirname "$0")/../third_party"
cd "$(dirname "$0")/../third_party"

if [[ ! -d pdfium/.git ]]; then
  git clone --quiet --filter=blob:none --no-checkout --depth 1 --branch "$PDFIUM_BRANCH" "$PDFIUM_URL" pdfium
fi
(
  cd pdfium
  if [[ "$(git rev-parse --verify --quiet HEAD)" != "$PDFIUM_REVISION" ]]; then
    git fetch --quiet --filter=blob:none --depth 1 origin "$PDFIUM_REVISION"
  fi
  git sparse-checkout set --cone constants core fpdfsdk fxjs public \
      third_party/agg23 third_party/bigint third_party/freetype
  git checkout --quiet --force --detach "$PDFIUM_REVISION"
)

# A file of a gitiles repository at a revision, one file at a time: gitiles
# can fail to pack a folder (dragonbox's include/ archive answers 503 every
# time), while its single files keep working. A busy server gets retried.
fetch_file() {
  mkdir -p "$(dirname "$3")"
  curl --fail --silent --show-error --retry 4 --retry-all-errors --retry-delay 10 \
    --output "$3.base64" "$CHROMIUM_GIT/$1/+/$2/$4?format=TEXT"
  base64 -d "$3.base64" > "$3"
  rm "$3.base64"
}

# The repository, revision and path each pinned file is fetched from.
source_of() {
  case "$1" in
    build/*) echo "chromium/src/build $BUILD_REVISION ${1#build/}" ;;
    dragonbox/*) echo "external/github.com/jk-jeon/dragonbox $DRAGONBOX_REVISION ${1#dragonbox/}" ;;
    fast_float/*) echo "external/github.com/fastfloat/fast_float $FAST_FLOAT_REVISION ${1#fast_float/}" ;;
    *) echo "Error: no source for $1" >&2; return 1 ;;
  esac
}

# Exactly the files DEPS_SHA256 lists, each with its checksum.
verify_deps() {
  local expected actual
  expected="$(sed -n 's/^[0-9a-f]\{64\}  //p' <<< "$DEPS_SHA256" | LC_ALL=C sort)"
  actual="$(cd "$deps" && find . ! -type d ! -name .revision | sed 's|^\./||' | LC_ALL=C sort)"
  if [[ "$expected" != "$actual" ]]; then
    echo "Error: $deps does not hold exactly the pinned files" >&2
    return 1
  fi
  (cd "$deps" && sed '/^$/d' <<< "$DEPS_SHA256" | sha256sum --check --quiet --strict)
}

deps=pdfium-deps
stamp="$deps/.revision"
if [[ "$(cat "$stamp" 2>/dev/null)" != "$PDFIUM_REVISION" ]]; then
  rm -rf "$deps"
  for file in $(sed -n 's/^[0-9a-f]\{64\}  //p' <<< "$DEPS_SHA256"); do
    from="$(source_of "$file")"
    read -r repository revision path <<< "$from"
    fetch_file "$repository" "$revision" "$deps/$file" "$path"
  done
  if ! verify_deps; then
    rm -rf "$deps"
    exit 1
  fi
  echo "$PDFIUM_REVISION" > "$stamp"
fi
