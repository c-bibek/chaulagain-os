#!/usr/bin/env bash
# Lays out the packages in out/debian/ as one suite of an APT repository and
# writes its indexes. Each suite keeps its own pool, so a suite can be
# replaced on the server without touching the others. Further output
# directories, from builds on other architectures, add only their
# architecture's binary packages; the sources and the Architecture: all
# packages come from the first:
#
#   debian/publish.sh trixie-nightly repo/          # repo/dists/trixie-nightly
#                                                   # repo/pool/trixie-nightly
#   debian/publish.sh --sign trixie-nightly repo/   # signed with the default
#                                                   # GnuPG secret key
#   debian/publish.sh --binary-only ...             # the .deb packages only
#   debian/publish.sh trixie-nightly repo/ out/amd64 out/arm64
set -Eeuo pipefail

PACKAGING="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$PACKAGING/out/debian"

SIGN=false
BINARY_ONLY=false
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --sign) SIGN=true ;;
    # Only the .deb packages: the sources are in the public repository
    --binary-only) BINARY_ONLY=true ;;
    *) echo "Error: unknown option $1" >&2; exit 1 ;;
  esac
  shift
done

if (( $# < 2 )); then
  echo "Usage: debian/publish.sh [--sign] SUITE DIRECTORY [OUT...]" >&2
  exit 1
fi
SUITE="$1"
mkdir -p "$2"
ROOT="$(cd "$2" && pwd)"
shift 2
OUTS=("${@:-$OUT}")

pool="pool/$SUITE/main"
dists="dists/$SUITE"
rm -rf "${ROOT:?}/pool/$SUITE" "${ROOT:?}/$dists"
mkdir -p "$ROOT/$pool" "$ROOT/$dists/main/source"

shopt -s nullglob
first=true
for out in "${OUTS[@]}"; do
  changes=("$out"/*.changes)
  if (( ${#changes[@]} == 0 )); then
    echo "Error: no packages in $out; run debian/build.sh first" >&2
    exit 1
  fi

  for file in "${changes[@]}"; do
    source="$(sed -n 's/^Source: //p' "$file")"
    mkdir -p "$ROOT/$pool/$source"
    while read -r path; do
      # Debug symbols stay out of the repository.
      [[ "$path" == *-dbgsym_* ]] && continue
      [[ "$BINARY_ONLY" == true && "$path" != *.deb ]] && continue
      if [[ "$first" == false ]] && [[ "$path" != *.deb || "$path" == *_all.deb ]]; then
        continue
      fi
      cp "$path" "$ROOT/$pool/$source/"
    done < <(dcmd --no-changes --no-buildinfo "$file")
  done
  first=false
done

cd "$ROOT"
ARCHITECTURES=()
while read -r architecture; do
  ARCHITECTURES+=("$architecture")
done < <(find "$pool" -name '*.deb' | sed 's/.*_//; s/\.deb$//' | grep -vx all | sort -u)

indexes=()
if [[ "$BINARY_ONLY" == false ]]; then
  indexes+=("$dists/main/source/Sources")
fi
for architecture in "${ARCHITECTURES[@]}"; do
  mkdir -p "$dists/main/binary-$architecture"
  apt-ftparchive --arch "$architecture" packages "$pool" > "$dists/main/binary-$architecture/Packages"
  indexes+=("$dists/main/binary-$architecture/Packages")
done
if [[ "$BINARY_ONLY" == false ]]; then
  apt-ftparchive sources "$pool" > "$dists/main/source/Sources"
else
  rm -rf "$dists/main/source"
fi
# The App Store's catalog: the applications among these packages. It sits
# with the indexes, so the signed Release covers it, and APT on each computer
# downloads it with the package lists.
mkdir -p "$dists/main/store"
python3 "$PACKAGING/debian/store-catalog.py" --screenshots "$PACKAGING/.." "$pool" "$dists/main/store/catalog.json"

for index in "${indexes[@]}"; do
  xz -k -f "$index"
  gzip -k -f -n "$index"
done

apt-ftparchive \
  -o APT::FTPArchive::Release::Origin=Danphe \
  -o APT::FTPArchive::Release::Label=Danphe \
  -o APT::FTPArchive::Release::Suite="$SUITE" \
  -o APT::FTPArchive::Release::Codename="$SUITE" \
  -o APT::FTPArchive::Release::Architectures="${ARCHITECTURES[*]}" \
  -o APT::FTPArchive::Release::Components=main \
  -o APT::FTPArchive::Release::Acquire-By-Hash=no \
  -o APT::FTPArchive::Release::Patterns::=catalog.json \
  release "$dists" > "$ROOT/Release.tmp"
mv "$ROOT/Release.tmp" "$dists/Release"

if [[ "$SIGN" == true ]]; then
  gpg --batch --yes --clearsign -o "$dists/InRelease" "$dists/Release"
  gpg --batch --yes --armor --detach-sign -o "$dists/Release.gpg" "$dists/Release"
  gpg --batch --yes --armor --export -o "$ROOT/danphe.asc"
fi

echo "==> $SUITE (${ARCHITECTURES[*]}): $(find "$pool" -name '*.deb' | wc -l) packages in $ROOT"
