import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { version } from './package.json'

export default defineConfig({
  plugins: [
    vue({ features: { customElement: true } }),
    {
      name: 'version-workbench-assets',
      apply: 'build',
      // The classic scripts are copied from public/ without Vite file hashes.
      // The HTML and all of its dependencies must move forward together.
      transformIndexHtml(html) {
        return html.replace(
          /(?:src|href)="\/(?:desk\/[^"?#]+\.(?:js|css)|quantxzemo\.png|favicon\.ico)(?=")/g,
          (url) => url + '?v=' + version,
        )
      },
    },
  ],
  server: { proxy: { '/api': 'http://127.0.0.1:8787', '/health': 'http://127.0.0.1:8787' } },
  build: {
    target: 'es2022',
    rollupOptions: { input: ['index.html', 'research/index.html', 'lab/index.html'] },
  },
})
