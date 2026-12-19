# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically. I am COMPLETELY unaffiliated with StreamEast.

Install the helper on each viewing device for now. We’ll revisit home network sharing if Stremio [relaxes its HTTPS requirement](https://github.com/Stremio/stremio-features/issues/687).

## Download

| Platform | Download | Instructions |
| --- | --- | --- |
| Windows | [x64 (EXE)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-x64.exe) · [ARM64 (EXE)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-arm64.exe) | [Windows setup](#windows-setup) |
| Android 8+ | [Phone and TV (APK)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Android.apk) | [Android setup](#android-setup) |
| Linux (Debian 12+ or Ubuntu 22.04+) | [x64 (DEB)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Linux-x64.deb) · [ARM64 (DEB)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Linux-arm64.deb) | [Linux setup](#linux-setup) |
| macOS 13.5+ (preview) | [Apple silicon (DMG)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-macOS-arm64.dmg) · [Intel (DMG)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-macOS-x64.dmg) | [macOS setup](#macos-setup) |

Mac previews are not notarized by Apple. macOS may block them.

## Windows Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Run the installer matching your processor. Choose **Yes** if asked to open Stremio.
3. Select **Install** in Stremio.
4. Open **Discover → TV → StreamEast**, choose a live game and select **Watch Live**.

If the prompt doesn’t appear, open **StreamEast for Stremio** from the Start menu.
In **Add-ons → Add add-on**, paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.

## Android Setup

1. Install [Stremio](https://www.stremio.com/downloads) on your phone or Android TV if you don’t have it.
2. Install the APK and open **StreamEast**. Wait for **Ready on this device**.
3. Select **Open in Stremio Web** on your phone or **Open in Stremio** on TV. Use the same Stremio account and select **Install**.
4. In Stremio, open **Discover → TV channel → StreamEast**, choose a live game and select **Watch Live**.

Allow notifications if you want to reopen or stop the helper from the notification drawer. You can also stop it in **StreamEast**. Reopen **StreamEast** after restarting your device.

## Linux Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Install the `.deb` package and open **StreamEast** from your applications menu.
3. In Stremio, open **Add-ons → Add add-on**, paste `http://127.0.0.1:7000/manifest.json` and select **Install**.
4. Open **Discover → TV → StreamEast**, choose a live game and select **Watch Live**.

## macOS Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Open the `.dmg`, drag **StreamEast** to **Applications** and open it.
3. In the menu bar, select **StreamEast → Open in Stremio**, then **Install**.
4. Open **Discover → TV → StreamEast**, choose a live game and select **Watch Live**.

You can leave **AirPlay Receiver** on. If another app is using the usual address, StreamEast picks a free one and remembers it. When prompted, choose **Open in Stremio → Install** once to save the new address.

To start **StreamEast** automatically, add it to **Login Items**.

## Windows updates and removal

Run the latest installer to update. To remove it: uninstall the add-on in Stremio, quit Stremio from the tray, then uninstall **StreamEast for Stremio** from Windows via normal Windows uninstall.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
