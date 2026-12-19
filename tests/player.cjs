// Run the Android adapter offline with the same callbacks as the WebView.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const origin = "https://hs.embedse.com";
const master = origin + "/master.m3u8";
const level = origin + "/level.m3u8";

function player(Loader, fetch) {
  const window = { fetch, seEsMain: (_, callback) => callback(master, Loader, null) };
  const messages = [];
  const StreamEastResult = { finish: (id, data) => messages.push([id, data]) };
  runInNewContext(readFileSync("android/player.js", "utf8"), { window, URL, AbortController, StreamEastResult });
  window.openFeed({});
  assert.deepEqual(messages.shift(), [0, master]);
  return { window, messages };
}

test("use the supplied player loader for master, rendition and refresh", () => {
  const reads = [];
  let destroyed = 0;
  class Loader {
    constructor(config) { assert.equal(typeof config.loader, "function"); }
    load(context, _, callbacks) {
      reads.push([context.type, context.url]);
      if (reads.length === 3) callbacks.onError({ code: 403 });
      else callbacks.onSuccess({ data: "#EXTM3U" });
    }
    destroy() { destroyed++; }
  }
  const { window, messages } = player(Loader, () => assert.fail("unexpected direct playlist request"));
  window.loadPlaylist(1, master, true);
  window.loadPlaylist(2, level, false);
  window.loadPlaylist(3, level, false);
  assert.deepEqual(reads, [["manifest", master], ["level", level], ["level", level]]);
  assert.deepEqual(messages, [[1, "#EXTM3U"], [2, "#EXTM3U"], [3, null]]);
  assert.equal(destroyed, 3);
});

test("an independent retry can win without discarding the outstanding read", () => {
  const reads = [], destroyed = [];
  class Loader {
    load(_, __, callbacks) {
      this.index = reads.push(callbacks);
    }
    destroy() { destroyed.push(this.index); }
  }
  const { window, messages } = player(Loader, () => assert.fail("unexpected direct playlist request"));
  window.loadPlaylist(1, level, false);
  window.loadPlaylist(2, level, false);
  assert.deepEqual(destroyed, []);
  reads[1].onSuccess({ data: "retry" });
  assert.deepEqual(messages, [[2, "retry"]]);
  assert.deepEqual(destroyed, [2]);
  window.cancelPlaylist(1);
  reads[0].onSuccess({ data: "late" });
  assert.deepEqual(messages, [[2, "retry"]]);
  assert.deepEqual(destroyed, [2, 1]);
});

test("the base loader only reads playlists from the configured HTTPS host", async () => {
  const requests = [];
  const { window, messages } = player(null, async (url, options) => {
    requests.push([url, options.redirect, options.credentials]);
    return { ok: true, url, text: async () => "#EXTM3U" };
  });
  window.loadPlaylist(1, level, false);
  await new Promise(setImmediate);
  assert.deepEqual(messages, [[1, "#EXTM3U"]]);
  assert.deepEqual(requests, [[level, "error", "omit"]]);
  assert.throws(() => window.fetch("https://other.invalid/level.m3u8"));
  assert.throws(() => window.fetch(level, { method: "POST" }));
  assert.throws(() => window.fetch("http://hs.embedse.com/level.m3u8"));
});
