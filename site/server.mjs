// Local / VPS entry: `npm start`. Vercel uses api/index.mjs instead.
export * from './lib/server.mjs';
import { createServer, loadConfig } from './lib/server.mjs';

if (process.argv[1] && import.meta.url.endsWith(process.argv[1].replace(/\\/g, '/').split('/').pop())) {
  let cfg;
  try { cfg = loadConfig(); } catch (e) { console.error(e.message); process.exit(1); }
  createServer(cfg).listen(cfg.port, () => console.log(`Audio Chill site listening on port ${cfg.port} (mirrors: ${cfg.mirrors.length})`));
}