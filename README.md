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

## How mirrors and servers work

Each catalog refresh reads the [current directory](https://gostreameast.link/). The add-on checks listed HTTPS StreamEast and TheStreamEast domains, including bare, www and numbered versions and common country suffixes. Multiple addresses that lead to the same site count once. The catalog combines games from the directory and mirror homepages, merges the sport menus and reads each shared sport page once with fallback. A game listed only on a secondary copy of a shared sport page can still be missed.

When you open a game, the add-on compares its free server menus across the distinct working sites. It groups matching event paths, server numbers and labels. Different choices that produce an identical playlist URL also appear once. Server numbers do not guarantee a particular quality or commentary track.

If a server fails to supply a playable link, the add-on tries another mirror offering that choice. It keeps the remaining mirrors as backups for playlist and media failures. During playback it checks for a matching variant and segment before switching. Expired segments, different playlists or an outage across all mirrors can still interrupt playback. Reopen the game for fresh links or choose a different broadcast.

Open [local diagnostics](http://127.0.0.1:7000/diagnostics.json) while the helper is running to see unsupported players, hostnames and occurrence counts. Counts cover this process only and may include multiple attempts for one choice. The report omits paths and private links. New player versions, hosts and packaging may require review.

## Options and availability

- To put a listed mirror first, use a command such as `python addon.py --mirror https://www.streameast.ga`. Other working mirrors still contribute choices.
- If the port is busy, use `python addon.py --port PORT` with a free port and install the manifest URL printed on startup.
- Games may appear before feeds go live. The add-on omits games marked Premium-only and skips protected or unsupported feeds.
- `catalog.py` reads the public schedule and `provider.py` resolves the free choices. `native.cjs` accepts only the verified version of the site's native HLS client.
- The native playlists can reference image-wrapped video packets. `playback.py` restores MPEG-TS and `addon.py` serves local HLS URLs. Video stays in memory without transcoding or recording. This is why the service must remain running.

## Verify changes

Run `python -m unittest discover -v` for offline parser, media and HTTP tests and `node --check native.cjs` for JavaScript syntax. Use only streams you have permission to watch.
