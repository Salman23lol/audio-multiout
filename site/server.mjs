// Entry point. Locally / on a VPS: `npm start` listens on PORT.
// On Vercel this file is picked up as the server entry, so its default export
// is the request handler. Configuration comes only from environment variables.
export * from './lib/server.mjs';
import { createServer, loadConfig } from './lib/server.mjs';

let handler;
export default function handle(req, res) {
  if (!handler) {
    try {
      handler = createServer(loadConfig()).handler;
    } catch {
      res.statusCode = 500;
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ error: 'site is not configured' }));
      return;
    }
  }
  return handler(req, res);
}

const launched = process.argv[1] && process.argv[1].replace(/\\/g, '/').endsWith('/server.mjs')
  && !process.env.VERCEL;
if (launched) {
  let cfg;
  try { cfg = loadConfig(); } catch (e) { console.error(e.message); process.exit(1); }
  createServer(cfg).listen(cfg.port, () => console.log(`Audio Chill site listening on port ${cfg.port} (mirrors: ${cfg.mirrors.length})`));
}