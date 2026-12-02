#!/usr/bin/env bash
# Build and install-test environment used locally and by GitHub Actions.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

kind=${1:?Usage: bash scripts/release-container.sh arch|deb}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-$(nproc)}
export CARGO_NET_RETRY=${CARGO_NET_RETRY:-10}
export RUSTUP_MAX_RETRIES=${RUSTUP_MAX_RETRIES:-10}
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/release-$kind}"
export CARGO_HOME="${CARGO_HOME:-$PWD/target/cargo-$kind}"
export RUSTUP_HOME="${RUSTUP_HOME:-$PWD/target/rustup-$kind}"
export PATH="$CARGO_HOME/bin:$PATH"
skip_checks=${SKIP_CHECKS:-0}
mkdir -p target

retry() {
  local attempt=1
  local max=3
  while true; do
    if "$@"; then
      return 0
    fi
    if [[ "$attempt" -ge "$max" ]]; then
      return 1
    fi
    attempt=$((attempt + 1))
    sleep $((attempt * 5))
  done
}

case "$kind" in
  arch)
    retry pacman -Syu --noconfirm --needed rustup git zstd pkgconf wayland libxkbcommon libxkbcommon-x11 mesa libxcb
    if [[ "$skip_checks" == 1 ]]; then
      retry rustup toolchain install 1.98.0 --profile minimal
    else
      retry rustup toolchain install 1.98.0 --profile minimal --component rustfmt --component clippy
    fi
    rustup default 1.98.0
    ;;
  deb)
    export DEBIAN_FRONTEND=noninteractive
    retry apt-get update
    retry apt-get install -y --no-install-recommends -o Acquire::Retries=5 build-essential curl ca-certificates git pkg-config zstd libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 libgl1-mesa-dev
    if [[ ! -x "$CARGO_HOME/bin/rustup" ]]; then
      curl --proto '=https' --tlsv1.2 -fsSL --retry 5 --retry-all-errors --max-time 120 https://sh.rustup.rs -o target/rustup-init.sh
      bash target/rustup-init.sh -y --profile minimal --default-toolchain 1.98.0
    fi
    retry rustup toolchain install 1.98.0 --profile minimal
    rustup default 1.98.0
    if [[ "$skip_checks" != 1 ]]; then
      retry rustup component add rustfmt clippy
    fi
    ;;
  *) echo "Unknown format: $kind" >&2; exit 1 ;;
esac

if [[ "$skip_checks" != 1 ]]; then
  bash scripts/check.sh
fi

cargo build --release --locked -p mend-app -p mend-cli
"$CARGO_TARGET_DIR/release/mend" --version
if [[ "$kind" == arch ]]; then
  # makepkg refuses to run as root; the builder only gets the packaging directories.
  id release-builder &>/dev/null || useradd --system --create-home release-builder
  mkdir -p target/packaging/arch target/dist
  chown -R release-builder target/packaging/arch target/dist
  runuser -u release-builder -- env CARGO_TARGET_DIR="$CARGO_TARGET_DIR" bash scripts/package.sh arch
  pacman -U --noconfirm target/dist/mend-*.pkg.tar.zst
else
  bash scripts/package.sh deb
  apt-get install -y ./target/dist/mend_*_amd64.deb
fi

mend --version
mend --help > /dev/null
test -x /usr/bin/mend-app
ldd /usr/bin/mend-app
if ldd /usr/bin/mend-app | grep -q "not found"; then
  echo "mend-app has unresolved shared libraries" >&2
  exit 1
fi
