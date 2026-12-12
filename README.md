# StreamEast for Stremio

Browse live games and upcoming events from [StreamEast](https://gostreameast.link/) in Stremio Desktop. Pick a game and then a free broadcast. Stremio plays the video itself. The add-on runs on the same computer and needs no browser, account cookies, FFmpeg installation or API key.

## Run

Use Python 3.13 and Node.js 26 on your PATH. The only Python package is Pillow. From this folder, run

```sh
python -m pip install -r requirements.txt
python addon.py
```

On Windows, double-click **Start StreamEast.cmd** after setup. Keep the process running while watching. Close its window or press Ctrl+C to stop it. Start it again after restarting the computer. It listens on the loopback interface only.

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
