import vue from '@vitejs/plugin-vue'
import { defineConfig } from 'vite'
export default defineConfig({plugins:[vue({template:{transformAssetUrls:false}})],build:{rollupOptions:{output:{entryFileNames:'app.js',assetFileNames:'app[extname]'}}}})
