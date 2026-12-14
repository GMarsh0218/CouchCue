const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { join, resolve } = require('node:path');

test('Rune desktop crate unit, headless UI, and live backend tests pass', { timeout: 180000 }, () => {
  const root = resolve(__dirname, '..');
  const desktopDir = join(root, 'desktop');
  const result = spawnSync('cargo', ['test', '--', '--nocapture'], {
    cwd: desktopDir,
    encoding: 'utf8',
    env: {
      ...process.env,
      COUCH_PYTHON: process.env.COUCH_PYTHON || join(root, '.venv', process.platform === 'win32' ? 'Scripts/python.exe' : 'bin/python'),
    },
  });
  if (result.error) throw result.error;
  assert.equal(
    result.status,
    0,
    `cargo test failed (exit ${result.status}):\n${result.stdout}\n${result.stderr}`,
  );
});
