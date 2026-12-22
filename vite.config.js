import { fileURLToPath } from 'node:url';
import { defineConfig, normalizePath } from 'vite';

// Cargo output alone is tens of thousands of files. Watching it stalls the first page load.
const unwatched = ['target', 'desktop-build', 'data']
  .map(name => `${normalizePath(fileURLToPath(new URL(name, import.meta.url)))}/`.toLowerCase());

export default defineConfig({
  // Nested routes such as /settings/folders need root-relative assets.
  base: '/',
  build: {
    rollupOptions: {
      input: { main: 'index.html' },
      output: {
        manualChunks(id) {
          if (id.includes('node_modules/react') || id.includes('node_modules/scheduler')) return 'react-vendor';
        },
      },
    },
  },
  server: {
    proxy: { '/api': 'http://127.0.0.1:8765' },
    watch: { ignored: path => unwatched.some(dir => `${normalizePath(path)}/`.toLowerCase().startsWith(dir)) },
  },
});
