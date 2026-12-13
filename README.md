# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically. I am COMPLETELY unaffiliated with StreamEast.

## Download

Choose the installer for the device running [Stremio](https://www.stremio.com/downloads). The helper runs locally. Desktop packages include Node.js.

| Platform | Installer |
| --- | --- |
| [Windows](#windows-setup) | [Windows x64](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Setup.exe) · [Windows ARM64](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-arm64.exe) |
| [Android](#android-phones-and-android-tv) | [Phones and Android TV (APK)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Android.apk) |
| [Linux](#linux) | [Debian / Ubuntu x64](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Linux-x64.deb) · [Debian / Ubuntu ARM64](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Linux-arm64.deb) |
| [macOS preview](#macos-preview) | [Apple Silicon](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-macOS-arm64.dmg) · [Intel](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-macOS-x64.dmg) |

Mac previews are not notarized by Apple. macOS may block them.

## Windows Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Run the installer matching your processor. Setup opens Stremio on install.
3. Select **Install** in Stremio.
4. Open **Discover → TV → StreamEast**, choose a game and select **Watch Live**.

If the prompt doesn’t appear, open **StreamEast for Stremio** from the Start menu.
In **Add-ons → Add add-on**, paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.

## Android phones and Android TV

1. Install Stremio and the APK above on the same device (Android 8 or newer). If you previously installed a debug APK, uninstall that helper once because the release uses a different signing key.
2. Open **StreamEast** and wait for **Ready on this device**. The helper runs locally, so your PC can stay off.
3. Select **Open in Stremio**. If prompted, install the add-on. If the link doesn't open, add `http://127.0.0.1:7000/manifest.json` manually. On TV you can use a Stremio account that already has the add-on.
4. Open **Discover → TV → StreamEast**, choose a game and select **Watch Live**.

Open StreamEast again after restarting the device. To update, install the latest APK between games. To stop the helper, open StreamEast and select **Stop helper**.

## Linux

1. Use Ubuntu 22.04 or newer or Debian 12 or newer with a compatible Stremio desktop client. Choose x64 for `amd64` or ARM64 for `arm64` as reported by `dpkg --print-architecture`.
2. Open the downloaded package in your software installer, or run `sudo apt install ./StreamEast-Linux-x64.deb` from the download directory, substituting the ARM64 filename if needed.
3. Start **StreamEast** from your applications menu once. The helper starts at subsequent desktop logins using XDG autostart.
4. In Stremio, go to **Add-ons → Add add-on**, enter `http://127.0.0.1:7000/manifest.json` and install. Browse **Discover → TV → StreamEast**.

Install updates between games and sign out and back in to restart the helper. To remove it, run `sudo apt purge streameast` and sign out.

## macOS preview

Requires macOS 13.5 or later. These previews have local code signatures only. They lack Developer ID signing and Apple notarization, so they may be unavailable under your Mac's security policy.

1. Open the disk image for your Mac, drag **StreamEast** to **Applications**, then launch it from Applications.
2. Choose **StreamEast → Open in Stremio** in the menu bar. If needed, choose **Copy Add-on URL** and paste it in Stremio under **Add-ons → Add add-on**.
3. For automatic startup, add **StreamEast** under **System Settings → General → Login Items → Open at Login**. Leave the helper running while watching.

Quit StreamEast from its menu before replacing the app or moving it to Trash. Remove its login item when uninstalling.

## Windows updates and removal

Run the latest installer to update. To remove it: uninstall the add-on in Stremio, quit Stremio from the tray, then uninstall **StreamEast for Stremio** from Windows via normal Windows uninstall.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
