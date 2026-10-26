// All launchers use the app-local runtime, unless explicitly overridden.
const { spawn, spawnSync } = require('node:child_process');
const { existsSync } = require('node:fs');
const { homedir } = require('node:os');
const { join } = require('node:path');
const root = join(__dirname, '..');
function selectPython(env = process.env, platform = process.platform, exists = existsSync) {
  if (env.COUCH_PYTHON) return env.COUCH_PYTHON;
  const local = join(root, '.venv', platform === 'win32' ? 'Scripts/python.exe' : 'bin/python');
  return exists(local) ? local : null;
}
function bootstrapPython(env = process.env, platform = process.platform, exists = existsSync) {
  if (env.COUCH_PYTHON) return env.COUCH_PYTHON;
  const bundled = join(homedir(), '.cache/codex-runtimes/codex-primary-runtime/dependencies/python/python.exe');
  return platform === 'win32' && exists(bundled) ? bundled : platform === 'win32' ? 'python' : 'python3';
}
function validatePython(python) {
  const result = spawnSync(python, [join(__dirname, 'check_runtime.py')], { cwd: root, encoding: 'utf8', windowsHide: true });
  if (result.status === 0) return true;
  console.error((result.stderr || result.error?.message || 'Python dependency validation failed.').trim());
  return false;
}
function main(args = process.argv.slice(2)) {
  const python = selectPython();
  if (!python) {
    console.error('Couch Cue requires libtorrent==2.1.1. Run node scripts/setup-python.cjs once (or Build-Tray.ps1 / Start.cmd). COUCH_PYTHON overrides must contain the same dependency.');
    process.exitCode = 1;
    return;
  }
  if (!validatePython(python)) {
    console.error('Downloads need libtorrent==2.1.1. Run node scripts/setup-python.cjs (or Build-Tray.ps1 / Start.cmd). Starting catalog and inbox with downloads unavailable.');
  }
  const child = spawn(python, args, { stdio: 'inherit', cwd: root, windowsHide: true });
  child.on('error', error => { console.error(`Could not start Python: ${error.message}`); process.exitCode = 1; });
  child.on('exit', code => { process.exitCode = code ?? 1; });
}
module.exports = { selectPython, bootstrapPython, validatePython, main };
if (require.main === module) main();
