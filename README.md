# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically. I am COMPLETELY unaffiliated with StreamEast.

**[Download the Windows x64 installer](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Setup.exe)**

## Windows Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Run `StreamEast-Setup.exe`. Setup opens Stremio on install.
3. Select **Install** in Stremio.
4. Open **Discover → TV → StreamEast**, choose a game and select **Watch Live**.

If the prompt doesn’t appear, open **StreamEast for Stremio** from the Start menu. 
In **Add-ons → Add add-on**, paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.

## Android phones and Android TV

[Build and install the development APK](docs/android.md). Open StreamEast on the viewing device before opening Stremio. The helper runs locally, so your PC can stay off. Catalog browsing works in emulator tests. Live playback is still under development.

## Windows updates and removal

Run the latest installer to update. To remove it: uninstall the add-on in Stremio, quit Stremio from the tray, then uninstall **StreamEast for Stremio** from Windows via normal Windows uninstall.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
