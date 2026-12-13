# StreamEast for Stremio

Browse live games and upcoming events from [StreamEast](https://gostreameast.link/) in Stremio Desktop. Open a game and choose **Watch Live**. The stream shows the event name, and the add-on selects a server automatically. Stremio plays the video itself. The add-on runs on the same computer and needs no browser, account cookies, FFmpeg installation or API key.

## Run on Windows

The Windows release uses a Rust launcher and playback worker. It needs Stremio Desktop and Node.js 26 on PATH for the site's pinned native player adapter. The two Rust executables are ready to run in a release package. Building from source also needs current stable Rust with the MSVC build tools and Windows SDK.

Unpack the Windows package and run this once in PowerShell from that directory. The same command in a source checkout builds the release first.

```powershell
.\Install-Stremio.ps1
```

Open **Stremio** as usual through its Start menu, taskbar or desktop shortcut. The launcher binds only to the local machine and follows the desktop process, including its tray lifetime. Opening the original executable directly or via a protocol link bypasses the shortcut. If Stremio replaces the shortcuts, run the installer again. Use `.\Install-Stremio.ps1 -Restore` to restore the original shortcuts.

### Updating without interrupting a game

The first migration from the Python launcher takes effect after **Quit** in the Stremio tray menu and one normal launch. Keep the existing manifest. The installer leaves an open game alone.

For future updates run the installer from the new package. It copies a separate worker into `%LOCALAPPDATA%\StreamEast-on-Stremio\releases` under its SHA-256 digest and switches the local release pointer atomically. The launcher checks the worker's hash and manifest before directing a new catalog, detail or stream lookup to it. A failed candidate leaves the working process in place. Use `.\Install-Stremio.ps1 -Rollback` to reselect the preceding Rust worker once a second release has been installed.

**Games opened on 2.1.0 or later pick up compatible playback updates automatically.** If a game was already playing on an older release, reopen it once and choose **Watch Live** to get a link that supports updates. You can also finish that game and use the new behavior on your next selection. Stremio can stay open.

The launcher handles the catalog on port 7000. The worker that gave Stremio its video link keeps the same local address. After a playlist or segment request, it checks the locally installed release. When the release changes, it verifies the binary and starts a replacement engine in the background. It transfers the chosen feed, playlist, timestamps, buffer timing and completed cached segments through private process pipes. The replacement needs no new listening port or catalog lookup. An unfinished download may need to be fetched again.

If playback advances during a transfer, the worker discards the stale copy and tries again with current state. A corrupt or incompatible update leaves the current stream running. Waiting for a quiet moment can delay the switch. An older release without this transfer protocol can still serve fresh lookups after a rollback. The new playback engine uses one additional local process per migrated channel. Each subsequent successful transfer replaces that process. Earlier catalog workers can stay available for cached links until Stremio quits. Changes to the launcher itself take effect on the next desktop start.

In [diagnostics](http://127.0.0.1:7000/diagnostics.json) check `playback[].engineVersion` for the code serving the game. The top-level version belongs to the catalog worker. `updating` indicates a transfer in progress. `liveUpdates` and `rejectedUpdates` count accepted and rejected transfers for that channel. `enginePid` identifies the process serving its media.

For manual operation the package also includes `Start StreamEast.cmd`. This starts a single worker without automatic release switching. Stop it with Ctrl+C.

## Install once

1. Open **Add-ons** in Stremio Desktop and choose **Add add-on**.
2. Paste `http://127.0.0.1:7000/manifest.json` and choose **Install**.
3. Find **StreamEast** on the home screen or in Discover under TV. Search for a team, league or sport. Each event has its own card, so if two NBA games are live, open the matchup you want and choose **Watch Live** on its details screen.

Stremio may sync the add-on entry to another device. The loopback address always points to the device playing the video. Run the service there, too, if that device supports it.

## How mirrors and servers work

Each catalog refresh reads the [current directory](https://gostreameast.link/). The add-on checks listed HTTPS StreamEast and TheStreamEast domains, including bare, www and numbered versions and common country suffixes. Multiple addresses that lead to the same site count once. The catalog combines games from the directory and mirror homepages, merges the sport menus and reads each shared sport page once with fallback. A game listed only on a secondary copy of a shared sport page can still be missed.

Once the schedule is loaded, opening a live game starts checking its free sources in the background. The helper returns **Watch Live** immediately using a local playback address. If you click while the lookup is running, the player waits for the first supported source. The details, button and player share one lookup. Browsing the catalog and loading posters do not start game discovery. Video downloads begin when you press play.

The button can appear before the helper knows whether a source works. If none is available, an early playback request fails and later stream requests omit the button. Reopen the game or refresh the schedule to try again. A new helper may need to load the schedule first if Stremio shows a cached card.

The helper groups matching paths, numbers and labels and deduplicates playlist URLs. If you start immediately, later results become backups without resetting the running feed. If discovery finishes before you start, the helper ranks the complete list as usual. A schedule refresh lets it recheck unplayed links.

If a server fails to supply a playable link, the add-on tries another mirror offering that choice. It keeps the remaining mirrors as backups for playlist and media failures. For a master playlist the add-on follows its first advertised rendition. It checks segment identity before using another mirror for an existing request.

## Automatic playback recovery

With multiple feeds, the add-on checks their playlists in parallel when playback starts. It favors more available video beyond the recommended live starting point and faster playlist responses. It tries the expected first segment of the highest-ranked feed and caches it for playback. If the segment fails validation or misses its deadline, the helper tries the next candidate. The initial ranking estimates resilience. It cannot predict outages or guarantee the highest resolution.

Stremio's bundled player started three segments from live in local tests. If those segments cover less than three HLS target durations and the playlist has enough history, the helper starts a little further behind live to absorb delivery gaps. It fetches one segment ahead and checks alternate playlists as you watch. The buffer expires after a full playlist window without segment requests.

- The helper compares occasional samples byte for byte, then uses local FFmpeg and FFprobe when available to compare sound, motion, encoding and timing. It checks your PATH and the Windows Stremio installation. Without those tools, identical segments can still establish a match.
- If a download stalls, a verified, time-aligned source can supply the segment. The helper refreshes that source alongside the active playlist. Both requests share a deadline, and the losing transfer is cancelled when possible. A complete playlist switch can keep decoder continuity when the content match, expected next segment and transport clock all agree.
- A playlist that falls behind by 1.5 target durations triggers a check. The add-on defers an independent cut if the current feed has more playable segments or the estimated buffer covers a half-target retry and measured recovery time. If the playlist or its newest segment is temporarily unavailable, the helper can keep the last good playlist. For a missing segment, it reserves the cost of retrying that segment as well as recovering on another feed. A healthy verified alternative can still take over immediately.
- If the broadcast fails, the helper checks backup playlists in parallel and tries replacement video one feed at a time. It skips windows that are still behind the next expected segment when a measured correspondence or program dates establish that boundary. Without a common timeline it uses the duration of the outgoing playlist still unseen, including any video held back at startup. At the live edge it tries the newest replacement segment even when the buffer is empty. This avoids replaying older clips to refill the buffer, but a feed with a different broadcast delay can still repeat or skip action. If playback advances while checking a replacement, the helper discards the outdated switch.
- For a different broadcast the helper marks the cut and shifts supported MPEG-TS audio, video and program clock timestamps together in memory. Segments that need no timestamp changes share their cached bytes with the HTTP response. Commentary or camera angles may change, and playback can still pause, skip or repeat action. If Stremio stops requesting the playlist or all feeds fail, reopen the game.

### Removing duplicated footage

On an emergency switch, the desktop helper compares the end of the last video segment with the beginning of the incoming one. It uses those two downloads only. A unique match needs both motion and sound over at least one second, tested in tenths of a second. It rejects ambiguous matches, static scenes and matches that would consume a whole clip.

For a confirmed partial overlap on H.264/AAC, the helper uses local FFmpeg with libx264 and FFprobe. It re-encodes video in the first replacement segment so it can start on a new keyframe, copies the retained AAC packets, and adjusts the playlist duration and program date. This uses extra CPU briefly. Subsequent segments keep their original encoding. If the tools are unavailable, the match is uncertain or the estimated buffer runs out, the helper keeps the ordinary switch. That can still repeat footage. The Android library currently uses the ordinary switch.

In [local diagnostics](http://127.0.0.1:7000/diagnostics.json), `overlapTrims` counts successful edits. `lastAlignment` reports the last decision, including `trimmed`, `seamless`, `unconfirmed`, `noBuffer` and `deadline`. `lastOverlapTrimSeconds` is the amount removed at the latest cut, or null if the helper kept the original segment.

### Bandwidth and diagnostics

In `lookups`, `waitingForSource` indicates that a player has requested the playlist before the first source is ready. Compare `firstSourceSeconds` with `allSourcesSeconds` to see how long source discovery took for a card. These times exclude the schedule lookup, Stremio's interface and the first video download.

When a live playlist fails, or a slow read puts the buffer at risk, the helper can retry the same feed once within the original deadline. It starts the retry early if waiting for the deadline would leave too little buffered video for the player's next reload and a replacement segment. It uses the playlist's target duration and measured transfer times to make that decision. A healthy, verified alternative can still take over immediately. The extra request fetches a playlist only. `playlistRetries`, `playlistRetryBytes` and `playlistRecoveries` count attempts, completed retry payload bytes and successful replacement reads. `playlistTimeouts`, `playlistReadFailures` and `playlistRewriteFailures` distinguish shared deadlines, failed reads and unusable playlist updates.

`lastHandoffSecondsAgo` measures time since the helper published the latest switch. `lastHandoffFromSource` and `activeSource` identify the previous and current feeds. `lastHandoffTailSeconds` is the duration of the segments following the first replacement in that playlist. Zero means the newest segment was selected. These measurements describe the helper's decision. They cannot establish how much action the viewer saw twice.

The helper budgets four bytes of optional comparison downloads per 188 bytes of unique MPEG-TS media served, about **2.13%**. That is one equal-size sample per 47 segments, shared across the alternatives. This design uses the [MPEG-TS header size](https://www.itu.int/epublications/publication/itu-t-j-1-2024-01-terms-definitions-and-acronyms-for-television-and-sound-transmission-and-integrated-broadband-cable-networks) as a yardstick. Matching can take several minutes. Playlist checks, recovery transfers, protocol overhead and an unused prefetched segment can add traffic beyond that budget.

Open [local diagnostics](http://127.0.0.1:7000/diagnostics.json) while the helper is running. Under `playback`, `activeSource` is the position in the deduplicated feed list. The report distinguishes aligned segment recoveries, seamless playlist switches and emergency switches. `lastHandoffGapSeconds` measures the interval between the last delivery on one feed and the first on the next. The interval includes normal spacing between requests. `lastHandoffShortfallSeconds` estimates how long delivery ran past the previously queued video. Zero means the estimated buffer covered the switch. Neither value measures what Stremio displayed. `lastHandoffReason` distinguishes a failed playlist reload (`playlist`), a stale playlist (`stalled`), a failed check of the newest segment (`liveEdge`) and a failed player request (`segment`). Use `deferredSwitches` for retries that avoided an immediate cut, `timestampCorrections` for clock adjustments within a source and `estimatedBufferSeconds` for estimated queued video. A timestamp adjustment cannot restore missing action or synchronize different camera feeds. The launcher aggregates playback counters across running versions. The report omits paths and private links.

## Options and availability

- To put a listed mirror first, start a worker with `.\streameast.exe --mirror https://www.streameast.ga`. Other working mirrors still contribute choices.
- For a different manual port, use `.\streameast.exe --port PORT` and install the URL printed on startup.
- Games may appear before feeds go live. The add-on omits games marked Premium-only and skips protected or unsupported feeds.
- `src/catalog.rs` merges schedules and `src/provider.rs` selects the free choices. The embedded `native.cjs` accepts only the verified version of the site's native player. Its Node process runs at link discovery and mirror resolution.
- `src/media.rs` validates media and restores image-wrapped MPEG-TS packets. `src/engine.rs` manages playback and asks `src/timing.rs` to adjust transport clocks. `src/splice.rs` handles confirmed overlap in memory.

## Android and verification

The portable Rust library builds independently of the desktop HTTP client and player resolver. A host supplies playlist and segment reads through `buffer::Loader`. The Android ARM64 check covers the core, including HLS recovery and exact matching. It does not produce an Android application. A standalone phone or tablet still needs platform networking, a compatible player resolver and an Android service. A PC-hosted version would need a separate opt-in HTTPS address usable by the phone and access controls. The Windows installation keeps loopback-only access.

From a source checkout, run `pwsh -File scripts/verify.ps1` for the full Windows suite. It uses PowerShell 7, the dependencies below and `uvx` for Ruff and ty. The source checkout includes the [design brief](docs/project-philosophy.md) and [release checklist](docs/closeout.md).

For distribution, use the binaries produced by the verification script. It remaps local build paths and checks tracked files and both executables for personal paths. A separate Cargo build can overwrite those binaries with copies containing the builder's profile path. Check the finished ZIP with `python scripts/check_paths.py <archive.zip>` before sharing it.

From a checkout run the following offline tests after fetching dependencies and installing the Android target.

```powershell
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --lib --no-default-features
cargo check --locked --lib --no-default-features --target aarch64-linux-android
node --check native.cjs
```

On Windows with Stremio, FFmpeg, and Python 3 installed, `cargo test --locked --test mpv -- --ignored --nocapture` drives the bundled mpv engine through a simulated outage using generated H.264 and AAC. It uses a separate local port with no real broadcast requests.

With FFmpeg, FFprobe and libx264, `cargo test --locked --release --test overlap -- --ignored --nocapture` generates independent feeds with one second of shared action. It checks the first retained picture, AAC packets, transport clocks, reloads and repeat reads.

`cargo test --locked --release --test upgrade` uses local test processes with generated segments. It checks that a single playback URL survives a concurrent read, successive updates, rejected builds and rollback, then loads the desktop executable with the transferred state.

The previous Python implementation remains available for comparisons and as a fallback. Its tests use `python -m unittest discover -v` with `requirements.txt` installed. The Rust installation needs no Python runtime. Use only streams you have permission to watch.
