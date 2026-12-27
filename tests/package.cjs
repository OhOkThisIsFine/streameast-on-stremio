// Exercise the extracted package, even on a runner with Node preinstalled.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { join, dirname } = require('node:path');
const { createInterface } = require('node:readline');

async function check(version, arch) {
  assert.equal(process.arch, arch);
  assert.equal(process.version, 'v26.15.0');
  const worker = spawn(join(dirname(process.execPath), 'streameast'), ['--port', '0', '--parent-pipe'], {
    windowsHide: true,
    env: { ...process.env, PATH: '' },
    stdio: ['pipe', 'pipe', 'inherit']
  });
  const exited = once(worker, 'exit');
  try {
    const lines = createInterface({ input: worker.stdout });
    const [line] = await Promise.race([
      once(lines, 'line'),
      exited.then(() => { throw Error('Packaged helper exited before announcing its port'); })
    ]);
    assert.match(line, /^PORT \d+$/);
    const response = await fetch('http://127.0.0.1:' + line.slice(5) + '/manifest.json');
    assert.equal(response.status, 200);
    const manifest = await response.json();
    assert.equal(manifest.id, 'local.streameast.sports');
    assert.equal(manifest.version, version);
  } finally {
    worker.stdin.end();
    const [code] = await exited;
    assert.equal(code, 0);
  }
  console.log('Verified packaged helper', version, process.platform, arch);
}

check(...process.argv.slice(2)).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
