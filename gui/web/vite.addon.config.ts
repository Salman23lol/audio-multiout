import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { existsSync } from "node:fs";

// Builds one add-on's pages into ../../addons/<id>/ui. Usage:
//   ADDON=keyboard npx vite build -c vite.addon.config.ts
const id = process.env.ADDON ?? "keyboard";
const input: Record<string, string> = { index: `addon-${id}.html` };
if (existsSync(`addon-${id}-island.html`)) input.island = `addon-${id}-island.html`;
export default defineConfig({
  plugins: [react(), tailwindcss()],
  base: "./",
  build: { outDir: `../../addons/${id}/ui`, emptyOutDir: true, target: "es2022", rollupOptions: { input } },
});
