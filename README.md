<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mend-dark.gif">
    <img src="docs/assets/mend-light.gif" alt="mend fixing the typo &quot;mnd&quot; into &quot;mend&quot;" width="800">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/8bury/mend/releases/latest"><img src="https://img.shields.io/github/v/release/8bury/mend?label=release&color=blue" alt="release"></a>
  <a href="https://github.com/8bury/mend/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/8bury/mend/ci.yml?branch=main&label=CI&logo=github" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/8bury/mend?label=license&color=blue" alt="license"></a>
</p>

mend is a local-only english spelling and grammar checker for all platforms.

this project was born of my own needs:

 - english is not my first language
 - sometimes i want to speak english on the internet (X, linkedin, etc...)
 - i don't want to make grammar mistakes
 - i want to learn more and improve my english
 - i don't want to lose my personality or talk like an AI just like everyone else

that's why i built mend.

select text, press a shortcut and voila!! grammar errors caught, people will understand you, you will learn!

the text **never** leaves your machine.

this project is possible because of:

- [Hex](https://github.com/anomalyco/hex) (the biggest inspiration for this project)
- [Harper](https://github.com/Automattic/harper) (amazing project, go check it out!)

also, you can choose to use an optional grammar model, which can be quite useful as the harper rules don't catch every mistake. 

the models are downloaded from huggingface and are completely optional.

## install

download the package for your platform from
[releases](https://github.com/8bury/mend/releases/latest); linux and windows instructions are in the
release notes.

currently, only tested on arch linux. macOS on apple silicon builds and ships too, arm64 only, the
release notes say why.

### macOS (apple silicon)

1. open the `.dmg` and drag **Mend.app** to **Applications**. needs macOS 15 or newer.
2. mend is signed but not notarized (that needs a paid apple developer account), so macOS blocks the
   first launch. that is expected, your download is fine. open mend once, let macOS refuse it, then
   click **Open Anyway** in **System Settings > Privacy & Security**. control-click > open does not
   get you past gatekeeper on macOS 15 and later. or skip the dialog:

   ```sh
   xattr -dr com.apple.quarantine /Applications/Mend.app
   ```

3. grant **Accessibility** in **System Settings > Privacy & Security > Accessibility**. mend needs it
   to read and replace your selection, and only you can grant it. on macOS 27.3 and later, grant
   **System & App Protection Override** in the same pane too, then restart mend.

the signing certificate is the same in every release, so you grant accessibility once, not after
every update.

the `mend` command line tool ships inside the bundle and is not on your `PATH`:

```sh
sudo mkdir -p /usr/local/bin
sudo ln -sf /Applications/Mend.app/Contents/MacOS/mend /usr/local/bin/mend
```

contributions are welcome :)
