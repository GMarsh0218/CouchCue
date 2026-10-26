// Explicit setup only: ordinary launches validate dependencies and never install.
const { spawnSync } = require('node:child_process');
const { join } = require('node:path');
const { existsSync } = require('node:fs');
const { bootstrapPython, selectPython, validatePython } = require('./python.cjs');
const root = join(__dirname, '..');
function run(python, args) {
  const result = spawnSync(python, args, { cwd: root, stdio: 'inherit', windowsHide: true });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`Python setup failed (exit ${result.status}).`);
}
try {
  let python = selectPython();
  if (process.env.COUCH_PYTHON) {
    if (!validatePython(python)) throw new Error('Install requirements.txt into your COUCH_PYTHON environment, or unset COUCH_PYTHON to use app-local setup.');
  } else {
    const venv = join(root, '.venv');
    if (!existsSync(venv)) {
      const base = bootstrapPython();
      run(base, ['-c', 'import sys,struct; assert sys.version_info[:2] == (3,12) and struct.calcsize("P") == 8, "Setup requires CPython 3.12 x64"']);
      run(base, ['-m', 'venv', venv]);
    }
    python = selectPython();
    if (!python) throw new Error('The .venv folder is incomplete. Remove it and run setup again.');
    const check = spawnSync(python, [join(__dirname, 'check_runtime.py')], { cwd: root, windowsHide: true });
    if (check.status !== 0) run(python, ['-m', 'pip', 'install', '--only-binary=:all:', '-r', 'requirements.txt']);
  }
  run(python, [join(__dirname, 'check_runtime.py'), '--smoke']);
  console.log('Couch Cue Python ready: libtorrent 2.1.1 native session verified.');
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
