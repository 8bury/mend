#!/usr/bin/env bash
# Packages the binaries of: cargo build --release --locked -p mend-app -p mend-cli --bin mend-app --bin mend
# The .deb needs dpkg-deb (Debian or Ubuntu); the Arch package needs makepkg, and when run as root it
# re-runs itself as an unprivileged user, since makepkg refuses root.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

kind=${1:?Usage: bash scripts/package.sh arch|deb}
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
test -n "$version"
arch_version="${version//-/}"
deb_version="${version//-/\~}"
target_dir="${CARGO_TARGET_DIR:-target}"
app="$target_dir/release/mend-app"
cli="$target_dir/release/mend"
output="$PWD/target/dist"
work="$PWD/target/packaging/$kind"
test -x "$app"
test -x "$cli"
test "$("$cli" --version)" = "mend $version"

license=()
if [[ -f LICENSE ]]; then license=(LICENSE); fi

case "$kind" in
  arch)
    test "$(uname -m)" = x86_64
    test "$arch_version" = "$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD)"
    if [[ "$EUID" -eq 0 ]]; then
      id release-builder &>/dev/null || useradd --system --create-home release-builder
      rm -rf "$work"
      mkdir -p "$work" "$output"
      chown release-builder "$work" "$output"
      exec runuser -u release-builder -- env CARGO_TARGET_DIR="$target_dir" bash "$PWD/scripts/package.sh" arch
    fi
    mkdir -p "$work" "$output"
    find "$work" -mindepth 1 -delete
    install -m755 "$app" "$work/mend-app"
    install -m755 "$cli" "$work/mend"
    install -m644 packaging/linux/app.mend.desktop "$work/app.mend.desktop"
    install -m644 packaging/icons/app.mend.svg "$work/app.mend.svg"
    install -m644 packaging/icons/app.mend.png "$work/app.mend.png"
    install -m644 packaging/arch/PKGBUILD "$work/PKGBUILD"
    if ((${#license[@]})); then install -m644 "${license[@]}" "$work/"; fi
    cp /etc/makepkg.conf "$work/makepkg.conf"
    echo 'COMPRESSZST=(zstd -c -T0 -10 -)' >> "$work/makepkg.conf"
    (cd "$work" && PKGDEST="$output" PKGEXT=.pkg.tar.zst makepkg --config "$work/makepkg.conf" --force --nodeps)
    ;;
  deb)
    test "$(dpkg --print-architecture)" = amd64
    mkdir -p "$output" "$work"
    root="$work/mend_${deb_version}_amd64"
    rm -rf "$root"
    mkdir -p "$root/DEBIAN"
    install -Dm755 "$app" "$root/usr/bin/mend-app"
    install -Dm755 "$cli" "$root/usr/bin/mend"
    install -Dm644 packaging/linux/app.mend.desktop \
      "$root/usr/share/applications/app.mend.desktop"
    install -Dm644 packaging/icons/app.mend.svg \
      "$root/usr/share/icons/hicolor/scalable/apps/app.mend.svg"
    install -Dm644 packaging/icons/app.mend.png \
      "$root/usr/share/icons/hicolor/512x512/apps/app.mend.png"
    if ((${#license[@]})); then
      install -Dm644 LICENSE "$root/usr/share/doc/mend/copyright"
    fi
    size=$(du -sk "$root/usr" | cut -f1)
    cat > "$root/DEBIAN/control" <<EOF
Package: mend
Version: $deb_version
Section: utils
Priority: optional
Architecture: amd64
Maintainer: 8bury <8bury@users.noreply.github.com>
Installed-Size: $size
Depends: libc6 (>= 2.39), libstdc++6, libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libgl1, libegl1, libx11-6, libxcb1, libxcursor1, libxi6, libxrandr2
Homepage: https://github.com/8bury/mend
Description: Local English spelling and grammar checking
 Select text in any app, press the shortcut, review the fixed text and paste it
 back. Checking runs on your machine with Harper, plus an optional local model.
EOF
    dpkg-deb -Zzstd -z9 --root-owner-group --build "$root" "$output/mend_${deb_version}_amd64.deb"
    ;;
  *) echo "Unknown format: $kind" >&2; exit 1 ;;
esac
