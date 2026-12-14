const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { resolve } = require('node:path');

test('Rune desktop crate unit, headless UI, and embedded Rust backend tests pass', { timeout: 180000 }, () => {
  const root = resolve(__dirname, '..');
  const result = spawnSync('cargo', ['test', '-p', 'couch-cue-desktop', '--', '--nocapture'], {
    cwd: root,
    encoding: 'utf8',
  });
  if (result.error) throw result.error;
  assert.equal(
    result.status,
    0,
    `cargo test failed (exit ${result.status}):\n${result.stdout}\n${result.stderr}`,
  );
});
