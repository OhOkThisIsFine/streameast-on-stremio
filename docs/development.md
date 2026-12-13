# Development

For Android phones and Android TV, use the [Android build and device loop](android.md).

## Windows build

Use Windows x64, stable Rust with MSVC and the Windows SDK, Git, PowerShell 7, Stremio Desktop, FFmpeg with libx264 and FFprobe. From the checkout root, run

```powershell
rustup target add aarch64-linux-android
pwsh -File scripts/verify.ps1
```

The first build fetches pinned [Node.js](https://nodejs.org/dist/v26.15.0/) and [Inno Setup](https://www.nuget.org/packages/Tools.InnoSetup/6.7.3) archives into `target/setup-deps` and verifies their SHA-256 hashes. Only the Node executable and its license ship alongside the Rust binaries.

The suite checks the Android ARM64 core library, tests playback with generated media and Stremio’s player, and installs a fixture in a temporary folder with disposable shortcuts. Add `-Android` to build and check the universal APK too.

## Release

Run from the clean task worktree with the [Android signing identity](android.md#release-identity), the Windows build prerequisites, the host lap and verification tools, and GitHub CLI authenticated for this repository. Use a new stable Cargo version for every merge. Keep the Windows and Android download links in the README pointed at the fixed latest-release filenames.

```powershell
pwsh -File scripts/publish.ps1
```

The command runs the full Windows and signed Android gate. It stages the tested EXE, compatibility ZIP, universal APK and a SHA-256 receipt under `target/publish/<commit>`. It fast-forwards main, pushes it, checks the draft's asset digests before making it latest and compares all three anonymous downloads with the originals. The APK serves both phone and TV launchers.

For Android changes, split the same command around the [device checks](android.md#device-checks).

```powershell
pwsh -File scripts/publish.ps1 -PrepareOnly
# Install the staged APK on a phone and TV, then verify startup and playback.
pwsh -File scripts/publish.ps1 -Resume
```

Use `-Notes '...'` at publication to include release highlights. After an interruption, use `-Resume` from the same clean worktree. It checks the receipt and the verified tree before continuing. Inspect a partial draft on GitHub before retrying. The command refuses to replace mismatched assets or tags.

[Release checklist](closeout.md) · [Playback](playback.md)
