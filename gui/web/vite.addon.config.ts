import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Builds one add-on's page into ../../addons/<id>/ui. Usage:
//   ADDON=keyboard npx vite build -c vite.addon.config.ts
const id = process.env.ADDON ?? "keyboard";
export default defineConfig({
  plugins: [react(), tailwindcss()],
  base: "./",
  build: {
    outDir: `../../addons/${id}/ui`,
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: { input: { index: `addon-${id}.html` } },
  },
});
