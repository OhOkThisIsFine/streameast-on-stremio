# Development

For Android phones and Android TV, use the [Android build and device loop](android.md).

## Windows build

For the full local suite, use Windows x64, stable Rust with MSVC and the Windows SDK, Git, PowerShell 7.4 or newer, Stremio Desktop, FFmpeg with libx264 and FFprobe. The playback test loads Stremio’s player from `%LOCALAPPDATA%\Programs\Stremio\libmpv-2.dll`. From the checkout root, run

```powershell
rustup target add aarch64-linux-android
pwsh -File scripts/verify.ps1
```

On Windows ARM64 use native ARM64 Rust and MSVC with `pwsh -File scripts/verify.ps1 -Hosted` after installing the Android check target. This runs the same checks as the ARM64 runner. Setup checks the machine type of both Rust executables and Node so x64 emulation cannot hide a mixed package.

The Windows build stages the worker and launcher reported by Cargo in `target/windows-payload` for path checks and packaging. The first build fetches pinned [Node.js](https://nodejs.org/dist/v26.15.0/) and [Inno Setup](https://www.nuget.org/packages/Tools.InnoSetup/6.7.3) archives into `target/setup-deps` and verifies their SHA-256 hashes. Only the Node executable and its license ship alongside the Rust binaries.

The suite checks the Android ARM64 core library, tests playback with generated media and Stremio’s player, and installs a fixture in a temporary folder with disposable shortcuts. Add `-Android` to build and check the universal APK too.

## Linux and macOS builds

Run `bash scripts/build-unix.sh` at the repository root on the target OS and architecture with stable Rust, curl, tar and shasum installed. Linux needs a C toolchain and dpkg-deb. macOS needs Xcode command line tools. The script builds the standalone Rust server and bundles the matching SHA-256-pinned Node runtime and license. FFmpeg and FFprobe are optional for overlap processing. The Stremio tray integration and live executable handoff remain Windows-specific.

The script builds for the host reported by `rustc -vV` and packages the worker from `<target directory>/<host>/release`. It uses `CARGO_TARGET_DIR` when set and the checkout’s `target` otherwise. The worker version must match the Cargo package.

Outputs land in `target/installer`. Linux uses a Debian package with XDG login startup. Mac downloads are ad hoc signed previews without Apple notarization. The native jobs extract or mount the final package and exercise its loopback manifest using the bundled runtime with no system tools on the worker's PATH.

The Mac menu bar app owns the worker through its parent pipe. Quitting closes the pipe. It passes `--prefer-port` with the last working port, initially 7000, to preserve the URL installed in Stremio. Only an address-in-use error triggers an OS-assigned port. The menu uses the worker’s `PORT` reply for both actions. The Mac package test checks fallback and reuse with the mounted worker.

## Release

Desktop installers use `StreamEast-<platform>-<arch>` with `x64` or `arm64`. The universal Android package is `StreamEast-Android.apk`. Edit the README’s **Download** section to update both the latest links and the release notes. The publisher pins downloads and setup instructions to the release tag.

Every push to `main`, including a merged pull request, starts [Release installers](https://github.com/OhOkThisIsFine/streameast-on-stremio/actions/workflows/release.yml). The push is the only trigger needed. A local merge reaches GitHub when pushed. Keep every README installer link on its fixed latest-release filename.

On both `main` and `codex/release-check/**`, the [workflow](../.github/workflows/release.yml) builds Windows, Linux and macOS on native x64 and ARM64 runners alongside the universal Android phone and TV package. The `android` artifact contains `unsigned.apk`. Release-check runs stop after uploading the build artifacts.

Hosted Windows runs the suite except the two playback integrations that require the local FFmpeg tools and Stremio DLL. Run the full suite locally before landing. Only the production job on `main` has release write access. It downloads this run's artifacts, checks the x64 ZIP, [signs Android](android.md#release-identity) and verifies both Windows installer versions and all seven download links.

### Automatic updates

The production job runs [sign-updates.ps1](../scripts/sign-updates.ps1) after the APK is signed. It publishes `StreamEast-updates.json` alongside the installers. No separate upload or version edit is needed. The signing step alone receives the production environment secret `STREAMEAST_UPDATE_KEY` (base64 PKCS#8 P-256 key). Its public key in [updates.pub](../installer/updates.pub) is an uncompressed point encoded in base64. Protect changes to the production workflow and signing step.

Keep a recoverable encrypted backup outside Git. The publisher's local `~/.streameast/updates.dpapi` is a Windows CurrentUser DPAPI backup of the PKCS#8 bytes, tied to that account and machine. Restore the same secret if GitHub loses it. An unplanned key change requires a manual upgrade for existing desktop users.

[Desktop checks](../src/updates.rs) run in a background thread. They accept only a higher stable version and verify the signature over the version, exact package name, length and SHA-256 digest before fetching the tagged installer. The file must match those signed values. A stalled connection or read times out so later checks can run. [Android](android.md#updates) uses the APK signing identity and increasing version code. No check depends on a running Stremio request.

To disable desktop checks, create an empty `manual-updates.txt` in the corresponding folder before starting the helper. Delete it to resume.

| System | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\StreamEast-on-Stremio` |
| Linux | `$XDG_CACHE_HOME/streameast` or `~/.cache/streameast` |
| macOS | `~/Library/Caches/local.streameast.helper` |

Windows reads the version file and executable architecture of the selected worker, not the launcher, because an older shortcut can still start a different architecture. Automatic setup rechecks the selected worker, including its architecture, so a running launcher cannot undo a manual update, architecture switch or uninstall. If setup fails, the launcher keeps `update.exe` and reuses it only if it still matches the signed release on the next check. [Playback handoff](playback.md#updates) remains independent.

The Linux desktop entry starts the check and uses Zenity for confirmation and polkit to authorize apt. The Mac app rechecks the disk image and stages the verified app on the destination volume before replacing the bundle.

### Versioning

`Cargo.toml` and `Cargo.lock` set the starting version for a series. [release-version.ps1](../scripts/release-version.ps1) adds the number of commits since that package version first appeared in reachable history to the patch number. Reverting a temporary bump on a topic continues the original series rather than restarting it. For example, merging two new topic commits with a merge commit advances 2.4.0 to 2.4.3. If both branches introduced the same series, the larger commit count wins regardless of merge order. Set a higher minor or major version in both files to start another series.

Only disposable runner checkouts are stamped. No bot commit is pushed. Local builds use the source version. A full checkout and forward-only main history keep versions reproducible. Run `pwsh -File scripts/release-version.ps1` to preview a committed revision's tag number.

### Recovery

If a job fails, inspect the run and use **Re-run failed jobs** after resolving a transient failure. For a code fix, merge the correction. [publish.ps1](../scripts/publish.ps1) only accepts the main push context. It checks all nine SHA-256 digests on the draft before publishing, then downloads and verifies each public file. A retry may repair a draft for the same commit. Published files are immutable to the script and retries of earlier versions cannot move latest backwards.

[Release checklist](closeout.md) · [Playback](playback.md)
