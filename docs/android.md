# Android development builds

One APK runs the local Rust add-on on Android phones and Android TV. Use Android 8.0 (API 26) or newer with an up-to-date Android System WebView and Stremio. The helper listens only at `127.0.0.1:7000` on the viewing device.

**Development status.** The catalog works on phone and TV emulators. Live playback remains unverified. A provider returned HTTP 403 for a media playlist on Android. The local `/diagnostics.json` reports this as `Media request forbidden`. A successful catalog or stream lookup alone does not confirm playback.

## First build on Windows

Install stable Rust with rustup, PowerShell 7.4+, a JDK (tested with 25) and the [Android SDK command-line tools](https://developer.android.com/tools/sdkmanager). Use the default SDK folder under `%LOCALAPPDATA%\Android\Sdk` or set `ANDROID_HOME`. Put `sdkmanager.bat` on PATH or under `cmdline-tools\latest\bin` in that SDK. Set `JAVA_HOME` if Java is missing from PATH.

From the repository root run

```powershell
pwsh -File scripts/build-android.ps1 -Setup
```

Setup requests SDK platform 36, Build Tools 36.0.0, NDK 28.2.13676358 and platform-tools if missing. Review any SDK prompts. It also adds the three Rust targets and builds `target/android/StreamEast-universal-debug.apk`. For subsequent builds omit `-Setup`.

The script uses Cargo, javac and the SDK tools directly. It checks the native entry points, compiled Java classes, phone and TV launcher declarations, packaged CPU architectures, alignment and signature. The APK uses the Cargo version name and a fixed development version code. Keep `~/.android/streameast-debug.jks` local and reuse it for updates. This is a sideload build. Public distribution needs release signing and version codes.

## Device checks

Enable Android debugging on a development device or start an emulator. Select its serial from `adb devices -l`. Use the copy of adb in the SDK's `platform-tools` folder.

```powershell
pwsh -File scripts/build-android.ps1 -Serial emulator-5554
```

This builds just the selected CPU architecture, updates the app, launches it and verifies its manifest through a temporary adb forward. Installation interrupts any active Android session. For a single-architecture build without a device, use `-Abi arm64-v8a`, `-Abi armeabi-v7a` or `-Abi x86_64`. For a universal build, omit both flags.

Append `-DeviceTests` to the serial command to cross-compile and run the Rust server suite on the device with local HLS fixtures. It runs separately from the APK and removes its temporary binary afterward. The desktop subprocess test stays in the Windows suite. Check the app itself on both device types as follows.

1. On a phone and TV, open **StreamEast** and check for **Ready on this device**. On TV, use the D-pad and center button to stop and restart the helper.
2. Choose **Open in Stremio**. If the client ignores the link, add `http://127.0.0.1:7000/manifest.json` manually in Stremio. An existing account with this URL already installed can use it on each device running the helper.
3. Switch to Stremio, browse **Discover → TV → StreamEast**, and try **Watch Live** on an authorized broadcast. Verify playback continues with the helper screen in the background.
4. Return to StreamEast and select **Stop helper** when done. Reopen it after a reboot.

For the combined Windows and Android checks run `pwsh -File scripts/verify.ps1 -Android`.

## Runtime

`HelperService` owns the foreground service. `src/android.rs` binds the same Rust `Server` used on Windows and calls `Player.resolve` on provider workers. The existing Cargo feature named `desktop` includes the HTTP server. Only the library ships on Android. Rust checks the player script digest before either runtime runs it. Android executes the callback in a temporary WebView and leaves video decoding to Stremio.

The Windows launcher, in-place engine handoffs, Node.js and optional FFmpeg overlap processing stay on Windows. Install Android updates between games. For local diagnostics, see [Playback](playback.md).
