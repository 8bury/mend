## Downloads and installation

Mend lives in the tray (Windows, Linux) or the menu bar (macOS). Select text in any app, press the
shortcut, review the popup and press Enter: the fix replaces the selection. The `mend` command line
tool ships in every package, on the `PATH` after installing on Linux and Windows, and inside the app
bundle on macOS (see below).

### Windows (x86_64)

- **Installer:** run `@WIN_SETUP@`. It installs into your user folder, no administrator needed, and
  uninstalls from Settings.
- **Portable:** extract `@WIN_ZIP@` and run `mend-app.exe`.

> The executable is not signed yet. If **Windows SmartScreen** shows a warning, click **More info ->
> Run anyway**.

### macOS (Apple Silicon)

Download `@MAC_ARM64@`. Intel Macs are not supported yet: the local model's ONNX Runtime has no
Intel macOS build.

Open the `.dmg` and drag **Mend.app** to **Applications**. Requires macOS 15 or newer.

The app is signed with a self-signed certificate, but it is **not notarized** (notarization needs a
paid Apple Developer account), so Gatekeeper blocks the first launch. The signature still matters:
macOS ties the **Accessibility** grant to the signing certificate, so you grant it once and it
survives updates. An unsigned or ad-hoc build would lose the grant on every release.

To get past Gatekeeper the first time, open Mend once and let macOS refuse it, then go to
**System Settings > Privacy & Security** and click **Open Anyway** next to Mend. Control-click ->
**Open** no longer bypasses Gatekeeper on macOS 15 and later. If you prefer the Terminal, clear the
download flag instead:

```sh
xattr -dr com.apple.quarantine /Applications/Mend.app
```

Then grant **Accessibility** in **System Settings > Privacy & Security > Accessibility**. Mend can
read and replace the selection only with that permission, and no app can grant it for you. Launch
Mend again if the shortcut does nothing after you switch it on.

On macOS 27.3 and later the Accessibility list only covers reading the selection; posting the paste
needs **System & App Protection Override**, in the same **Privacy & Security** pane. Grant that too
and restart Mend.

The `mend` command line tool is inside the bundle at `/Applications/Mend.app/Contents/MacOS/mend`,
which is not on your `PATH`. Link it in to use it as `mend`:

```sh
sudo mkdir -p /usr/local/bin
sudo ln -sf /Applications/Mend.app/Contents/MacOS/mend /usr/local/bin/mend
mend --version
```

Without `sudo`, call the full path or add `alias mend=/Applications/Mend.app/Contents/MacOS/mend`
to `~/.zshrc`.

### Arch Linux (x86_64)

```sh
sudo pacman -U ./@PKG@
```

### Ubuntu 24.04 (x86_64)

```sh
sudo apt install ./@DEB@
```

On Linux, Mend reads the selection through the clipboard. X11 works out of the box; on Wayland the
`wl-clipboard` tools must be installed.

### Integrity check

```sh
# Linux
sha256sum --ignore-missing -c SHA256SUMS
# macOS
shasum -a 256 -c SHA256SUMS --ignore-missing
```

`--ignore-missing` is there because `SHA256SUMS` lists every package and you only downloaded one.

Packages built by GitHub Actions (Arch Linux, Ubuntu 24.04, Windows x86_64 and macOS Apple
Silicon).

## Changes
