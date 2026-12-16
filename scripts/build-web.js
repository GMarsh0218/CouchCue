import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { build } from 'vite';

// Cargo watches dist recursively. Even identical rewrites trigger a release relink.
mkdirSync('desktop-build', { recursive: true });
const stage = mkdtempSync('desktop-build/web-');
try {
  await build({ build: { outDir: stage } });
  const entries = readdirSync(stage, { recursive: true });
  const previous = existsSync('dist') ? readdirSync('dist', { recursive: true }) : [];
  const files = new Set(entries);
  const unchanged = previous.length === entries.length && previous.every(name => {
    if (!files.has(name)) return false;
    const file = join(stage, name);
    const dest = join('dist', name);
    const directory = statSync(file).isDirectory();
    if (directory !== statSync(dest).isDirectory()) return false;
    return directory || readFileSync(file).equals(readFileSync(dest));
  });
  if (unchanged) {
    console.log('Web assets unchanged. Keeping the cached files in dist.');
  } else {
    mkdirSync('dist', { recursive: true });
    for (const name of readdirSync('dist')) {
      if (name !== '.git') rmSync(join('dist', name), { recursive: true, force: true });
    }
    cpSync(stage, 'dist', { recursive: true });
  }
} finally {
  rmSync(stage, { recursive: true, force: true });
}
