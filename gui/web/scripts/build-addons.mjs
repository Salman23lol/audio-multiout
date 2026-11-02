// Build every add-on page, then rename addon-<id>.html to index.html.
import { execSync } from "node:child_process";
import { renameSync, existsSync } from "node:fs";
for (const id of ["keyboard", "cursors"]) {
  execSync("npx vite build -c vite.addon.config.ts", { stdio: "inherit", env: { ...process.env, ADDON: id } });
  const out = `../../addons/${id}/ui`;
  if (existsSync(`${out}/addon-${id}.html`)) renameSync(`${out}/addon-${id}.html`, `${out}/index.html`);
}
