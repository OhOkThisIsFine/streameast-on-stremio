# Development

For Android phones and Android TV, use the [Android build and device loop](android.md).

## Windows build

For the full local suite, use Windows x64, stable Rust with MSVC and the Windows SDK, Git, PowerShell 7.4 or newer, Stremio Desktop, FFmpeg with libx264 and FFprobe. From the checkout root, run

```powershell
rustup target add aarch64-linux-android
pwsh -File scripts/verify.ps1
```

On Windows ARM64 use native ARM64 Rust and MSVC with `pwsh -File scripts/verify.ps1 -Hosted` after installing the Android check target. This runs the same checks as the ARM64 runner. Setup checks the machine type of both Rust executables and Node so x64 emulation cannot hide a mixed package.

The Windows build stages the worker and launcher reported by Cargo in `target/windows-payload` for path checks and packaging. The first build fetches pinned [Node.js](https://nodejs.org/dist/v26.15.0/) and [Inno Setup](https://www.nuget.org/packages/Tools.InnoSetup/6.7.3) archives into `target/setup-deps` and verifies their SHA-256 hashes. Only the Node executable and its license ship alongside the Rust binaries.

The suite checks the Android ARM64 core library, tests playback with generated media and Stremio’s player, and installs a fixture in a temporary folder with disposable shortcuts. Add `-Android` to build and check the universal APK too.

## Linux and macOS builds

Run `bash scripts/build-unix.sh` at the repository root on the target OS and architecture with stable Rust, curl, tar and shasum installed. Linux needs a C toolchain and dpkg-deb. macOS needs Xcode command line tools. The script builds the standalone Rust server and bundles the matching SHA-256-pinned Node runtime and license. FFmpeg and FFprobe are optional for overlap processing. The Stremio tray integration and live executable handoff remain Windows-specific.

Outputs land in `target/installer`. Linux uses a Debian package with XDG login startup. Mac downloads are ad hoc signed previews without Apple notarization. The native jobs extract or mount the final package and exercise its loopback manifest using the bundled runtime with no system tools on the worker's PATH.

The Mac menu bar app owns the worker through its parent pipe. Quitting closes the pipe. It passes `--prefer-port` with the last working port, initially 7000, to preserve the URL installed in Stremio. Only an address-in-use error triggers an OS-assigned port. The menu uses the worker’s `PORT` reply for both actions. The Mac package test checks fallback and reuse with the mounted worker.

## Release

Desktop installers use `StreamEast-<platform>-<arch>` with `x64` or `arm64`. The universal Android package is `StreamEast-Android.apk`. Edit the README’s **Download** section to update both the latest links and the release notes. The publisher pins downloads and setup instructions to the release tag.

Every push to `main`, including a merged pull request, starts [Release installers](https://github.com/OhOkThisIsFine/streameast-on-stremio/actions/workflows/release.yml). The push is the only trigger needed. A local merge reaches GitHub when pushed. Keep every README installer link on its fixed latest-release filename.

On both `main` and `codex/release-check/**`, the [workflow](../.github/workflows/release.yml) builds Windows, Linux and macOS on native x64 and ARM64 runners alongside the universal Android phone and TV package. The `android` artifact contains `unsigned.apk`. Release-check runs stop after uploading the build artifacts.

Hosted Windows runs the suite except the two playback integrations that require the local FFmpeg tools and Stremio DLL. Run the full suite locally before landing. Only the production job on `main` has release write access. It downloads this run's artifacts, checks the x64 ZIP, [signs Android](android.md#release-identity) and verifies both Windows installer versions and all seven download links.

### Versioning

`Cargo.toml` and `Cargo.lock` set the starting version for a series. [release-version.ps1](../scripts/release-version.ps1) adds the number of commits reachable since the version change to the patch number. For example, merging two new topic commits with a merge commit advances 2.4.0 to 2.4.3. Counting both parents keeps versions increasing even if main fast-forwards to a merge made on the topic. Set a higher minor or major version in both files to start another series.

Only disposable runner checkouts are stamped. No bot commit is pushed. Local builds use the source version. A full checkout and forward-only main history keep versions reproducible. Run `pwsh -File scripts/release-version.ps1` to preview a committed revision's tag number.

### Recovery

If a job fails, inspect the run and use **Re-run failed jobs** after resolving a transient failure. For a code fix, merge the correction. [publish.ps1](../scripts/publish.ps1) only accepts the main push context. It checks all eight SHA-256 digests on the draft before publishing, then downloads and verifies each public file. A retry may repair a draft for the same commit. Published files are immutable to the script and retries of earlier versions cannot move latest backwards.

[Release checklist](closeout.md) · [Playback](playback.md)
