#!/usr/bin/env bash
# Builds Mend.app and the .dmg on macOS, bundling any non-system libraries.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

arch=${1:?Usage: bash scripts/package-macos.sh arm64|x86_64 [target-triple]}
target=${2:-}
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
bundle_version="${version%%-*}"
target_dir="${CARGO_TARGET_DIR:-target}"
if [[ -n "$target" ]]; then
  bin_dir="$target_dir/$target/release"
else
  bin_dir="$target_dir/release"
fi
app_bin="$bin_dir/mend-app"
cli_bin="$bin_dir/mend"

test -x "$app_bin"
test -x "$cli_bin"
test "$("$cli_bin" --version)" = "mend $version"

output="$PWD/target/dist"
work="$PWD/target/packaging/macos-$arch"
app="$work/Mend.app"
dmg_stage="$work/dmg"
dmg_out="$output/mend-${version}-macos-${arch}.dmg"

rm -rf "$work"
mkdir -p "$output" "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources" "$dmg_stage"

install -m755 "$app_bin" "$app/Contents/MacOS/mend-app"
install -m755 "$cli_bin" "$app/Contents/MacOS/mend"
sed "s/@VERSION@/$bundle_version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"

python3 - "$app" "$target_dir" <<'PY'
import os
import shutil
import subprocess
import sys
from collections import deque
from pathlib import Path

app = Path(sys.argv[1])
target_dir = Path(sys.argv[2]).resolve()
executables = sorted((app / "Contents/MacOS").iterdir())
frameworks = app / "Contents/Frameworks"
rpath = "@executable_path/../Frameworks"


def is_system(dep):
    return dep.startswith("/System/") or dep.startswith("/usr/lib/")


def otool_deps(path):
    out = subprocess.check_output(["otool", "-L", str(path)], text=True)
    return [line.strip().split(" (", 1)[0] for line in out.splitlines()[1:] if line.strip()]


def otool_rpaths(path):
    out = subprocess.check_output(["otool", "-l", str(path)], text=True)
    lines = out.splitlines()
    rpaths = []
    for i, line in enumerate(lines):
        if "cmd LC_RPATH" in line:
            for j in range(i + 1, min(i + 6, len(lines))):
                if "path " in lines[j]:
                    rpaths.append(lines[j].strip().split("path ", 1)[1].split(" (", 1)[0])
                    break
    return rpaths


def ensure_rpath(binary):
    if rpath not in otool_rpaths(binary):
        subprocess.check_call(["install_name_tool", "-add_rpath", rpath, str(binary)])


def find_file(name, source, rpaths):
    direct = [source.parent / name, Path("/opt/homebrew/lib") / name, Path("/usr/local/lib") / name]
    direct += [Path(entry.replace("@loader_path", str(source.parent))) / name for entry in rpaths]
    for candidate in direct:
        if candidate.is_file():
            return candidate.resolve()
    for candidate in target_dir.rglob(name):
        if candidate.is_file():
            return candidate.resolve()
    return None


def resolve(dep, source, rpaths):
    if dep.startswith("@"):
        name = Path(dep).name
        return find_file(name, source, rpaths)
    candidate = Path(dep)
    if candidate.is_file():
        return candidate.resolve()
    return find_file(candidate.name, source, rpaths)


copied = {}
queue = deque()


def enqueue(dep, source, rpaths):
    name = Path(dep).name
    if name in copied:
        return
    real = resolve(dep, source, rpaths)
    if real is None:
        raise SystemExit(f"Could not locate dependency {dep} of {source}")
    dst = frameworks / name
    shutil.copy2(real, dst)
    os.chmod(dst, 0o755)
    copied[name] = real
    queue.append((name, real))


for binary in executables:
    ensure_rpath(binary)
    rpaths = otool_rpaths(binary)
    for dep in otool_deps(binary):
        if is_system(dep) or dep.startswith("@executable_path/"):
            continue
        enqueue(dep, binary.resolve(), rpaths)
        subprocess.check_call(
            ["install_name_tool", "-change", dep, f"{rpath}/{Path(dep).name}", str(binary)]
        )

