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
        if (!response.ok) {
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

  let active;
  const finish = (id, data) => StreamEastResult.finish(id, data);
  window.onerror = window.onunhandledrejection = () => finish(0, null);
  window.openFeed = config => window.seEsMain(config, (url, Loader, error) => {
    if (error || !url) return finish(0, null);
    window.loadPlaylist = (id, url, master) => {
      try {
        if (active) active.destroy();
        const Reader = Loader || PlaylistLoader;
        active = new Reader({ loader: PlaylistLoader });
        active.load({ url, type: master ? "manifest" : "level", responseType: "text" }, {}, {
          onSuccess: ({ data }) => finish(id, typeof data === "string" ? data : null),
          onError: () => finish(id, null),
          onTimeout: () => finish(id, null)
        });
      } catch {
        finish(id, null);
      }
    };
    finish(0, url);
  });
})();
