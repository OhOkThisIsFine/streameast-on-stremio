# Playback

## Finding a game

The catalog combines games and sports from the [mirror directory](https://gostreameast.link/) and distinct HTTPS mirrors. It reads each shared sport page once with fallback, so it can miss a game listed only on another copy. Premium-only games and unsupported feeds are skipped.

Opening a live card starts a background lookup. **Watch Live** points to the local helper while it checks sources. Playback waits for the first supported feed. Later results become backups. If none work, reopen the game after the feed goes live.

The helper groups matching paths, numbers and labels, removes duplicate playlists and tries other mirrors for the same server. It uses the first rendition of a master playlist. For manual operation, `Start StreamEast.cmd` accepts `--mirror URL` to prefer a listed mirror or `--port PORT` to change the local port. Install the address it prints.

## Recovery

The helper ranks feeds by playable buffer and response time. It checks the first segment, fetches one segment ahead and monitors backup playlists. Optional comparison downloads cost up to four bytes per 188 unique MPEG-TS bytes served. Playlist checks, retries, recovery and unused prefetches add traffic.

An aligned backup can replace a stalled segment. Switching playlists without a cut requires matching content, the expected next segment and a continuous transport clock. Otherwise the helper can retry the current feed while the buffer lasts, or switch broadcasts and adjust MPEG-TS timestamps. Camera angles or commentary can change. Different broadcast delays can still skip or repeat footage.

On Windows, FFmpeg and FFprobe can compare motion and sound. For a confirmed partial H.264/AAC overlap, libx264 re-encodes the first replacement segment and the helper retains the matching AAC packet range. If tools, time or a reliable match are missing, playback uses an ordinary cut.

## Diagnostics

Open [local diagnostics](http://127.0.0.1:7000/diagnostics.json) while the helper runs.

- In `lookups`, compare `firstSourceSeconds` with `allSourcesSeconds`. These exclude schedule loading and video transfer.
- In `playback`, check `activeSource`, `lastHandoffFromSource`, `lastHandoffReason` and `lastAlignment`. `overlapTrims` counts successful edits.
- `lastHandoffGapSeconds` includes normal request spacing. `lastHandoffShortfallSeconds` estimates delivery time beyond the queued buffer. Neither measures what the viewer saw.

## Updates

Run the new installer as described in [setup](../README.md#setup). It stages a separate worker. The launcher checks its hash and manifest before sending new lookups to it. Use `.\Install-Stremio.ps1 -Rollback` to reselect the previous worker. The manual starter runs a single worker without automatic updates.

Since 2.1.0, the worker keeps the same local playback URL and transfers the feed, playlist, clocks and cached segments to a compatible replacement through private process pipes. If playback advances during transfer, it retries with fresh state. A failed transfer leaves the current stream running. The launcher itself updates on the next desktop start.

In diagnostics, `playback[].engineVersion` identifies the code serving the game. The top-level version belongs to the catalog worker. `updating` indicates a transfer in progress. `liveUpdates` and `rejectedUpdates` count accepted and rejected transfers.

For games opened before 2.1.0, reopen the game once. When migrating from the Python launcher, quit Stremio from the tray and relaunch from a configured shortcut. Keep the existing manifest. If Stremio replaces your shortcuts, run the installer again.
