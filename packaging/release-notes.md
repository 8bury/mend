## Downloads and installation

Mend lives in the tray (Windows, Linux) or the menu bar (macOS). Select text in any app, press the
shortcut, review the popup and press Enter: the fix replaces the selection. The `mend` command line
tool ships in every package.

### Windows (x86_64)

- **Installer:** run `@WIN_SETUP@`. It installs into your user folder, no administrator needed, and
  uninstalls from Settings.
- **Portable:** extract `@WIN_ZIP@` and run `mend-app.exe`.

> The executable is not signed yet. If **Windows SmartScreen** shows a warning, click **More info ->
> Run anyway**.

### macOS (Apple Silicon and Intel)

- **Apple Silicon (M1/M2/M3/M4):** download `@MAC_ARM64@`.
- **Intel (x86_64):** download `@MAC_X86_64@`.

Open the `.dmg` and drag **Mend.app** to **Applications**. Requires macOS 15 or newer.

> The app is not signed or notarized yet. If **Gatekeeper** blocks the first launch, run:
>
> ```sh
> xattr -cr /Applications/Mend.app
> ```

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
sha256sum --ignore-missing -c SHA256SUMS
```

Packages built by GitHub Actions (Arch Linux, Ubuntu 24.04, Windows x86_64 and macOS Apple
Silicon/Intel).

## Changes
