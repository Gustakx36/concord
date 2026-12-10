import { defineConfig } from 'vite'
import preact from '@preact/preset-vite'

// Desenvolvimento: `npm run dev` com o concord-server rodando em localhost:8720.
export default defineConfig({
  plugins: [preact()],
  server: {
    port: 5173,
    proxy: {
      '/api': { target: 'http://localhost:8720', ws: true },
      '/install.ps1': 'http://localhost:8720',
      '/download': 'http://localhost:8720',
    },
  },
  build: {
    target: 'es2022',
    assetsDir: 'assets',
    sourcemap: false,
    chunkSizeWarningLimit: 200,
  },
  worker: { format: 'es' },
})
