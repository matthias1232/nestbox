import { defineConfig } from 'vite';
import solid from 'vite-plugin-solid';

// The terminal and the remote desktop are large, static dependencies that most
// screens never touch. Splitting them from the console's own code keeps one
// chunk from carrying every screen's weight, and keeps the build's chunk-size
// warning meaningful instead of permanent.
export default defineConfig({
  plugins: [solid()],
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes('node_modules/solid-js')) return 'solid';
          if (id.includes('node_modules/@xterm/')) return 'xterm';
          if (id.includes('node_modules/@novnc/')) return 'novnc';
          // The reusable UI and the screens are separate chunks. The shell and
          // the home screen stay in the entry chunk, so the first paint does not
          // wait for a screen nobody has opened.
          if (id.includes('/src/components/')) return 'ui';
          const feature = id.match(/\/src\/features\/([^/]+)\//);
          if (!feature || feature[1] === 'shell' || feature[1] === 'home') return undefined;
          // Three groups, so no single chunk carries every screen. The groups
          // follow the screens people open together: a sandbox and its Workbox,
          // then the security views, then everything configured once.
          if (['sandboxes', 'workbox', 'chats'].includes(feature[1])) return 'screens-runtime';
          if (['models', 'policies', 'traffic', 'privacy', 'master', 'usage', 'live', 'logs'].includes(feature[1])) return 'screens-observe';
          return 'screens-setup';
        },
      },
    },
  },
});
