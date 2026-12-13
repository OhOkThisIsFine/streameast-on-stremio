# StreamEast for Stremio

Watch StreamEast in Stremio. The local helper finds streams and switches servers automatically.

I am COMPLETELY unaffiliated with StreamEast.

**[Download the Windows x64 installer](https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/latest/download/StreamEast-Setup.exe)**

## Windows Setup

1. Install [Stremio Desktop](https://www.stremio.com/downloads) if you don’t have it.
2. Run `StreamEast-Setup.exe`. Setup includes Node.js and opens Stremio on first install.
3. Select **Install** in Stremio.

Open **Discover → TV → StreamEast**, choose a game and select **Watch Live**. Only watch streams you have permission to access.

If the prompt doesn’t appear, open **StreamEast for Stremio** from the Start menu. In **Add-ons → Add add-on**, paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.

## Updates and removal

Run the latest installer to update. To remove StreamEast, uninstall the add-on in Stremio, quit Stremio from the tray, then remove **StreamEast for Stremio** from Windows **Installed apps**.

[Build from source](docs/development.md) · [Playback and diagnostics](docs/playback.md) · [Design goals](docs/project-philosophy.md)