while queue:
    name, real_src = queue.popleft()
    dst = frameworks / name
    subprocess.check_call(["install_name_tool", "-id", f"@loader_path/{name}", str(dst)])
    for dep in otool_deps(dst):
        if is_system(dep) or Path(dep).name == name:
            continue
        if f"@loader_path/{Path(dep).name}" == dep:
            continue
        enqueue(dep, real_src, otool_rpaths(real_src))
        subprocess.check_call(
            ["install_name_tool", "-change", dep, f"@loader_path/{Path(dep).name}", str(dst)]
        )

leaked = []
for binary in [*executables, *sorted(frameworks.glob("*"))]:
    for dep in otool_deps(binary):
        if dep.startswith("/opt/homebrew/") or dep.startswith("/usr/local/"):
            leaked.append(f"{binary.name} -> {dep}")
if leaked:
    raise SystemExit("External libraries left unbundled:\n" + "\n".join(leaked))

print(f"Bundled {len(copied)} libraries into Contents/Frameworks.")
PY

install -m644 packaging/icons/Mend.icns "$app/Contents/Resources/Mend.icns"
if [[ -f LICENSE ]]; then
  install -m644 LICENSE "$app/Contents/Resources/LICENSE"
fi
install -m644 README.md "$app/Contents/Resources/README.md"

# A stable identity keeps the Accessibility grant across updates: macOS ties the
# grant to the signing certificate. Ad-hoc ("-") ties it to the binary's hash,
# so every new build looks like a different app. Local builds stay ad-hoc, but a
# CI build must name the certificate: an unset value there fails instead of
# silently shipping an ad-hoc app. Pass "-" to ask for ad-hoc on purpose.
in_ci=0
if [[ -n "${CI+set}" || -n "${GITHUB_ACTIONS+set}" ]]; then
  in_ci=1
fi
if [[ -z "${MEND_SIGN_IDENTITY:-}" ]]; then
  if [[ "$in_ci" -eq 1 ]]; then
    echo "MEND_SIGN_IDENTITY is unset: refusing to ad-hoc sign a CI build." >&2
    echo "The Accessibility grant is tied to the certificate. Pass the signing identity, or \"-\" to ad-hoc on purpose." >&2
    exit 1
  fi
  sign_id="-"
else
  sign_id="$MEND_SIGN_IDENTITY"
fi
for dylib in "$app"/Contents/Frameworks/*; do
  if [[ -f "$dylib" ]]; then
    codesign --force --sign "$sign_id" "$dylib"
  fi
done
codesign --force --sign "$sign_id" "$app/Contents/MacOS/mend-app"
codesign --force --sign "$sign_id" "$app/Contents/MacOS/mend"
codesign --force --sign "$sign_id" "$app"

codesign --verify --deep --strict "$app"
requirement=$(codesign --display --requirements - "$app" 2>&1)
echo "$requirement"
if [[ "$sign_id" != "-" ]] && grep -q cdhash <<<"$requirement"; then
  echo "The designated requirement is pinned to the binary hash, not the certificate" >&2
  exit 1
fi
test "$("$app/Contents/MacOS/mend" --version)" = "mend $version"

cp -R "$app" "$dmg_stage/"
ln -s /Applications "$dmg_stage/Applications"
delays=(5 10 20 40 0)
for idx in "${!delays[@]}"; do
  for vol in /Volumes/Mend*; do
    if [[ -e "$vol" ]]; then
      hdiutil detach -force "$vol" || true
    fi
  done
  rm -f "$dmg_out"
  if hdiutil create \
    -volname "Mend $version" \
    -srcfolder "$dmg_stage" \
    -ov \
    -format UDZO \
    "$dmg_out"; then
    break
  fi
  delay="${delays[$idx]}"
  if [[ "$delay" -eq 0 ]]; then
    exit 1
  fi
  sleep "$delay"
done
hdiutil verify "$dmg_out"
test -s "$dmg_out"
