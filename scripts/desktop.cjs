const { spawn } = require('node:child_process');
const { copyFileSync, renameSync, rmSync } = require('node:fs');
const { join, resolve } = require('node:path');

const root = resolve(__dirname, '..');
const mode = process.argv[2] || 'run';
const extraArgs = process.argv.slice(3);

function runCargo(args, onSuccess) {
  const child = spawn('cargo', args, { cwd: root, stdio: 'inherit', shell: false });
  const start = Date.now();
  const timer = onSuccess && setInterval(() => {
    console.log(`Waiting for Cargo to finish the release build (${Math.round((Date.now() - start) / 1000)}s elapsed)...`);
  }, 15000);
  child.on('error', error => {
    console.error(`Could not run cargo (${error.message}). Install Rust from https://rustup.rs.`);
  });
  child.on('close', status => {
    clearInterval(timer);
    if (status !== 0) process.exitCode = status || 1;
    else onSuccess?.();
  });
}

if (mode === 'run') {
  runCargo(['run', '-p', 'couch-cue-desktop', '--', '--open', ...extraArgs]);
} else if (mode === 'server') {
  runCargo(['run', '--release', '-p', 'couch-core', '--bin', 'couch-server', '--', ...extraArgs]);
} else if (mode === 'build') {
  runCargo(['build', '--release', '-p', 'couch-cue-desktop'], installDesktop);
} else if (mode === 'test') {
  runCargo(['test', '--workspace']);
} else {
  console.error(`Unknown desktop command: ${mode}`);
  process.exit(1);
}

function installDesktop() {
  const exeName = process.platform === 'win32' ? 'couch-cue.exe' : 'couch-cue';
  const targetName = process.platform === 'win32' ? 'Couch Cue.exe' : 'couch-cue';
  const built = join(root, 'target', 'release', exeName);
  const dest = join(root, targetName);
  const staged = join(root, 'target', `install-${process.pid}-${exeName}`);
  try {
    copyFileSync(built, staged);
    try {
      renameSync(staged, dest);
    } catch (error) {
      // Windows permits moving a running image but blocks overwriting it.
      if (process.platform !== 'win32' || !['EBUSY', 'EPERM', 'EACCES'].includes(error.code)) throw error;
      const previous = join(root, 'target', 'previous-couch-cue.exe');
      renameSync(dest, previous);
      try {
        renameSync(staged, dest);
      } catch (installError) {
        renameSync(previous, dest);
        throw installError;
      }
      console.log('Quit Couch Cue from the tray and reopen it to use the new build.');
    }
    console.log(`Desktop app built: ${dest}`);
  } catch (error) {
    console.error(`Could not install ${targetName}: ${error.message}. Release available at ${built}`);
    process.exitCode = 1;
  } finally {
    rmSync(staged, { force: true });
  }
}
