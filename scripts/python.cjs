// Prefer the bundled Windows CPython when present: MSYS Python may lack access
// to the Windows certificate store. TLS certificate verification stays enabled.
const { spawn } = require('node:child_process');
const { existsSync } = require('node:fs');
const { homedir } = require('node:os');
const { join } = require('node:path');
const bundled = join(homedir(), '.cache/codex-runtimes/codex-primary-runtime/dependencies/python/python.exe');
const python = process.env.COUCH_PYTHON || (process.platform === 'win32' && existsSync(bundled) ? bundled : process.platform === 'win32' ? 'python' : 'python3');
const child = spawn(python, process.argv.slice(2), { stdio: 'inherit', cwd: join(__dirname, '..') });
child.on('error', error => { console.error(`Could not start Python: ${error.message}. Install Python 3.10+ or set COUCH_PYTHON.`); process.exitCode = 1; });
child.on('exit', code => { process.exitCode = code ?? 1; });
