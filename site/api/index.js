// Vercel entry point. Every request is rewritten here (see vercel.json) and
// handled by the same code as `npm start`. Configuration comes only from the
// project's environment variables; nothing secret lives in the repository.
import { createServer, loadConfig } from '../lib/server.mjs';

let handler;

export default function handle(req, res) {
  if (!handler) {
    try {
      handler = createServer(loadConfig()).handler;
    } catch (e) {
      res.statusCode = 500;
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ error: 'site is not configured' }));
      return;
    }
  }
  return handler(req, res);
}