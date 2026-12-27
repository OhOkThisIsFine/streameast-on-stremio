# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically. I am COMPLETELY unaffiliated with StreamEast.

Install the helper on each viewing device for now. We’ll revisit home network sharing if Stremio [relaxes its HTTPS requirement](https://github.com/Stremio/stremio-features/issues/687).

## Download

> **Play Protect** blocked the 2.5.17 APK on an Android TV emulator. I appealed. If you see a warning, hopefully they rescind the block at some point.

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

Requires [Fire OS 6+](https://developer.amazon.com/docs/fire-tv/fire-os-overview) (6 is experimental) and an up-to-date WebView. Check **Settings → My Fire TV → About**. [Vega OS](https://developer.amazon.com/apps-and-games/blogs/2026/10/port-your-tv-app-to-react-native-with-adbt) sticks, including the 4K Select, can’t run APKs.

1. Install **Downloader** from the Amazon Appstore. Under **My Fire TV → Developer Options → Install unknown apps**, allow Downloader. If [Developer Options](https://developer.amazon.com/docs/fire-tv/connecting-adb-to-device) is hidden, select the device name under **About** seven times. Older sticks use **Apps from Unknown Sources**.
2. Use Downloader to install [Stremio for Android TV](https://www.stremio.com/downloads) (**ARM APK** on 32-bit sticks). Sign in.
3. Install the [StreamEast APK](#download) on the stick via Downloader. Use the Fire TV app’s keyboard to enter the URL.

   ```text
   https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Android.apk
   ```

4. Revoke the install permission. Open **StreamEast** and wait for **Ready on this device**.

### Add StreamEast to Stremio on TV

If your Stremio profile already has StreamEast at the URL shown on the TV, skip to **Browse games**. An installation using another port, such as one from a Mac, won’t work on the TV.

Select **Copy URL & open Addons → Add addon**. Enter the URL shown in StreamEast, usually `http://127.0.0.1:7000/manifest.json`, and choose **Add → Install**. If you see **Failed to fetch**, check that the URL starts with `http://`.

TVs with AirPlay, including many Sony Bravia models, already use port 7000. StreamEast tries port 17000-17009 instead and keeps it across restarts. Install that URL on the TV itself, even if StreamEast is already on your Stremio account. **Sync Add-ons** only brings over the usual address.

**Only see Sync Add-ons?** Update Stremio if you’re on [1.13.0](https://github.com/Stremio/stremio-bugs/issues/2967#issuecomment-7186613193). For setup on another device, use the [same Stremio account and profile](https://stremio.zendesk.com/hc/en-us/articles/41722785066642-Which-Supporter-features-work-on-my-device) as the TV. Run the helper there too, since `127.0.0.1` points to that device.

- **Android phone** — Tap **Open in Stremio Web**, sign in and select **Install**.
- **Windows or Linux** — In Stremio Desktop, open **Add-ons → Add add-on**, paste the HTTP URL above and select **Install**.
- **Mac** — Select **StreamEast → Copy Add-on URL** in the menu bar. Paste it into **Add-ons → Add add-on** in Stremio Desktop. If the address matches the TV URL above, select **Install**. If the port differs, use the phone or install directly on the TV.

On the TV, select **Sync Add-ons** or restart Stremio. You can now stop the phone or computer helper.

Keep the TV helper running. In StreamEast, select **Browse games**, pick a game and choose **Watch Live**. After a reboot, reopen StreamEast and select **Start helper** if stopped.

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
| Android, Android TV and Fire TV | Open **StreamEast** between games and select **Update**. If Android asks for permission, return to StreamEast after granting it and select **Update** again. See [older Fire TV settings](docs/android.md#updates). Installing stops playback. Reopen StreamEast afterwards. |
| Linux | Choose **Install** and approve the system prompt. The new helper starts at your next desktop login. **Later** skips this version until you restart the helper. You’ll still see newer releases. |
| macOS | When **StreamEast ↑** appears in the menu bar, choose **Install and Quit** between games. Reopen StreamEast after it finishes. |

Desktop helpers check GitHub at startup and about once an hour while waiting for a new release. You can still [install manually](#download). See [update settings](docs/development.md#automatic-updates) to turn off desktop checks.

## Windows removal

Uninstall the add-on in Stremio, quit Stremio from the tray, then uninstall **StreamEast for Stremio** in Windows Settings.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
