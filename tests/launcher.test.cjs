const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { join } = require('node:path');
const { readFileSync } = require('node:fs');
const vm = require('node:vm');
const { EventEmitter } = require('node:events');
const { selectPython, bootstrapPython } = require('../scripts/python.cjs');
const root = join(__dirname, '..');

test('explicit interpreter override wins for setup and launch', () => {
  const env = { COUCH_PYTHON: 'custom-python' };
  assert.equal(selectPython(env, 'win32', () => true), 'custom-python');
  assert.equal(bootstrapPython(env, 'win32', () => true), 'custom-python');
});

test('launcher uses only app-local runtime, with actionable absence', () => {
  assert.match(selectPython({}, 'win32', () => true), /\.venv[\\/]Scripts[\\/]python.exe$/);
  assert.match(selectPython({}, 'linux', () => true), /\.venv[\\/]bin[\\/]python$/);
  assert.equal(selectPython({}, 'win32', () => false), null);
});

test('missing override executable fails clearly', () => {
  const result = spawnSync(process.execPath, ['scripts/python.cjs', 'server.py'], {
    cwd: root, env: { ...process.env, COUCH_PYTHON: join(root, 'missing-python-for-test') }, encoding: 'utf8', windowsHide: true,
  });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Could not start Python/);
  assert.match(result.stderr, /setup-python\.cjs/);
});

test('missing libtorrent warns but still launches catalog and inbox', () => {
  const warnings = [];
  const starts = [];
  const context = {
    require(name) {
      if (name === 'node:child_process') return {
        spawnSync: () => ({ status: 1, stderr: 'No module named libtorrent' }),
        spawn: (python, args) => { starts.push([python, args]); return new EventEmitter(); },
      };
      return require(name);
    },
    module: { exports: {} }, __dirname: join(root, 'scripts'),
    process: { env: { COUCH_PYTHON: 'working-python' }, argv: [], platform: 'win32' },
    console: { error: message => warnings.push(message) },
  };
  vm.runInNewContext(readFileSync(join(root, 'scripts/python.cjs'), 'utf8'), context);
  context.module.exports.main(['server.py']);
  assert.equal(starts.length, 1);
  assert.equal(starts[0][0], 'working-python');
  assert.equal(starts[0][1][0], 'server.py');
  assert.match(warnings.join('\n'), /catalog and inbox/);
  assert.match(warnings.join('\n'), /setup-python\.cjs/);
});

for (const input of ['', 'unrecognized\nshutdown\n']) {
  test(`tray pipe ${input ? 'shutdown command' : 'EOF'} stops server through event`, { skip: !selectPython() }, () => {
    const script = `import runpy,sys,types
sys.path.insert(0, 'scripts')
stub=types.ModuleType('server')
def main(on_ready, stop_event):
    assert stop_event.wait(3), 'shutdown event not signaled'
    print('graceful shutdown event received')
stub.main=main
sys.modules['server']=stub
runpy.run_path('scripts/tray_server.py', run_name='__main__')`;
    const result = spawnSync(selectPython(), ['-c', script], { cwd: root, input, encoding: 'utf8', windowsHide: true, timeout: 6000 });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /graceful shutdown event received/);
  });
}
