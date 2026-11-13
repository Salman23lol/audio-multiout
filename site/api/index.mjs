// Vercel entry point: every request is routed here (see vercel.json) and
// handled by the same code as `npm start`. Configuration comes only from the
// project's environment variables (PROD_VPS_URL, MIRROR_URLS, PUBLISHER,
// PUBLIC_BASE_URL); nothing secret lives in the repository.
import { createServer, loadConfig } from '../lib/server.mjs';

let handler;
export default function (req, res) {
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

// Installers stream through this function; give it time and no body limit.
export const config = { maxDuration: 60, api: { bodyParser: false, responseLimit: false } };