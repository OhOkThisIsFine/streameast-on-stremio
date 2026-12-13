# StreamEast for Stremio

<!-- BEGIN philosophy-brief -->
- Keep playback in Stremio. The viewer picks a game, the helper picks the feed. One card per game preserves simultaneous matchups.
- Return Watch Live immediately for a known live game eligible for free playback. Share background discovery with the player. Delay video downloads until playback so browsing stays cheap.
- Favor continuity over chasing the live edge. Match content before seamless switches because independent feeds can differ in time. Avoid parallel full streams and replaying action to refill the buffer.
- Keep Windows local and automatic. The helper follows Stremio, binds to loopback and preserves active playback across compatible updates. No cloud or browser dependency.
- Keep playback logic portable in Rust. Windows comes first. Leave both on-device and PC-hosted playback open for Android phones and tablets.
<!-- END philosophy-brief -->

[Playback and platform details](../README.md) · [Closeout](closeout.md)
