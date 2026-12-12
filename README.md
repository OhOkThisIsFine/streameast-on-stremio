# StreamEast for Stremio

Browse live games and upcoming events from [StreamEast](https://gostreameast.link/) in Stremio Desktop. Pick a game and then a free broadcast. Stremio plays the video itself. The add-on runs on the same computer and needs no browser, account cookies, FFmpeg installation or API key.

## Run on Windows

Use Python 3.13 and Node.js 26 on your PATH. In PowerShell, run these commands from this folder once.

```powershell
python -m pip install -r requirements.txt
.\Install-Stremio.ps1
```

Use your normal **Stremio** shortcut. The installer updates existing per-user Start menu, taskbar and desktop shortcuts for `stremio-shell-ng.exe` with no custom arguments. The launcher starts a windowless, loopback-only helper before opening Stremio. It exits when Stremio quits. If closing the window leaves Stremio in the tray, use **Quit** from the tray to stop both. Opening the executable directly or via a protocol link bypasses the shortcuts.

The installer copies the add-on and backs up the original shortcuts under `%LOCALAPPDATA%\StreamEast-on-Stremio`. Run it again after updating this project or if a Stremio update replaces a shortcut. Run `.\Install-Stremio.ps1 -Restore` to put the original shortcuts back. This leaves the local files and Stremio add-on entry in place.

For manual startup, run `python addon.py` or double-click **Start StreamEast.cmd**. A manually started helper stays open until you stop it with Ctrl+C. The launcher leaves an existing listener on port 7000 alone.

## Install once

1. Open **Add-ons** in Stremio Desktop and choose **Add add-on**.
2. Paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.
3. Find **StreamEast** on the home screen or in Discover under TV. Search for a team, league or sport. Select a live game and choose a server.

Stremio may sync the add-on entry to another device. The loopback address always points to the device playing the video. Run the service there, too, if that device supports it.

## Options and availability

- To prefer a particular mirror, pass a listed origin such as `python addon.py --mirror https://www.streameast.ga`. Each catalog request checks the current directory, reads the sports menu from a working mirror and merges the schedules by event path. Other listed mirrors serve as fallbacks on connection failures.
- If the port is busy, use `python addon.py --port PORT` with a free port and install the manifest URL printed on startup.
- Games may appear before feeds go live. The add-on omits games marked Premium-only and skips protected or unsupported feeds. Listings alone cannot guarantee a working feed. If playback expires, reopen the event for fresh links or try another broadcast.
- The site can change its pages and player. `provider.py` reads the public schedule and free source options. `native.cjs` accepts only the verified version of the site's native HLS client. An unexpected version stops stream resolution until reviewed.
- The native playlists can reference image-wrapped video packets. `playback.py` restores MPEG-TS and `addon.py` serves local HLS URLs. Video stays in memory without transcoding or recording. This is why the service must remain running.

## Verify changes

Run `python -m unittest discover -v` for offline parser, media and HTTP tests and `node --check native.cjs` for JavaScript syntax. Use only streams you have permission to watch.
