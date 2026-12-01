#!/usr/bin/env bash
# Copies one suite of the published APT repository into DIRECTORY and checks
# all of it against the suite's signed InRelease:
#   - the signature, made with KEY;
#   - the suite's name, and a signature made within the last 30 days, so an
#     old copy served again is not signed afresh;
#   - every index, against the checksums InRelease lists;
#   - every package, against the checksums its index lists.
# Anything that does not match stops it. What it leaves is what was signed
# before, and nothing else, ready for debian/publish.sh --release-only.
#
#   web/mirror.sh URL KEY SUITE DIRECTORY
#   web/mirror.sh https://c-bibek.github.io/chaulagain-os/debian \
#       iso/config/archives/danphe.key trixie-nightly site/debian
set -Eeuo pipefail

if (( $# != 4 )); then
  echo "Usage: web/mirror.sh URL KEY SUITE DIRECTORY" >&2
  exit 1
fi
URL="${1%/}"
KEY="$2"
SUITE="$3"
MAX_AGE_DAYS=30

mkdir -p "$4"
ROOT="$(cd "$4" && pwd)"
dists="dists/$SUITE"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fail() {
  echo "Error: $*" >&2
  exit 1
}

# PATH, relative to URL, into FILE.
fetch() {
  mkdir -p "$(dirname "$2")"
  curl --fail --silent --show-error --proto '=https,file' --tlsv1.2 -o "$2" "$URL/$1"
}

# FILE has SIZE bytes and the SHA-256 SUM.
check() {
  [[ "$(stat -c %s "$1")" == "$2" ]] || fail "$1 is not $2 bytes"
  echo "$3  $1" | sha256sum --check --quiet --strict || fail "$1 does not match its checksum"
}

# Only plain paths inside the repository: no "..", no absolute paths.
safe_path() {
  [[ "$1" =~ ^[A-Za-z0-9][A-Za-z0-9._+~/-]*$ && "$1" != *..* ]] || fail "unexpected path $1"
}

# The signature, by KEY only.
fetch "$dists/InRelease" "$work/InRelease"
gpg --dearmor < "$KEY" > "$work/key.gpg"
gpgv --quiet --keyring "$work/key.gpg" --output "$work/Release" "$work/InRelease" \
  || fail "$URL/$dists/InRelease is not signed by $KEY"

field() {
  sed -n "s/^$1: //p" "$work/Release" | head -n 1
}
[[ "$(field Suite)" == "$SUITE" && "$(field Codename)" == "$SUITE" ]] \
  || fail "InRelease is for suite $(field Suite), not $SUITE"
signed="$(date -u -d "$(field Date)" +%s)" || fail "InRelease has no date"
now="$(date -u +%s)"
(( signed <= now + 600 )) || fail "InRelease is dated in the future: $(field Date)"
(( now - signed <= MAX_AGE_DAYS * 86400 )) \
  || fail "InRelease was signed $(( (now - signed) / 86400 )) days ago; build afresh instead"

# The indexes InRelease lists, with their checksums.
rm -rf "${ROOT:?}/$dists" "${ROOT:?}/pool/$SUITE"
indexes=0
while read -r sum size path; do
  safe_path "$path"
  fetch "$dists/$path" "$ROOT/$dists/$path"
  check "$ROOT/$dists/$path" "$size" "$sum"
  indexes=$((indexes + 1))
done < <(awk '/^SHA256:/ { listed = 1; next } /^[^ ]/ { listed = 0 } listed { print $1, $2, $3 }' "$work/Release")
(( indexes > 0 )) || fail "InRelease lists no indexes"

# The packages each index lists, with theirs.
packages=0
shopt -s nullglob
for index in "$ROOT/$dists"/main/binary-*/Packages; do
  while read -r path size sum; do
    safe_path "$path"
    [[ "$path" == "pool/$SUITE/"*.deb ]] || fail "unexpected package path $path"
    fetch "$path" "$ROOT/$path"
    check "$ROOT/$path" "$size" "$sum"
    packages=$((packages + 1))
  done < <(awk '
    /^Filename: / { file = $2 }
    /^Size: / { size = $2 }
    /^SHA256: / { sum = $2 }
    /^$/ { if (file != "") print file, size, sum; file = size = sum = "" }
    END { if (file != "") print file, size, sum }' "$index")
done
(( packages > 0 )) || fail "the indexes list no packages"

echo "==> $SUITE: $indexes indexes and $packages packages match the InRelease of $(field Date)"
