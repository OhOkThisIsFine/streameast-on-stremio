// Run the pinned upstream player's native-HLS callback without a browser.
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");

const { library, config, origin, userAgent, timeoutMs } = JSON.parse(readFileSync(0, "utf8"));

const web = {
  crypto, TextEncoder, TextDecoder, URL, atob, btoa, performance, setTimeout,
  fetch(url, options) {
    if (url !== "https://hs.embedse.com/v/hs" || options.method !== "POST") {
      throw Error("Unexpected player request");
    }
    return fetch(url, {
      method: "POST", body: options.body, redirect: "error",
      headers: { "Content-Type": "text/plain", "User-Agent": userAgent, Origin: origin },
    });
  },
};
web.window = web;
web.playerConfig = config;
web.playerResult = (url, loader, error) => {
  process.stdout.write(JSON.stringify({ url, error }), () => process.exit());
};
// Bound both synchronous player execution and the wait for its asynchronous callback.
setTimeout(() => process.exit(1), timeoutMs);
runInNewContext(`${library}\n;window.seEsMain(window.playerConfig, window.playerResult);`, web, { timeout: timeoutMs });
