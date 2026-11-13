// Audio Chill website + update API. Dependency-free, Node >= 18.
//
// Config (environment only):
//   PROD_VPS_URL     required  base URL of the release store (never sent to clients)
//   MIRROR_URLS      optional  comma-separated backup mirrors with the same API
//   PUBLISHER        optional  default "salman"
//   PORT             optional  default 8080
//   PUBLIC_BASE_URL  optional  this site's public URL, for absolute links
import http from 'node:http';
import { readFile } from 'node:fs/promises';
import { Readable } from 'node:stream';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const APP_RE = /^[a-z0-9-]{1,64}$/;
export const VERSION_RE = /^v?\d{1,9}(\.\d{1,9}){0,3}([-+][0-9A-Za-z.-]{1,64})?$/;
export const FILE_RE = /^[A-Za-z0-9._ ()+-]{1,200}$/;

/* ---------------------------------------------------------------- semver */
function parseVer(v) {
  const s = String(v ?? '').trim().replace(/^v/i, '');
  const [core, ...rest] = s.split(/(?=[-+])/);
  const pre = rest.join('').startsWith('-') ? rest.join('').slice(1).split('+')[0] : '';
  const nums = core.split('.').map((p) => (/^\d+$/.test(p) ? Number(p) : NaN));
  if (nums.some(Number.isNaN)) return null;
  while (nums.length < 3) nums.push(0);
  return { nums, pre };
}
/** -1, 0, 1. Pre-release ranks below its release; unparsable ranks lowest. */
export function compareSemver(a, b) {
  const x = parseVer(a), y = parseVer(b);
  if (!x || !y) return x ? 1 : y ? -1 : 0;
  for (let i = 0; i < Math.max(x.nums.length, y.nums.length); i++) {
    const p = x.nums[i] ?? 0, q = y.nums[i] ?? 0;
    if (p !== q) return p > q ? 1 : -1;
  }
  if (x.pre === y.pre) return 0;
  if (!x.pre) return 1;
  if (!y.pre) return -1;
  const pa = x.pre.split('.'), pb = y.pre.split('.');
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    if (pa[i] === undefined) return -1;
    if (pb[i] === undefined) return 1;
    const na = /^\d+$/.test(pa[i]), nb = /^\d+$/.test(pb[i]);
    if (na && nb && +pa[i] !== +pb[i]) return +pa[i] > +pb[i] ? 1 : -1;
    if (na !== nb) return na ? -1 : 1;
    if (pa[i] !== pb[i]) return pa[i] > pb[i] ? 1 : -1;
  }
  return 0;
}

export const validApp = (a) => typeof a === 'string' && APP_RE.test(a);
export const validVersion = (v) => v === undefined || v === null || v === '' || (typeof v === 'string' && VERSION_RE.test(v));
export const validFile = (f) => typeof f === 'string' && FILE_RE.test(f) && !f.includes('..') && f !== '.';

/* ---------------------------------------------------------------- config */
const trimBase = (u) => String(u || '').trim().replace(/\/+$/, '');
export function loadConfig(env = process.env) {
  const upstream = trimBase(env.PROD_VPS_URL);
  if (!/^https?:\/\//.test(upstream)) throw new Error('PROD_VPS_URL is required (http(s) URL)');
  const mirrors = String(env.MIRROR_URLS || '').split(',').map(trimBase).filter((u) => /^https?:\/\//.test(u));
  const publisher = env.PUBLISHER && APP_RE.test(env.PUBLISHER) ? env.PUBLISHER : 'salman';
  return { upstream, mirrors, publisher, port: Number(env.PORT) || 8080, publicBase: trimBase(env.PUBLIC_BASE_URL) };
}

/* -------------------------------------------------------- URL rewriting */
/** Replace any upstream/mirror origin inside a JSON value with our site. */
export function rewriteUrls(value, hiddenBases, siteBase, publisher) {
  const origins = hiddenBases.map((b) => { try { return new URL(b).origin; } catch { return null; } }).filter(Boolean);
  const fix = (s) => {
    for (const o of origins) {
      if (s.startsWith(o)) return siteBase + s.slice(o.length);
    }
    // Strip host names appearing anywhere else in text
    for (const o of origins) if (s.includes(new URL(o).host)) return s.split(new URL(o).host).join('<hidden>');
    return s;
  };
  const walk = (v) => {
    if (typeof v === 'string') return fix(v);
    if (Array.isArray(v)) return v.map(walk);
    if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x)]));
    return v;
  };
  void publisher;
  return walk(value);
}

