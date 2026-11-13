import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { createHash } from 'node:crypto';
import { compareSemver, validApp, validVersion, validFile, rewriteUrls, createServer } from './server.mjs';

const listen = (srv) => new Promise((r) => srv.listen(0, '127.0.0.1', () => r(`http://127.0.0.1:${srv.address().port}`)));
const close = (srv) => new Promise((r) => srv.close(() => r()));

test('semver compare', () => {
  assert.equal(compareSemver('0.10.0', '0.9.0'), 1);
  assert.equal(compareSemver('0.9.0', '0.10.0'), -1);
  assert.equal(compareSemver('v1.2', '1.2.0'), 0);
  assert.equal(compareSemver('1.0.0-rc1', '1.0.0'), -1);
  assert.equal(compareSemver('1.0.0-rc.2', '1.0.0-rc.10'), -1);
  assert.equal(compareSemver('0.10.8', '0.10.6'), 1);
  assert.equal(compareSemver('garbage', '0.1.0'), -1);
});

test('input validation', () => {
  assert.ok(validApp('audio-multiout'));
  for (const a of ['', 'A', 'a/b', '..', 'a'.repeat(65), 'a_b', undefined]) assert.ok(!validApp(a), a);
  assert.ok(validVersion('0.10.6') && validVersion('v1.2.3-rc1') && validVersion(''));
  for (const v of ['abc', '1..2', '1.2.3; rm', '../1']) assert.ok(!validVersion(v), v);
  assert.ok(validFile('Audio.Chill_0.10.8_x64-setup.exe'));
  for (const f of ['../x', 'a/b', 'a\\b', '..', '.', '', 'x?y']) assert.ok(!validFile(f), f);
});

test('URL rewriting leaks no upstream host', () => {
  const v = { url: 'https://vps.example:7443/api/apps/get/salman/x/download/a.zip', list: ['https://mirror.example/p', 'see vps.example:7443 docs'], n: 3 };
  const out = rewriteUrls(v, ['https://vps.example:7443', 'https://mirror.example'], 'https://site.example', 'salman');
  const s = JSON.stringify(out);
  assert.ok(!s.includes('vps.example') && !s.includes('mirror.example'), s);
  assert.equal(out.url, 'https://site.example/api/apps/get/salman/x/download/a.zip');
  assert.equal(out.n, 3);
});

// ---- integration with stub upstreams ---------------------------------------
const BYTES = Buffer.from('hello installer');
const SHA = createHash('sha256').update(BYTES).digest('hex');
const CATALOG = Buffer.from(JSON.stringify({ addons: [{ id: 'keyboard', icon: 'https://PLACEHOLDER/x.png' }] }));
let primary, mirror, site, siteUrl, primaryUrl, mirrorUrl, primaryDown = false, mirrorHits = 0;

function stub(name) {
  return http.createServer((req, res) => {
    if (name === 'primary' && primaryDown) { res.writeHead(503); return res.end('down'); }
    if (name === 'mirror') mirrorHits++;
    const m = req.url.match(/^\/api\/apps\/get\/salman\/([^/]+)\/(latest|download\/(.+))$/);
    if (!m) { res.writeHead(404); return res.end(); }
    const [, app, , file] = m;
    if (app === 'nope') { res.writeHead(404, { 'content-type': 'application/json' }); return res.end('{"error":"unknown app"}'); }
    if (!file) {
      const files = app === 'chill-addons'
        ? [{ name: 'catalog.json', size: CATALOG.length, sha256: 'x' }]
        : [{ name: 'A_0.10.8_x64-setup.exe', size: BYTES.length, sha256: SHA.toUpperCase(), url: `${primaryUrl}/api/apps/get/salman/${app}/download/A_0.10.8_x64-setup.exe` }];
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ name: app, version: '0.10.8', files, published_at: '2026-11-13T00:00:00Z' }));
    }
    const f = decodeURIComponent(file);
    let body;
    if (f === 'catalog.json') body = Buffer.from(CATALOG.toString().replace('https://PLACEHOLDER', primaryUrl));
    else if (f === 'A_0.10.8_x64-setup.exe') body = BYTES;
    else { res.writeHead(404); return res.end(); }
    res.writeHead(200, { 'content-length': body.length, 'x-sha256': SHA, 'content-disposition': `attachment; filename="${f}"`, 'x-served-by': name });
    res.end(req.method === 'HEAD' ? undefined : body);
  });
}

