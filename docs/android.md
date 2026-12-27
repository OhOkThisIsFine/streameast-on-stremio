# Android development builds

One APK runs the local Rust add-on on Android phones, Android TV and [Fire TV sticks running Fire OS](../README.md#fire-tv-stick-setup). Use Android 7.1 (API 25) or newer with an up-to-date WebView and Stremio. The helper listens only on `127.0.0.1` on the viewing device, at port 7000 unless another app is using it.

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

## Updates

Opening a release build checks GitHub’s latest `StreamEast-updates.json` in the background. Debug builds skip this check. A higher version code reveals **Update** without moving focus. Choose it between games. If asked, allow StreamEast to install apps, return and choose **Update** again. Older Fire TV devices use the global **Apps from Unknown Sources** switch.

The app downloads the selected release’s APK after confirmation. It checks the size, SHA-256 digest, package ID and version before submitting the APK to Android’s package installer, which enforces signing identity. Installing stops the helper. Reopen StreamEast afterwards.

## Device checks

Enable Android debugging on a development device or start an emulator. Select its serial from `adb devices -l`. Use the copy of adb in the SDK's `platform-tools` folder.

```powershell
pwsh -File scripts/build-android.ps1 -Serial emulator-5554
```

This builds just the selected CPU architecture, updates the app, launches it and verifies its manifest through a temporary adb forward to port 7000. That check fails on a device where another app, such as AirPlay, holds the port. Installation interrupts any active Android session. For a single-architecture build without a device, use `-Abi arm64-v8a`, `-Abi armeabi-v7a` or `-Abi x86_64`. For a universal build, omit both flags.

Append `-DeviceTests` to the serial command to cross-compile and run the Rust server suite on the device with local HLS fixtures. The script copies the suite and its worker to the device so the subprocess tests can run there too. It removes both temporary binaries afterward. The suite runs separately from the APK. Check the app itself on both device types as follows.

1. On a phone and TV, open **StreamEast** and check for **Ready on this device**. On a fresh Android 13 or newer install, leave the permission prompt open until the helper is running. Allow notifications and check that the chevron icon, reopen action and **Stop** button appear without restarting the helper. With notifications denied, check that the in-app controls still work. On TV, use the D-pad and center button to stop and restart the helper.
2. On phones, choose **Open in Stremio Web**. On TV, start with Stremio closed and choose **Copy URL & open Addons → Add addon**. Paste or type the URL and choose **Add**. Verify the install prompt shows the URL in StreamEast. After installing, check **Browse games** opens StreamEast on both devices. Use the same account to test sync.
3. In the native Stremio app, open **Discover → TV channel → StreamEast**. Check for square cards with readable team names on phones and landscape cards on TV. Open a game and check the title starts with the sport. Try **Watch Live** on an authorized broadcast with the helper in the background.
4. Return to StreamEast and select **Stop helper** when done. Reopen it after a reboot.
5. On a TV with AirPlay on, or with another app holding port 7000, check that the helper starts at port 17000, shows the new URL and keeps it after a stop and restart.
6. On a prior release with update support, check that **Update** appears without interrupting the helper. Decline an update and confirm the helper still works. Then accept, approve the system prompt and reopen the app. Check the manifest version and verify that the offer disappears.

For Fire OS 6 compatibility, repeat startup, manifest and stop/restart checks on API 25. Check the service stays in the foreground without a notification channel. On a [Fire TV device](https://developer.amazon.com/docs/device-specs/identify-fire-tv-devices), verify the TV controls appear and try playback with Amazon’s WebView. An Android emulator covers the API level but cannot verify Amazon’s WebView or remote.

For the combined Windows and Android checks run `pwsh -File scripts/verify.ps1 -Android`.

## Runtime

`HelperService` passes the last working port, initially 7000, to preserve the URL installed in Stremio. If the port stays busy for two seconds, the helper tries 17000 through 17009 in order, then an OS-assigned port, which `ready` saves once bound.

Stremio for Android TV 1.10.4 converts a direct `stremio://127.0.0.1:7000/manifest.json` link to HTTPS. `MainActivity` opens `stremio:///addons/` instead so the viewer can supply the HTTP URL. The trailing slash matters on cold launch. The [Discover link](https://stremio.github.io/stremio-addon-sdk/deep-links.html) keeps the encoded HTTP URL and opens the catalog once installed.

`HelperService` owns the foreground service. `src/android.rs` binds the shared Rust `Server` and calls `Player.resolve` on provider workers. Rust checks the player script digest before either runtime runs it.

Opening a live game card gives Stremio a local URL. Android waits for the first playlist request to resolve live sources so browsing does not keep unused WebViews open. Android's player can return a playlist loader alongside the URL. A direct request to that URL can return HTTP 403. `android/player.js` runs independent reads for the master playlist, selected rendition and refreshes in the same WebView. `PlaylistUrl` keeps that session alive until the last feed reference is dropped. Rust validates playlists and downloads media segments. Stremio decodes the video.

Android uses neither the desktop Node.js runtime nor the optional FFmpeg overlap processing. The launcher and in-place engine handoffs are Windows-specific. Install Android updates between games. For local diagnostics, see [Playback](playback.md).
