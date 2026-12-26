// Adapter for the player's HLS.js playlist loader. Only playlists use this
// context. Rust still validates every rendition and downloads media segments.
(() => {
  const host = "https://hs.embedse.com";
  const request = window.fetch.bind(window);
  window.fetch = (url, options = {}) => {
    const method = options.method || "GET";
    if (method === "GET" && new URL(url).origin === host) {
      return request(url, { ...options, credentials: "omit", redirect: "error" });
    }
    if (method !== "POST" || url !== host + "/v/hs") throw Error("Unexpected player request");
    return request(url, {
      method, body: options.body, credentials: "omit", redirect: "error",
      headers: { "Content-Type": "text/plain" }
    });
  };

  class PlaylistLoader {
    constructor() {
      this.stats = {};
      this.controller = new AbortController();
    }
    abort() { this.controller.abort(); }
    destroy() { this.abort(); }
    async load(context, config, callbacks) {
      try {
        const response = await window.fetch(context.url, { signal: this.controller.signal });
        // No range was requested. A partial response can look like a valid playlist.
        if (response.status !== 200) {
          callbacks.onError({ code: response.status }, context, response, this.stats);
          return;
        }
        const data = await response.text();
        callbacks.onSuccess({ url: response.url, data, code: response.status }, this.stats, context, response);
      } catch {
        callbacks.onError({ code: 0 }, context, null, this.stats);
      }
    }
  }

  const active = new Map();
  const finish = (id, data) => StreamEastResult.finish(id, data);
  window.cancelPlaylist = id => {
    const reader = active.get(id);
    active.delete(id);
    reader?.destroy();
  };
  window.onerror = window.onunhandledrejection = () => finish(0, null);
  window.openFeed = config => window.seEsMain(config, (url, Loader, error) => {
    if (error || !url) return finish(0, null);
    window.loadPlaylist = (id, url, master) => {
      const complete = data => {
        if (!active.has(id)) return;
        finish(id, data);
        window.cancelPlaylist(id);
      };
      try {
        const Reader = Loader || PlaylistLoader;
        active.set(id, null);
        const reader = new Reader({ loader: PlaylistLoader });
        active.set(id, reader);
        reader.load({ url, type: master ? "manifest" : "level", responseType: "text" }, {}, {
          onSuccess: ({ data }) => complete(typeof data === "string" ? data : null),
          onError: () => complete(null),
          onTimeout: () => complete(null)
        });
      } catch {
        complete(null);
      }
    };
    finish(0, url);
  });
})();
