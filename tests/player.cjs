// Run both player adapters offline.
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const origin = "https://hs.embedse.com";
const master = origin + "/master.m3u8";
const level = origin + "/level.m3u8";

function desktop(library, stalled = false) {
  const timeoutMs = 10_000; // Advance the catalog socket budget without real I/O or waiting.
  const script = `
    const { mock } = require("node:test");
    mock.timers.enable({ apis: ["setTimeout"] });
    globalThis.fetch = () => new Promise(() => {});
    ${readFileSync("src/native.cjs", "utf8")}
    if (${stalled}) mock.timers.tick(${timeoutMs});
  `;
  return spawnSync(process.execPath, [
    "--permission", "--allow-net", "--disallow-code-generation-from-strings",
    "--input-type=commonjs", "--eval", script,
  ], {
    windowsHide: true,
    input: JSON.stringify({ library, config: { master }, timeoutMs }),
    encoding: "utf8",
  });
}

test("the desktop player returns a successful callback immediately", () => {
  const child = desktop("window.seEsMain = (config, done) => done(config.master, null, null);");
  assert.equal(child.status, 0, child.stderr);
  assert.deepEqual(JSON.parse(child.stdout), { url: master, error: null });
});

test("a stalled desktop player exits when its lookup budget expires", () => {
  const child = desktop(`window.seEsMain = () => window.fetch("${origin}/v/hs", { method: "POST" });`, true);
  assert.equal(child.stderr, "");
  assert.equal(child.status, 1);
  assert.equal(child.stdout, "");
});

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

test("the base loader rejects unsolicited partial playlists", async () => {
  const { window, messages } = player(null, async url => ({
    ok: true, status: 206, url, text: async () => "#EXTM3U\n#EXTINF:4,\n1.ts\n"
  }));
  window.loadPlaylist(1, level, false);
  await new Promise(setImmediate);
  assert.deepEqual(messages, [[1, null]]);
});

test("the base loader only reads playlists from the configured HTTPS host", async () => {
  const requests = [];
  const { window, messages } = player(null, async (url, options) => {
    requests.push([url, options.redirect, options.credentials]);
    return { ok: true, status: 200, url, text: async () => "#EXTM3U" };
  });
  window.loadPlaylist(1, level, false);
  await new Promise(setImmediate);
  assert.deepEqual(messages, [[1, "#EXTM3U"]]);
  assert.deepEqual(requests, [[level, "error", "omit"]]);
  assert.throws(() => window.fetch("https://other.invalid/level.m3u8"));
  assert.throws(() => window.fetch(level, { method: "POST" }));
  assert.throws(() => window.fetch("http://hs.embedse.com/level.m3u8"));
});
