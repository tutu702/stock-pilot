import { defineConfig, loadEnv } from 'vite';
import react from '@vitejs/plugin-react';

// https://vitejs.dev/config/
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), '');
  const backendUrl = env.VITE_BACKEND_URL ?? 'http://localhost:3702';

  return {
    plugins: [react()],
    server: {
      port: Number(env.VITE_PORT) || 5173,
      strictPort: true,
      // Proxy /api/* → backend so the SPA can use relative URLs.
      proxy: {
        // ⚠️ 顺序有意义 —— Vite 取**第一个**匹配的前缀。`/api/v1/ws` 必须
        // 排在 `/api` 前面, 否则 WebSocket 会被普通 HTTP 代理吃掉。
        '/api/v1/ws': {
          target: backendUrl.replace(/^http/, 'ws'),
          ws: true,
          changeOrigin: true,
        },
        '/api': {
          target: backendUrl,
          changeOrigin: true,
          secure: false,
        },
      },
    },
    build: {
      outDir: 'dist',
      sourcemap: mode !== 'production',
      rollupOptions: {
        output: {
          manualChunks: {
            react: ['react', 'react-dom', 'react-router-dom'],
            query: ['@tanstack/react-query'],
            state: ['zustand'],
          },
        },
      },
    },
    test: {
      globals: true,
      environment: 'jsdom',
      setupFiles: ['./src/test/setup.ts'],
      include: ['src/**/*.{test,spec}.{ts,tsx}'],
      // Playwright spec files live in `tests/` and run via `pnpm visual`,
      // never under vitest. Excluding the dir avoids the
      // "Cannot find module '@playwright/test'" misfire.
      exclude: ['node_modules', 'dist', 'tests'],
    },
  };
});
