const { mkdtemp, cp, writeFile, rm } = require('node:fs/promises');
const { tmpdir } = require('node:os');
const { join, resolve } = require('node:path');

async function main() {
  const { packager } = await import('@electron/packager');
  const root = resolve(__dirname, '..');
  const stage = await mkdtemp(join(tmpdir(), 'couch-cue-'));
  try {
    await cp(join(root, 'desktop'), join(stage, 'desktop'), { recursive: true });
    await cp(join(root, 'dist'), join(stage, 'dist'), { recursive: true });
    await writeFile(join(stage, 'package.json'), JSON.stringify({ name: 'couch-cue', version: require('../package.json').version, main: 'desktop/main.cjs' }));
    const paths = await packager({
      dir: stage, out: join(root, 'desktop-build'), name: 'Couch Cue',
      platform: 'win32', arch: 'x64', overwrite: true, asar: true,
      electronVersion: require('electron/package.json').version,
      icon: join(root, 'public/couch-cue.ico'),
      win32metadata: { ProductName: 'Couch Cue', FileDescription: 'Couch Cue React desktop app' },
    });
    console.log(`Desktop app built: ${paths[0]}`);
  } finally { await rm(stage, { recursive: true, force: true }); }
}
main().catch(error => {
  if (['EBUSY', 'EPERM', 'ENOTEMPTY'].includes(error.code)) {
    console.error(`Electron packaging could not replace the desktop build (${error.code}). Right-click the Couch Cue tray icon, choose "Quit Couch Cue", wait for it to exit, then rebuild.`);
    console.error(error.message);
  } else {
    console.error(error);
  }
  process.exitCode = 1;
});
