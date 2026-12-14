const { spawnSync } = require('node:child_process');
const { copyFileSync } = require('node:fs');
const { join, resolve } = require('node:path');

const root = resolve(__dirname, '..');
const desktopDir = join(root, 'desktop');
const mode = process.argv[2] || 'run';

function runCargo(args) {
  const result = spawnSync('cargo', args, { cwd: desktopDir, stdio: 'inherit', shell: false });
  if (result.error) {
    console.error(`Could not run cargo (${result.error.message}). Install Rust from https://rustup.rs.`);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status || 1);
}

if (mode === 'run') {
  runCargo(['run', '--', '--open']);
} else if (mode === 'build') {
  runCargo(['build', '--release']);
  const exeName = process.platform === 'win32' ? 'couch-cue.exe' : 'couch-cue';
  const targetName = process.platform === 'win32' ? 'Couch Cue.exe' : 'couch-cue';
  const built = join(desktopDir, 'target', 'release', exeName);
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
  runCargo(['test']);
} else {
  console.error(`Unknown desktop command: ${mode}`);
  process.exit(1);
}
