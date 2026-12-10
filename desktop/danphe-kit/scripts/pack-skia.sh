#!/usr/bin/env bash
# Packs the Skia libraries and bindings a build of skia-binaries/ made into
# the archive the bindings' build script takes instead of building Skia:
#
#   scripts/pack-skia.sh <cargo target dir> <output dir>
#
# The archive goes to <output dir>/<bindings version>/skia-binaries-<key>.tar.gz,
# named as the bindings look for it: <key> is the bindings' repository
# revision (its first 20 hex digits), the target and the features. Programs
# point SKIA_BINARIES_URL at it (see rust.mk).
set -Eeuo pipefail

TARGET_DIR="${1:?the cargo target directory}"
OUTPUT="${2:?the output directory}"
VERSION=0.153.3
# Sorted as the bindings sort them; gl brings ganesh.
FEATURES=egl-ganesh-gl-jpegd-jpege-svg-textlayout-wayland

shopt -s nullglob
outs=("$TARGET_DIR"/release/build/skia-bindings-*/out/skia)
(( ${#outs[@]} == 1 )) || { echo "Error: expected one Skia build in $TARGET_DIR, found ${#outs[@]}" >&2; exit 1; }
out="${outs[0]}"

cargo_home="${CARGO_HOME:-$HOME/.cargo}"
vcs=("$cargo_home"/registry/src/*/skia-bindings-"$VERSION"/.cargo_vcs_info.json)
(( ${#vcs[@]} >= 1 )) || { echo "Error: skia-bindings $VERSION is not in $cargo_home" >&2; exit 1; }
revision="$(sed -n 's/.*"sha1": *"\([0-9a-f]*\)".*/\1/p' "${vcs[0]}")"
[[ ${#revision} -eq 40 ]] || { echo "Error: no revision in ${vcs[0]}" >&2; exit 1; }
target="$(rustc -vV | sed -n 's/^host: //p')"
key="${revision:0:20}-$target-$FEATURES"

staging="$OUTPUT/staging"
mkdir -p "$staging/skia-binaries" "$OUTPUT/$VERSION"
cp "$out"/*.a "$out/bindings.rs" "$out/skia-defines.txt" "$staging/skia-binaries/"
echo "$VERSION" > "$staging/skia-binaries/tag.txt"
# Also the mark that a program's build took the prebuilt files (rust.mk).
echo "$key" > "$staging/skia-binaries/key.txt"
tar -C "$staging" --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 \
    -czf "$OUTPUT/$VERSION/skia-binaries-$key.tar.gz" skia-binaries
# Only the files copied above.
find "$staging" -type f -delete
find "$staging" -depth -type d -empty -delete
echo "$OUTPUT/$VERSION/skia-binaries-$key.tar.gz"
