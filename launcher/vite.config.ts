import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import type { Plugin } from 'vite';

// Dev only: VIKIT_PREVIEW_CONFIG=<path to a LauncherConfig JSON> replaces the browser preview's sample library.
function previewConfig(): Plugin {
  return {
    name: 'vikit-preview-config',
    configureServer(server) {
      server.middlewares.use('/__preview-config.json', (_req, res) => {
        const file = process.env.VIKIT_PREVIEW_CONFIG;
        if (!file) { res.statusCode = 404; res.end(); return; }
        res.setHeader('Content-Type', 'application/json');
        res.end(readFileSync(file));
      });
    },
  };
}

export default defineConfig({
  plugins: [react(), previewConfig()],
  clearScreen: false,
  cacheDir: process.env.VIKIT_VITE_CACHE_DIR || 'node_modules/.vite',
  server: {
    port: 1420,
    strictPort: true,
  },
  envPrefix: ['VITE_', 'TAURI_'],
  build: {
    target: 'es2022',
    sourcemap: false,
    chunkSizeWarningLimit: 900,
  },
});
