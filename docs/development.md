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

Use the installer produced by verification. The release build remaps local paths. A separate Cargo build can overwrite those files.

```powershell
$setup = 'target/installer/StreamEast-Setup.exe'
$zip = 'target/installer/StreamEast-Windows-x64.zip'
pwsh -File scripts/check-paths.ps1 -Archive $zip -Build
pwsh -File scripts/check-paths.ps1 -Archive $zip
Get-FileHash $setup, $zip
```

Use a new ZIP path for each build. The ZIP contains the same installer for older download links. A public release needs both filenames above. Tag the verified commit, publish it as the latest release and check the README download while signed out. Compare both downloads with the original hashes.

[Release checklist](closeout.md) · [Playback](playback.md)
