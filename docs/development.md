# Windows build

Install stable Rust with the MSVC build tools and Windows SDK, PowerShell 7, Node.js 26, Python 3.13, uv (for `uvx`), Stremio Desktop, FFmpeg with libx264 and FFprobe. Run from the checkout root.

```powershell
python -m pip install -r requirements.txt
rustup target add aarch64-linux-android
pwsh -File scripts/verify.ps1
```

Verification builds both executables with local paths remapped. Package those exact files before another Cargo build can replace them. Use a new output path.

```powershell
python scripts/check_paths.py --build StreamEast-Windows-x64.zip
python scripts/check_paths.py StreamEast-Windows-x64.zip
Get-FileHash StreamEast-Windows-x64.zip
```

The check rebuilds the ZIP in memory from the same checkout, binaries and Python environment. Any byte difference fails, including extra files or comments. The plain-text guide omits the [README](../README.md) download link and everything below the divider.

For a public release, tag the verified commit and attach `StreamEast-Windows-x64.zip` to the latest GitHub release. Check that the README download works while signed out and matches the original SHA-256.

## Tests

The Windows suite uses generated media on loopback. The mpv test simulates an outage in Stremio’s player. The overlap test checks the retained picture, audio packets and timestamps. The upgrade test keeps one playback URL through updates, rejected builds and rollback. The Python fallback and its tests use `requirements.txt`. Windows users running the packaged add-on need neither Python nor Rust.

## Android

The ARM64 check builds the portable library. A phone app still needs networking, a player resolver and a service. A PC-hosted option would need an opt-in authenticated HTTPS endpoint. The current helper listens only on loopback, so a synced add-on entry works only on a device running its own helper.

[Release checklist](closeout.md) · [Playback](playback.md)
