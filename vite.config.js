import { defineConfig } from 'vite';
export default defineConfig({
  base: './',
  build: { rollupOptions: { input: { main: 'index.html', tray: 'tray.html' } } },
  server: { proxy: { '/api': 'http://127.0.0.1:8765' } },
});