before(async () => {
  primary = stub('primary'); mirror = stub('mirror');
  primaryUrl = await listen(primary); mirrorUrl = await listen(mirror);
  site = createServer({ upstream: primaryUrl, mirrors: ['http://127.0.0.1:1', mirrorUrl], publisher: 'salman', publicBase: 'https://site.example' }, { cacheMs: 0 });
  siteUrl = await listen(site);
});
after(async () => { await close(site); await close(primary); await close(mirror); });

const noLeak = (s) => { assert.ok(!s.includes(primaryUrl.replace('http://', '')) && !s.includes(mirrorUrl.replace('http://', '')), 'leak: ' + s); };

test('/api/update reports a newer version with site URLs only', async () => {
  const r = await fetch(`${siteUrl}/api/update?app=audio-multiout&version=0.10.6`);
  const t = await r.text(); noLeak(t);
  const j = JSON.parse(t);
  assert.equal(r.status, 200);
  assert.equal(j.update_available, true);
  assert.equal(j.latest, '0.10.8');
  assert.equal(j.files[0].sha256, SHA);
  assert.equal(j.files[0].url, 'https://site.example/api/download/audio-multiout/A_0.10.8_x64-setup.exe');
  assert.equal(j.files[0].mirrors.length, 2);
  const same = await (await fetch(`${siteUrl}/api/update?app=audio-multiout&version=0.10.8`)).json();
  assert.equal(same.update_available, false);
});

test('/api/update rejects bad input and maps unknown apps to 404', async () => {
  assert.equal((await fetch(`${siteUrl}/api/update?app=Bad_App`)).status, 400);
  assert.equal((await fetch(`${siteUrl}/api/update?app=audio-multiout&version=x.y`)).status, 400);
  assert.equal((await fetch(`${siteUrl}/api/update?app=nope`)).status, 404);
});

test('download proxies bytes and headers', async () => {
  const r = await fetch(`${siteUrl}/api/download/audio-multiout/A_0.10.8_x64-setup.exe`);
  assert.equal(r.status, 200);
  assert.equal(r.headers.get('x-sha256'), SHA);
  assert.equal(r.headers.get('content-length'), String(BYTES.length));
  assert.match(r.headers.get('content-disposition'), /attachment/);
  assert.deepEqual(Buffer.from(await r.arrayBuffer()), BYTES);
  assert.equal((await fetch(`${siteUrl}/api/download/audio-multiout/missing.exe`)).status, 404);
  assert.equal((await fetch(`${siteUrl}/api/download/audio-multiout/..%2Fx`)).status, 400);
});

test('back-compat routes rewrite URLs to our site', async () => {
  const r = await fetch(`${siteUrl}/api/apps/get/salman/audio-multiout/latest`);
  const t = await r.text(); noLeak(t);
  assert.match(JSON.parse(t).files[0].url, /^https:\/\/site\.example\/api\/apps\/get\/salman\//);
  const d = await fetch(`${siteUrl}/api/apps/get/salman/audio-multiout/download/A_0.10.8_x64-setup.exe`);
  assert.deepEqual(Buffer.from(await d.arrayBuffer()), BYTES);
});

test('catalog and health leak nothing', async () => {
  const c = await fetch(`${siteUrl}/api/catalog`); const ct = await c.text();
  assert.equal(c.status, 200); noLeak(ct);
  assert.equal(JSON.parse(ct).addons[0].id, 'keyboard');
  const h = await (await fetch(`${siteUrl}/api/health`)).text(); noLeak(h);
  assert.deepEqual(JSON.parse(h), { ok: true, upstream: 'ok', mirrors: 2 });
});

test('mirror failover when the primary answers 5xx', async () => {
  primaryDown = true; mirrorHits = 0;
  try {
    const r = await fetch(`${siteUrl}/api/download/audio-multiout/A_0.10.8_x64-setup.exe`);
    assert.equal(r.status, 200);
    assert.deepEqual(Buffer.from(await r.arrayBuffer()), BYTES);
    assert.ok(mirrorHits >= 1);
    const u = await fetch(`${siteUrl}/api/update?app=audio-multiout&version=0.1.0`);
    assert.equal(u.status, 200); noLeak(await u.text());
    const h = await (await fetch(`${siteUrl}/api/health`)).json();
    assert.equal(h.upstream, 'down');
  } finally { primaryDown = false; }
});

test('all upstreams down gives a generic 502', async () => {
  const s2 = createServer({ upstream: 'http://127.0.0.1:1', mirrors: [], publisher: 'salman', publicBase: '' }, { cacheMs: 0 });
  const u = await listen(s2);
  try {
    const r = await fetch(`${u}/api/download/audio-multiout/x.exe`);
    assert.equal(r.status, 502);
    assert.deepEqual(await r.json(), { error: 'release server unavailable' });
  } finally { await close(s2); }
});
