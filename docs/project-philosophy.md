# StreamEast for Stremio

<!-- BEGIN philosophy-brief -->
Let viewers find and watch StreamEast channels in Stremio without interacting with the StreamEast website. Dynamically discover available mirrors and the servers each mirror offers for each channel.

Prioritize **Windows and Android phones**. Keep the design open to future support for Mac, iPhone, smart TVs and other platforms.

Keep the **add-on and helper as thin as possible**. StreamEast’s packaging requires some complexity. Beyond that, weigh added complexity against the improvement in playback stability.

## Design priorities

When goals conflict, favor the higher-ranked goal.

1. **Continuity** — Avoid stalls, skipped action and repeated footage. When a channel has multiple servers, use them to make necessary switches seamless or nearly so.
2. **Frictionless experience** — Minimize setup, manual choices and the need to intervene during playback.
3. **Resource efficiency** — Minimize CPU, memory, bandwidth and battery use, especially while idle. Keep backup traffic low.
4. **Self-sufficiency** — Prefer designs that work on the viewing device without a second device or dedicated cloud infrastructure.
5. **Resilience** — Adapt to changes at StreamEast and keep failures isolated so one broken mirror or provider leaves other sources usable.
6. **Responsiveness** — Keep browsing fast and minimize the time from selecting a channel to seeing video.
7. **Proximity to live** — Stay close to the live broadcast when possible. Accept extra delay when it prevents interruptions.
<!-- END philosophy-brief -->

[Playback](playback.md) · [Platforms](development.md) · [Closeout](closeout.md)
