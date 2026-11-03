// Build every add-on's pages, then give them their plain names.
import { execSync } from "node:child_process";
import { renameSync, existsSync } from "node:fs";
for (const id of (process.env.ONLY ? process.env.ONLY.split(",") : ["keyboard", "cursors", "nowplaying", "mictools", "appvolume", "rooms"]).filter((id) => existsSync(`addon-${id}.html`))) {
  execSync("npx vite build -c vite.addon.config.ts", { stdio: "inherit", env: { ...process.env, ADDON: id } });
  const out = `../../addons/${id}/ui`;
  if (existsSync(`${out}/addon-${id}.html`)) renameSync(`${out}/addon-${id}.html`, `${out}/index.html`);
  if (existsSync(`${out}/addon-${id}-island.html`)) renameSync(`${out}/addon-${id}-island.html`, `${out}/island.html`);
}
