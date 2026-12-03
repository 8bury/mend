#!/usr/bin/env bash
# Installs the package from target/dist as root on a clean system and smoke tests it.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

kind=${1:?Usage: bash scripts/install-test.sh arch|deb}
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)

case "$kind" in
  arch)
    pacman -U --noconfirm target/dist/mend-*.pkg.tar.zst
    ;;
  deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends -o Acquire::Retries=5 ./target/dist/mend_*_amd64.deb
    ;;
  *) echo "Unknown format: $kind" >&2; exit 1 ;;
esac

test "$(mend --version)" = "mend $version"
mend --help > /dev/null
test -x /usr/bin/mend-app
test -f /usr/share/applications/app.mend.desktop
test -f /usr/share/icons/hicolor/scalable/apps/app.mend.svg
test -f /usr/share/icons/hicolor/512x512/apps/app.mend.png
if ldd /usr/bin/mend-app /usr/bin/mend | grep "not found"; then
  echo "Unresolved shared libraries" >&2
  exit 1
fi
