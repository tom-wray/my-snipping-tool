# Releasing and distributing

## Releasing

1. Change `version` in `Cargo.toml` (the exe's version info is generated from it).
2. Push to the default branch.

The build workflow sees there's no release for that version yet, builds and tests it, signs it
if SignPath is set up (see [SIGNING.md](SIGNING.md)), and publishes a GitHub release with
`Snip.exe` and `Snip.exe.sha256`. Versions below 1.0 are marked as pre-releases; from 1.0 on
they are normal releases, which is what winget and GitHub's "latest release" link expect.

Snip's built-in updater reads the newest release from this repository, so installed copies
pick up new versions through **Check for updates…**.

## winget

Snip can be published to the Windows Package Manager as a portable app. Templates for the
manifests are in [`packaging/winget`](packaging/winget). For each version:

1. Make sure the release is a normal (not pre-) release.
2. Fill in the version, release URL and SHA-256 (from `Snip.exe.sha256`) in the three files,
   or let Microsoft's tool do it:

   ```
   winget install wingetcreate
   wingetcreate update TomWray.Snip --version <version> --urls https://github.com/tom-wray/my-snipping-tool/releases/download/v<version>/Snip.exe --submit
   ```

   The first submission uses `wingetcreate new <url>` instead, or a pull request to
   [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) with the three files
   under `manifests/t/TomWray/Snip/<version>/`.
3. Microsoft's validation runs automatically on the pull request. Signed builds pass
   SmartScreen and antivirus checks more easily.

When Snip is installed by winget it leaves installing and updating to winget.
