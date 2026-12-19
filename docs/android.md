# Android development builds

One APK runs the local Rust add-on on Android phones and Android TV. Use Android 8.0 (API 26) or newer with an up-to-date Android System WebView and Stremio. The helper listens only at `127.0.0.1:7000` on the viewing device.

## First build on Windows

Install stable Rust with rustup, PowerShell 7.4+, a JDK whose compiler supports `javac --release 17` (tested with 25) and the [Android SDK command-line tools](https://developer.android.com/tools/sdkmanager). Use the default SDK folder under `%LOCALAPPDATA%\Android\Sdk` or set `ANDROID_HOME`. Put `sdkmanager.bat` on PATH or under `cmdline-tools\latest\bin` in that SDK. Set `JAVA_HOME` if Java is missing from PATH.

From the repository root run

```powershell
pwsh -File scripts/build-android.ps1 -Setup
```

Setup requests SDK platform 36, Build Tools 36.0.0, NDK 28.2.13676358 and platform-tools if missing. Review any SDK prompts. It also adds the three Rust targets and builds `target/android/StreamEast-universal-debug.apk`. For subsequent builds omit `-Setup`.

The script uses Cargo, javac and the SDK tools directly. It checks the native entry points, compiled Java classes, phone and TV launcher declarations, packaged CPU architectures, alignment and signature. Debug builds use `~/.android/streameast-debug.jks` and version code 1.

## Release identity

The [main workflow](development.md#release) builds an unsigned package with `-Setup -Release -Unsigned`. A separate production job runs `scripts/sign-android.ps1` with the encrypted environment secrets `ANDROID_KEYSTORE_BASE64` (base64 of the original PKCS#12 file) and `ANDROID_KEYSTORE_PASSWORD`. Restrict the GitHub environment named `production` to the `main` branch. Protect workflow and signing code changes as carefully as the key. Never put signing material in a workflow file, artifact or log.

The release uses the stamped version name and full Git commit count for the integer version code. Signing checks the pinned certificate, package, version, launchers and all three CPU architectures. Local `-Release` builds sign directly. Debug and release builds share the application ID. Uninstall the debug build before switching.

The local Windows build reads `~/.android/streameast-release/app.p12` and `password.dpapi`. The password file is bound to the Windows user and machine. Keep an encrypted, recoverable backup of the keystore and password outside the repository. On a new publisher, restore the original key and save its password locally using `Read-Host -AsSecureString | ConvertFrom-SecureString | Set-Content ~/.android/streameast-release/password.dpapi`. Replacing the key breaks upgrades.

## Device checks

Enable Android debugging on a development device or start an emulator. Select its serial from `adb devices -l`. Use the copy of adb in the SDK's `platform-tools` folder.

```powershell
pwsh -File scripts/build-android.ps1 -Serial emulator-5554
```

This builds just the selected CPU architecture, updates the app, launches it and verifies its manifest through a temporary adb forward. Installation interrupts any active Android session. For a single-architecture build without a device, use `-Abi arm64-v8a`, `-Abi armeabi-v7a` or `-Abi x86_64`. For a universal build, omit both flags.

Append `-DeviceTests` to the serial command to cross-compile and run the Rust server suite on the device with local HLS fixtures. The script copies the suite and its worker to the device so the subprocess tests can run there too. It removes both temporary binaries afterward. The suite runs separately from the APK. Check the app itself on both device types as follows.

1. On a phone and TV, open **StreamEast** and check for **Ready on this device**. On Android 13 or newer, allow notifications to check the chevron icon, reopen action and **Stop** button. With notifications denied, check that the in-app controls still work. On TV, use the D-pad and center button to stop and restart the helper.
2. On phones, choose **Open in Stremio Web** and verify the install prompt shows `http://127.0.0.1:7000/manifest.json`. Check **Browse games** opens the StreamEast catalog. On TV check **Open in Stremio**. Use the same signed-in account on both devices.
3. In the native Stremio app, open **Discover → TV channel → StreamEast**. Check for square cards with readable team names on phones and landscape cards on TV. Open a game and check the title starts with the sport. Try **Watch Live** on an authorized broadcast with the helper in the background.
4. Return to StreamEast and select **Stop helper** when done. Reopen it after a reboot.

For the combined Windows and Android checks run `pwsh -File scripts/verify.ps1 -Android`.

## Runtime

`HelperService` owns the foreground service. `src/android.rs` binds the shared Rust `Server` and calls `Player.resolve` on provider workers. Rust checks the player script digest before either runtime runs it.

Opening a live game card gives Stremio a local URL. Android waits for the first playlist request to resolve live sources so browsing does not keep unused WebViews open. Android's player can return a playlist loader alongside the URL. A direct request to that URL can return HTTP 403. `android/player.js` runs independent reads for the master playlist, selected rendition and refreshes in the same WebView. `PlaylistUrl` keeps that session alive until the last feed reference is dropped. Rust validates playlists and downloads media segments. Stremio decodes the video.

Android uses neither the desktop Node.js runtime nor the optional FFmpeg overlap processing. The launcher and in-place engine handoffs are Windows-specific. Install Android updates between games. For local diagnostics, see [Playback](playback.md).
