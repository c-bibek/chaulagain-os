#!/usr/bin/env bash
# Installs a Rust program's translations, for its package build:
#
#   install-translations.sh <domain> <program folder> <destination root> [desktop file...]
#
# Each po/<language>.po becomes
# <destination root>/usr/share/locale/<language>/LC_MESSAGES/<domain>.mo, and
# each desktop file goes to <destination root>/usr/share/applications with the
# translations of its Name, Comment and Keywords merged in, as the C++
# programs' builds do.
set -Eeuo pipefail

DOMAIN="${1:?the gettext domain}"
PROGRAM="${2:?the folder of the program}"
ROOT="${3:?the destination root}"
shift 3

shopt -s nullglob
po_files=("$PROGRAM"/po/*.po)
languages=()
for po in "${po_files[@]}"; do
  language="$(basename "$po" .po)"
  languages+=("$language")
  install -d "$ROOT/usr/share/locale/$language/LC_MESSAGES"
  msgfmt --check -o "$ROOT/usr/share/locale/$language/LC_MESSAGES/$DOMAIN.mo" "$po"
done

install -d "$ROOT/usr/share/applications"
# msgfmt --desktop reads the languages from a LINGUAS file beside the catalogs.
desktop_po="$(mktemp -d)"
cp "${po_files[@]}" "$desktop_po"/ 2>/dev/null || true
printf '%s\n' "${languages[@]}" > "$desktop_po/LINGUAS"
for desktop in "$@"; do
  if (( ${#po_files[@]} )); then
    msgfmt --desktop --template="$desktop" -d "$desktop_po" -o "$ROOT/usr/share/applications/$(basename "$desktop")"
  else
    install -m 644 "$desktop" "$ROOT/usr/share/applications/"
  fi
done
find "$desktop_po" -type f -delete
rmdir "$desktop_po"
