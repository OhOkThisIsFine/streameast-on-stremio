# Playback

## Finding a game

The catalog combines games and sports from the [mirror directory](https://gostreameast.link/) and distinct HTTPS mirrors. It reads each shared sport page once with fallback, so it can miss a game listed only on another copy. Premium-only games and unsupported feeds are skipped.

On desktop, opening a live card starts a background lookup. If a free primary broadcast has no player on the game page, the helper checks its advertised link. Each desktop player lookup uses the same time budget as the Android player. Android waits for the first live playlist request and releases idle players when their media expires. For upcoming games, Android checks availability before offering the stream, releases the players and opens them again when playback starts.

If the directory and home pages list no games and every sport page fails, the helper keeps the last successful schedule. Android can still show that schedule during a background refresh. On desktop the failed browse request returns an error, but saved links can still use the cached games. A valid empty schedule can clear the list.

On all devices, a successful schedule refresh clears idle lookup results. Reopening a saved link for a listed game then uses the latest mirrors. Active games, previously advertised segments that have yet to expire and lookups in progress keep their players.

**Watch Live** points to the local helper. Playback waits for a playable feed. Later results become backups. During discovery or when several broadcasts are listed, the helper looks for a live playlist. If discovery finds just one broadcast, a finished playlist can play when its live mirrors are unavailable. If none work, reopen the game after the feed goes live.

For each game, the helper groups broadcasts by number and label, removes duplicate playlists and tries other mirrors for the same server. A player without a menu counts as the first broadcast. To reopen it, the helper uses the game page itself. It uses the first rendition of a master playlist. After a [Windows build](development.md#windows-build), run `target\windows-payload\streameast.exe` with Node.js 26 on PATH. Use `--mirror URL` to prefer a listed mirror or `--port PORT` to change the local port. Install the address it prints.

## Recovery

The helper ranks feeds by playable buffer and response time. It checks the first segment, fetches one segment ahead and monitors backup playlists. Optional comparison downloads cost up to four bytes per 188 unique MPEG-TS bytes served. Playlist checks, retries, recovery and unused prefetches add traffic.

An aligned backup can replace a stalled segment. A failed segment stops triggering a switch once the player receives it or advances past it. When returning to an earlier feed, the helper can use clips that were advertised but never delivered.

If a backup check fails or its playlist goes backwards, the helper remembers the last verified position. A backup or its mirror must offer new footage before it can take over at that position.

The helper can switch immediately when a backup matches the next clip or ends at the clip just played. If a previous match no longer lines up, the helper can retry the current feed while buffered video plays. If the cached clip URL fails, the helper can reload the backup playlist for a fresh URL. It checks alternate feeds before their mirrors. If no alternate feed can take over, the helper can try another mirror of the current feed. It checks the next clip, or the first available one if the playlist has moved past the last clip played. A live mirror that falls behind can catch up on a later check.

When switching mirrors, the helper keeps the previous links for matching clips until those clips expire. It can return to a previous playlist for new footage if the mirror stalls or a clip fails. A finished recording or a mirror that has fallen behind can supply a matching clip while the player stays on the live feed. For dated clips without sequence numbers, a trailing mirror must have a single match for the path, time, duration and discontinuity count.

When a playlist omits media sequence numbers, repeated uses of the same video URL get separate playback times. The helper matches the overlapping clips in order, including when one playlist fits entirely inside the other. If a date tag disappears, the same URLs, durations and discontinuity counts still identify that overlap. When the date returns, the helper compares it with the last observed date to recognize new footage at the same URLs. A lower discontinuity count or an overlap that only runs backwards signals older footage. Without dates or sequence numbers, a repeated run of identical clips can be indistinguishable from old footage.

Matching program dates and paths can identify the same clips after their signed links or video hosts change. On numbered feeds, a changed duration or conflicting program date for a shared clip invalidates the refresh. If dates disappear, the helper remembers known times and counts the duration of new footage. When dates return, it rejects footage that starts too early. An encoder discontinuity can restart that clock. If a date tag appears or disappears, the signature can change as long as the host, media path, number, duration and discontinuity count still match. A host change during that transition gives the clip a separate link and preserves the known time for its sequence number.

If a playlist adds older history, the helper leaves that history out of the player's next playlist. When the feed becomes a recording and the paths change, matching dates and durations at the end let the helper recognize the finish. Dates remembered from an earlier refresh can confirm that match. Elapsed time alone can rule out older footage.

When one mirror supplies sequence numbers and another omits them, the helper needs program dates to establish continuity. A dated overlap or exact continuation before an encoder break lets the helper carry the player's numbering through the break. Once a numbered mirror takes over, its own sequence numbers identify subsequent clips even if it stops sending dates.

If a live mirror has already dropped the next clip, the helper can resume from its first available clip. Without sequence numbers, it needs program dates on the same clock to confirm the gap.

When the current playlist ends, playback can continue on a live mirror that has newer footage and can serve the next clip. If both playlists provide program dates on the same timeline, the next clip's start must match the previous clip's end. This match lets the helper keep the playback clock through an encoder reset even if the clips have no sequence numbers or overlap. If a matching feed extends beyond the final clips, the helper lets the player finish those clips before switching. It temporarily removes the end and video-on-demand markers so the player keeps checking for the continuation. The next clip on a different feed must continue the playback clock.

Switching playlists without a cut requires matching content, the expected next segment and a continuous transport clock. The next clip can have a different duration from the one that just finished. A replacement for an existing clip must match its duration. Otherwise the helper can retry the current feed while the buffer lasts, or switch broadcasts and adjust MPEG-TS timestamps. Camera angles or commentary can change. Different broadcast delays can still skip or repeat footage.

The helper uses clip durations to keep the clock in order when parallel requests finish out of order. Integer playlist durations round to the nearest second (RFC 8216, section 4.3.2.1). Across several clips, those rounding errors can add up. The helper preserves the measured spacing within that range, but treats a difference as large as the shortest intervening clip as a reset. If an encoder resets while a clip is pending, the helper compares its timestamp with the clocks already measured on either side, even if the clip has left the playlist. The helper rejects a correction if it would reverse two pending clips or move a clip onto or past the fixed time of an already served clip or a replacement link. Once served, its playback time stays fixed.

After a broadcast switch, outstanding requests from the old broadcast can still establish their spacing without changing the new broadcast’s clock. A declared discontinuity keeps the two periods separate. The first download in each period establishes its clock, even if the playlist has already moved on. After a replacement, the first unchanged clip tells the helper whether the original encoder resumed or the replacement clock continued. When a reload moves a numbered clip to a different host, the old and new links keep the same playback time. If the playlist advances before the first download finishes, the helper remembers where the earlier clips belong until it receives a video timestamp or those links expire.

On desktop, FFmpeg and FFprobe can compare motion and sound. For a confirmed partial H.264/AAC overlap, libx264 re-encodes the first replacement segment and the helper retains the matching AAC packet range. If tools, time or a reliable match are missing, playback uses an ordinary cut.

## Diagnostics

Open [local diagnostics](http://127.0.0.1:7000/diagnostics.json) while the helper runs. On macOS, choose **StreamEast → Copy Add-on URL** and replace `manifest.json` with `diagnostics.json` to use the active port.

- On Android, the helper loads the schedule at startup. `games` counts the events in the last successful schedule. `catalogRequests` counts local catalog requests, excluding startup. A zero count after opening Discover means no catalog request reached this helper. Browsing returns the loaded schedule while refreshing it for the next visit.

- In `lookups`, compare `firstSourceSeconds` with `allSourcesSeconds`. These exclude schedule loading and video transfer.
- In `playback`, check `activeSource`, `lastHandoffFromSource`, `lastHandoffReason` and `lastAlignment`. `overlapTrims` counts successful edits.
- `lastHandoffGapSeconds` includes normal request spacing. `lastHandoffShortfallSeconds` estimates delivery time beyond the queued buffer. Neither measures what the viewer saw.

## Updates

The Windows installer stages a separate worker and private Node runtime for each build. The launcher checks the selected worker’s hash and manifest before sending new lookups to it. If the selected worker cannot start, the launcher tries the last worker that passed its manifest check, then the previous installation. A working fallback serves requests while the failed worker retries startup. Setup prefers the last worker the launcher successfully started as the fallback, after rechecking its hash.

Windows setup keeps older launchers until uninstall because copied or pinned shortcuts can still point to them. It cleans up unused worker directories separately.

Since 2.1.0, the worker keeps the same local playback URL and transfers the feed, playlist, clocks and cached segments to a compatible replacement through private process pipes. If playback advances during transfer, it retries with fresh state. The current stream stays with its worker if the transfer fails, an older playlist uses one local link for several playback positions, or a rollback target cannot preserve the playback state or handle HTTP HEAD requests without advancing playback. This includes transfers to or from older workers when a cached URL could belong to two different clips. The launcher itself updates on the next desktop start.

The helper waits for active playlist and media reads to finish before expiring playback. Each successful playlist response keeps the session available for another playlist window, even if the stream has stalled. If the player and the source have different windows, the longer one sets the session lifetime.

Two playback positions can share an upstream URL without sharing a cached download. If a mirror replaces one or both links, the original URL can still serve both positions until they expire. A verified feed switch can rename a clip without changing its position. The earlier playlist can still use that clip’s URL, even if the replacement feed uses a different link first and restores the old one on a later refresh. A retry or a later feed switch can reuse a completed download under any verified name for the same untrimmed clip and URL. This works even if an intervening feed used a different link or a backup was only just discovered. Those names keep access to that copy if the URL moves to a new position. If the playlist moves it back, fresh requests under any of those names can use it again. A signature refresh alone does not invalidate an in-flight download. The helper remembers earlier links through worker updates until the clip expires, so a stale mirror cannot reclaim a link that now points to a different clip.

The helper checks the full playlist from the primary or a current mirror, including clips held back during startup or not yet playable. For a trailing mirror it checks the matching clip before fetching it. If a playlist assigns a URL to a new position, a retry from that URL for an earlier position must match a known copy of the earlier clip. It remembers fingerprints of each delivered encoding and copies already cached before the URL moved, including copies from length checks. Downloads from an already reassigned URL cannot become trusted just because another link changes. This works even when the earlier position is still listed or the URL disappears from a later playlist. If a playlist refresh or a successful switch to a current mirror moves the URL back, new requests can use it again. An earlier request for that address still needs proof because it may contain the intervening clip. Other addresses keep working, and a fresh recovery request can use the returned address. A stale mirror or standby can still offer the old URL. A feed switch can reuse a known copy of the clip, but that does not prove the URL has moved back. Before fetching the first matching clip, the helper checks for URL moves on the incoming playlist. The new download cannot count as its own proof. The new name keeps the same check even after cache eviction.

An aligned mirror can supply the same clip with different encoding or packetization, even if the clip expires during the request. Only the reassigned URL needs an exact match. A new encoding at that address alone can still be rejected because it could be the newer clip. If a newly discovered mirror repeats the reassigned URL and fails that check, the helper tries the next mirror. A length check alone does not mark a clip delivered.

A request already in progress keeps its timestamp correction through expiry but cannot refill the cache with old footage. New requests for the expired clip fail. Expiry drops downloads from mirrors and verified standby feeds, including those used only for a late request or a length check. Other clips retain their own cached copies. The helper rechecks standby alignment before fetching another clip from that feed.

Once playback and previously advertised segments expire, the helper releases the sources and any replacement playback process. On all platforms, reopening the same playlist URL then starts a fresh source lookup and playback clock.

In diagnostics, `playback[].engineVersion` identifies the code serving the game. The top-level version belongs to the catalog worker. `updating` indicates a transfer in progress. `liveUpdates` and `rejectedUpdates` count accepted and rejected transfers.

Setup updates compatible Stremio shortcuts in your Start menu, on the desktop and on the taskbar. Repair and uninstall preserve custom arguments and links to similarly named programs. When you uninstall, a standard Stremio shortcut pinned after setup can point back to Stremio even if that location had no original shortcut. If Stremio replaces the managed shortcuts, rerun setup or open **StreamEast for Stremio** from the Start menu. Launching the original executable directly skips the helper.
