#!/usr/bin/env bash
# Build a drag-to-Applications image from an existing, verified LANLink bundle.
# Standalone preview by default; the normal PKG/ZIP release path remains unchanged.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
if [[ "$#" -ne 3 ]]; then
  echo "Usage: $0 /path/LANLink.app 'LANLink VERSION' /path/LANLink.dmg" >&2
  exit 2
fi
[[ -d "$1" && "${1##*/}" == LANLink.app && "$3" == *.dmg && ! -e "$3" && ! -L "$3" ]] || {
  echo "Expected a LANLink.app bundle and a new .dmg output path" >&2; exit 2
}
app="$(cd "$(dirname "$1")" && pwd)/LANLink.app"
output="$(cd "$(dirname "$3")" && pwd)/$(basename "$3")"
tool="${LANLINK_DMGBUILD:-dmgbuild}"
command -v "$tool" >/dev/null || { echo "Install scripts/macos/dmg-requirements.txt, then set LANLINK_DMGBUILD if needed" >&2; exit 2; }
codesign --verify --deep --strict "$app"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/lanlink-dmg.XXXXXX")"
trap 'rm -f "$tmp/background.tiff" "$tmp/installer.dmg"; rmdir "$tmp"' EXIT
tiffutil -cathidpicheck "$root/assets/branding/dmg-background.png" "$root/assets/branding/dmg-background@2x.png" -out "$tmp/background.tiff"
"$tool" -s "$root/scripts/macos/dmg-settings.py" -D "app=$app" -D "background=$tmp/background.tiff" "$2" "$tmp/installer.dmg"
hdiutil verify "$tmp/installer.dmg"
mv -n "$tmp/installer.dmg" "$output"
if [[ -e "$tmp/installer.dmg" ]]; then echo "Output appeared while building; not overwritten" >&2; exit 1; fi
