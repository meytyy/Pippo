import { defineConfig } from "vite";
import { resolve } from "node:path";

// Tiny pages, no framework: the overlay, the settings/onboarding window and the update popup.
export default defineConfig({
  root: "ui",
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: {
    outDir: "../dist",
    emptyOutDir: true,
    target: ["safari15", "chrome110"],
    rollupOptions: {
      input: {
        overlay: resolve(__dirname, "ui/overlay.html"),
        settings: resolve(__dirname, "ui/settings.html"),
        update: resolve(__dirname, "ui/update.html"),
      },
    },
  },
});
