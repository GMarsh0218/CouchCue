const { spawnSync } = require('node:child_process');
const { copyFileSync } = require('node:fs');
const { join, resolve } = require('node:path');

const root = resolve(__dirname, '..');
const mode = process.argv[2] || 'run';
const extraArgs = process.argv.slice(3);

function runCargo(args) {
  const result = spawnSync('cargo', args, { cwd: root, stdio: 'inherit', shell: false });
  if (result.error) {
    console.error(`Could not run cargo (${result.error.message}). Install Rust from https://rustup.rs.`);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status || 1);
}

if (mode === 'run') {
  runCargo(['run', '-p', 'couch-cue-desktop', '--', '--open', ...extraArgs]);
} else if (mode === 'server') {
  runCargo(['run', '--release', '-p', 'couch-core', '--bin', 'couch-server', '--', ...extraArgs]);
} else if (mode === 'build') {
  runCargo(['build', '--release', '-p', 'couch-cue-desktop']);
  const exeName = process.platform === 'win32' ? 'couch-cue.exe' : 'couch-cue';
  const targetName = process.platform === 'win32' ? 'Couch Cue.exe' : 'couch-cue';
  const built = join(root, 'target', 'release', exeName);
  const dest = join(root, targetName);
  try {
    copyFileSync(built, dest);
    console.log(`Desktop app built: ${dest}`);
  } catch (error) {
    if (['EBUSY', 'EPERM'].includes(error.code)) {
      console.error(`Could not replace ${targetName} (${error.code}). Right-click the Couch Cue tray icon, choose "Quit Couch Cue", wait for it to exit, then rebuild.`);
    } else {
      console.error(error);
    }
    process.exit(1);
  }
} else if (mode === 'test') {
  runCargo(['test', '--workspace']);
} else {
  console.error(`Unknown desktop command: ${mode}`);
  process.exit(1);
}
