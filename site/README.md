# Audio Chill website and update API

A small, dependency-free Node.js (>= 18) server. It serves the landing page and
the API the app and its add-ons use. The release files themselves live on the
release server configured in `PROD_VPS_URL`; this site proxies them, so that
address never reaches a client.

## Run

```sh
cp .env.example .env   # fill in the real values; never commit .env
# load .env into the environment (e.g. systemd EnvironmentFile=, docker --env-file)
npm start
npm test               # node --test test.mjs
```

## Configuration (environment only)

| Variable          | Required | Meaning |
|-------------------|----------|---------|
| `PROD_VPS_URL`    | yes      | Base URL of the release server (Prod-Cloud-style API). Kept secret. |
| `MIRROR_URLS`     | no       | Comma-separated backup mirrors with the same API, tried in order. |
| `PUBLISHER`       | no       | Publisher slug, default `salman`. |
| `PORT`            | no       | Listen port, default `8080`. |
| `PUBLIC_BASE_URL` | no       | This site's public URL, used for absolute download links. |

## Endpoints

- `GET /api/update?app=<name>&version=<current>` â€” `{app, current, latest,
  update_available, files:[{name,size,sha256,url,mirrors}], published_at}`.
  `url` is this site's `/api/download/<app>/<file>`. Upstream `latest` is cached 60 s.
- `GET|HEAD /api/download/<app>/<file>` â€” streams the file (Content-Length,
  Content-Disposition and X-Sha256 passed through; Range is not supported, the whole file is always sent). `?mirror=N` prefers
  mirror N.
- `GET /api/download?app=<name>&kind=setup|msi|portable` â€” newest file of that kind.
- `GET /api/catalog` â€” the add-on catalog (`catalog.json` of `chill-addons`).
- `GET /api/health` â€” `{ok, upstream: "ok"|"down", mirrors: n}`.
- Back-compat: `GET /api/apps/get/<publisher>/<app>/latest` and
  `/api/apps/get/<publisher>/<app>/download/<file>`, with URLs rewritten to this site.

Errors are always a generic `{"error": "..."}`; upstream addresses never appear.

## Backup / mirror system

Every upstream read (release metadata and file downloads) tries the release
server first; on a network error or 5xx it tries each `MIRROR_URLS` entry in
order. A mirror is any host that serves the same
`/api/apps/get/<publisher>/<app>/{latest,download/<file>}` API. Clients always
verify the SHA-256 published with each file, so a mirror cannot substitute
different bytes.

## The app side

The desktop app reads this site's URL from `AUDIO_CHILL_SITE_URL` at **build
time** (see `gui/src-tauri/src/endpoints.rs`; `AUDIO_CHILL_API` overrides it at
run time for testing). Deploy this site and set that variable before shipping.