/* ------------------------------------------------------------- the app */
export function createServer(cfg, { cacheMs = 60_000, fetchImpl = globalThis.fetch } = {}) {
  const cache = new Map(); // app -> {at, data}
  const allBases = () => [cfg.upstream, ...cfg.mirrors];

  const siteBase = (req) => cfg.publicBase || `${req.headers['x-forwarded-proto'] || 'http'}://${req.headers['x-forwarded-host'] || req.headers.host || 'localhost'}`;

  async function upstreamLatest(app) {
    const hit = cache.get(app);
    if (hit && Date.now() - hit.at < cacheMs) return hit.data;
    let lastStatus = 502;
    for (const base of allBases()) {
      try {
        const r = await fetchImpl(`${base}/api/apps/get/${cfg.publisher}/${app}/latest`, { signal: AbortSignal.timeout(15000) });
        if (r.status === 404) { lastStatus = 404; break; }
        if (r.status >= 500) { lastStatus = 502; continue; }
        if (!r.ok) { lastStatus = 502; continue; }
        const data = { status: 200, body: await r.json() };
        cache.set(app, { at: Date.now(), data });
        return data;
      } catch { lastStatus = 502; }
    }
    const data = { status: lastStatus, body: null };
    if (lastStatus === 404) cache.set(app, { at: Date.now(), data });
    return data;
  }

  /** Open the file on the VPS, failing over to mirrors. Returns a Response or a status. */
  async function upstreamFile(app, file, method, range, prefer = 0) {
    let status = 502;
    let order = allBases();
    if (prefer > 0 && prefer <= cfg.mirrors.length) order = [cfg.mirrors[prefer - 1], ...order.filter((b) => b !== cfg.mirrors[prefer - 1])];
    for (const base of order) {
      try {
        // The release server stalls on Range requests, so none is forwarded;
        // clients always get the whole file (200) and verify its SHA-256.
        void range;
        const headers = {};
        const r = await fetchImpl(`${base}/api/apps/get/${cfg.publisher}/${app}/download/${encodeURIComponent(file)}`, { method, headers, redirect: 'follow', signal: AbortSignal.timeout(600_000) });
        if (r.status >= 500) { status = 502; try { await r.body?.cancel(); } catch {} continue; }
        return r;
      } catch { status = 502; }
    }
    return status;
  }

  const send = (res, code, obj, extra = {}) => {
    const body = JSON.stringify(obj);
    res.writeHead(code, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store', 'access-control-allow-origin': '*', ...extra });
    res.end(body);
  };
  const fail = (res, code, msg) => send(res, code, { error: msg });

  async function download(req, res, app, file, prefer = 0) {
    if (!validApp(app) || !validFile(file)) return fail(res, 400, 'bad app or file name');
    const method = req.method === 'HEAD' ? 'HEAD' : 'GET';
    const r = await upstreamFile(app, file, method, req.headers.range, prefer);
    if (typeof r === 'number') return fail(res, 502, 'release server unavailable');
    if (r.status === 404) return fail(res, 404, 'not found');
    if (!r.ok && r.status !== 206) return fail(res, r.status >= 400 && r.status < 500 ? r.status : 502, 'download failed');
    const h = { 'content-type': r.headers.get('content-type') || 'application/octet-stream', 'cache-control': 'no-store' };
    for (const k of ['content-length', 'x-sha256', 'etag', 'last-modified']) {
      const v = r.headers.get(k); if (v) h[k] = v;
    }
    h['content-disposition'] = r.headers.get('content-disposition') || `attachment; filename="${file.replace(/"/g, '')}"`;
    res.writeHead(r.status, h);
    if (method === 'HEAD' || !r.body) return res.end();
    Readable.fromWeb(r.body).on('error', () => res.destroy()).pipe(res);
  }

  async function update(req, res, q) {
    const app = q.get('app'), version = q.get('version') ?? '';
    if (!validApp(app) || !validVersion(version)) return fail(res, 400, 'bad app or version');
    const up = await upstreamLatest(app);
    if (up.status === 404) return fail(res, 404, 'unknown app');
    if (up.status !== 200) return fail(res, 502, 'release server unavailable');
    const base = siteBase(req), rel = up.body || {};
    const latest = String(rel.version || '');
    const files = (Array.isArray(rel.files) ? rel.files : []).filter((f) => validFile(f?.name)).map((f) => ({
      name: f.name, size: Number(f.size) || 0, sha256: typeof f.sha256 === 'string' ? f.sha256.toLowerCase() : null,
      url: `${base}/api/download/${app}/${encodeURIComponent(f.name)}`,
      mirrors: cfg.mirrors.map((_, i) => `${base}/api/download/${app}/${encodeURIComponent(f.name)}?mirror=${i + 1}`),
    }));
    send(res, 200, {
      app, current: version || null, latest,
      update_available: !!version && !!latest && compareSemver(latest, version) > 0,
      files, published_at: rel.published_at ?? null,
    });
  }

  async function catalog(req, res) {
    const up = await upstreamLatest('chill-addons');
    if (up.status !== 200) return fail(res, up.status === 404 ? 404 : 502, 'catalog unavailable');
    const f = (up.body.files || []).find((x) => x.name === 'catalog.json');
    if (!f) return fail(res, 404, 'catalog unavailable');
    const r = await upstreamFile('chill-addons', 'catalog.json', 'GET');
    if (typeof r === 'number' || !r.ok) return fail(res, 502, 'catalog unavailable');
    try {
      const data = await r.json();
      send(res, 200, rewriteUrls(data, allBases(), siteBase(req), cfg.publisher));
    } catch { fail(res, 502, 'catalog unavailable'); }
  }

  async function health(req, res) {
    let upstream = 'down';
    try {
      const r = await fetchImpl(`${cfg.upstream}/api/apps/get/${cfg.publisher}/audio-multiout/latest`, { signal: AbortSignal.timeout(10000) });
      if (r.status < 500) upstream = 'ok';
      try { await r.body?.cancel(); } catch {}
    } catch {}
    send(res, 200, { ok: true, upstream, mirrors: cfg.mirrors.length });
  }

  async function staticFile(res, name) {
    try {
      const body = await readFile(path.join(HERE, 'public', name));
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(body);
    } catch { fail(res, 404, 'not found'); }
  }

  async function handle(req, res) {
    const u = new URL(req.url, 'http://x');
    const p = u.pathname;
    if (req.method !== 'GET' && req.method !== 'HEAD') return fail(res, 405, 'method not allowed');
    let m;
    if (p === '/' || p === '/index.html') return staticFile(res, 'index.html');
    if (p === '/api/health') return health(req, res);
    if (p === '/api/update') return update(req, res, u.searchParams);
    if (p === '/api/catalog') return catalog(req, res);
    if (p === '/api/download') {
      // /api/download?app=x&kind=setup -> newest setup.exe of that app
      const app = u.searchParams.get('app'), kind = u.searchParams.get('kind') || 'setup';
      if (!validApp(app)) return fail(res, 400, 'bad app');
      const up = await upstreamLatest(app);
      if (up.status !== 200) return fail(res, up.status === 404 ? 404 : 502, 'release unavailable');
      const want = { setup: /-setup\.exe$/i, msi: /\.msi$/i, portable: /portable\.exe$/i }[kind];
      if (!want) return fail(res, 400, 'bad kind');
      const f = (up.body.files || []).find((x) => want.test(x?.name || ''));
      if (!f || !validFile(f.name)) return fail(res, 404, 'not found');
      return download(req, res, app, f.name);
    }
    if ((m = p.match(/^\/api\/download\/([^/]+)\/([^/]+)$/))) {
      return download(req, res, safeDecode(m[1]), safeDecode(m[2]), Number(u.searchParams.get('mirror')) || 0);
    }
    if ((m = p.match(/^\/api\/apps\/get\/([^/]+)\/([^/]+)\/latest$/))) {
      const [pub, app] = [safeDecode(m[1]), safeDecode(m[2])];
      if (pub !== cfg.publisher || !validApp(app)) return fail(res, 404, 'unknown app');
      const up = await upstreamLatest(app);
      if (up.status === 404) return fail(res, 404, 'unknown app');
      if (up.status !== 200) return fail(res, 502, 'release server unavailable');
      return send(res, 200, rewriteUrls(up.body, allBases(), siteBase(req), cfg.publisher));
    }
    if ((m = p.match(/^\/api\/apps\/get\/([^/]+)\/([^/]+)\/download\/([^/]+)$/))) {
      const [pub, app, file] = [safeDecode(m[1]), safeDecode(m[2]), safeDecode(m[3])];
      if (pub !== cfg.publisher) return fail(res, 404, 'unknown app');
      return download(req, res, app, file);
    }
    return fail(res, 404, 'not found');
  }

  const handler = (req, res) => {
    handle(req, res).catch(() => { if (!res.headersSent) fail(res, 500, 'internal error'); else res.destroy(); });
  };
  const server = http.createServer(handler);
  server.handler = handler;
  return server;
}

function safeDecode(s) { try { return decodeURIComponent(s); } catch { return ''; } }

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  let cfg;
  try { cfg = loadConfig(); } catch (e) { console.error(e.message); process.exit(1); }
  createServer(cfg).listen(cfg.port, () => console.log(`Audio Chill site listening on port ${cfg.port} (mirrors: ${cfg.mirrors.length})`));
}
