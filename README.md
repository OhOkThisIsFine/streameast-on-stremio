# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically. I am COMPLETELY unaffiliated with StreamEast.

Install the helper on each viewing device for now. We’ll revisit home network sharing if Stremio [relaxes its HTTPS requirement](https://github.com/Stremio/stremio-features/issues/687).

## Download

| Platform | Download | Instructions |
| --- | --- | --- |
| Windows | [x64 (EXE)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-x64.exe) · [ARM64 (EXE)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Windows-arm64.exe) | [Windows setup](#windows-setup) |
| Android 7.1+ and Fire OS 6+ | [Phone and TV (APK)](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Android.apk) | [Android setup](#android-setup) · [Fire TV Stick setup](#fire-tv-stick-setup) |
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
3. On a phone, select **Open in Stremio Web**, sign in to the same account as the app and select **Install**. On Android TV, follow [TV setup](#add-streameast-to-stremio-on-tv).
4. In Stremio, open **Discover → TV channel → StreamEast**, choose a live game and select **Watch Live**.

Allow notifications if you want to reopen or stop the helper from the notification drawer. You can also stop it in **StreamEast**. Reopen **StreamEast** after restarting your device.

## Fire TV Stick Setup

Check **Settings → My Fire TV → About** against [Amazon’s device list](https://developer.amazon.com/docs/fire-tv/fire-os-overview). This APK needs **Fire OS 6 or newer**. Fire OS 5 is too old. [Vega OS cannot run Android APKs](https://developer.amazon.com/apps-and-games/blogs/2026/10/port-your-tv-app-to-react-native-with-adbt), including on the Fire TV Stick 4K Select. Fire OS 6 is experimental. Playback needs an up-to-date WebView, so install available Fire TV system updates.

1. Install **Downloader** from the Amazon Appstore. Open **Settings → My Fire TV → Developer Options**. If [Developer Options](https://developer.amazon.com/docs/fire-tv/connecting-adb-to-device) is hidden, select the device name under **About** seven times, then go back. Under **Install unknown apps**, allow Downloader. Older sticks have a single **Apps from Unknown Sources** switch instead.
2. In Downloader, visit [stremio.com/downloads](https://www.stremio.com/downloads) and choose **Stremio for Android TV**. Use **ARM APK** for a 32-bit stick. Open Stremio and sign in.
3. Install the **Phone and TV (APK)** from [Download](#download) on the stick itself. To avoid typing with the remote, use the Fire TV mobile app’s keyboard to enter this direct link in Downloader.

   ```text
   https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Android.apk
   ```

4. Turn off the install permission you enabled in step 1. Open **StreamEast** and wait for **Ready on this device**.

### Add StreamEast to Stremio on TV

If StreamEast is already installed on your Stremio account, skip to **Browse games**. The add-on syncs across devices, but `127.0.0.1` always means the device you’re watching on. Keep the helper running on the TV.

1. In StreamEast, select **Copy URL & open Addons**. In Stremio, select **Add addon**.
2. Paste if your keyboard offers it, or enter `http://127.0.0.1:7000/manifest.json` exactly. Select **Add → Install**.
3. Return to StreamEast and select **Browse games**, or open **Discover → TV channels → StreamEast** in Stremio. Pick a live game and select **Watch Live**.

**Failed to fetch** with `https://127.0.0.1`? Older helpers open a link that Stremio TV converts to HTTPS. Open Stremio’s **Addons → Add addon** yourself and enter the **http://** address above. After a restart, reopen **StreamEast** and select **Start helper** if stopped. You only need to install the add-on once per account.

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

## Updates

**Already using an older version?** Install the [latest helper](#download) once on each device to enable updates. Keep your existing StreamEast add-on in Stremio.

| Device | What happens when a new version is published |
| --- | --- |
| Windows | Start Stremio with a StreamEast shortcut. The helper downloads and installs verified updates in the background. A game can keep running. The launcher itself changes the next time you fully quit and reopen Stremio. |
| Android, Android TV and Fire TV | Open **StreamEast** between games. Select **Update** when it appears, allow installation if asked, and reopen StreamEast afterwards. Installing stops playback. |
| Linux | The helper downloads the update and asks before installing it. Approve the system prompt. The new helper starts at your next desktop login. |
| macOS | When **StreamEast ↑** appears in the menu bar, choose **Install and Quit** between games. Reopen StreamEast after it finishes. |

Desktop helpers check GitHub at startup and about once an hour while waiting for a new release. You can still [install manually](#download). See [update settings](docs/development.md#automatic-updates) to turn off desktop checks.

## Windows removal

Uninstall the add-on in Stremio, quit Stremio from the tray, then uninstall **StreamEast for Stremio** in Windows Settings.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
