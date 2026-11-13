
## Updates, downloads and the release server

The app checks for updates through our website's update API
(`/api/update`), and fetches add-ons and installers through the same site
(see [`site/`](site/README.md)). The release files live on the release server
configured in `PROD_VPS_URL` (in the git-ignored `.env`, used by the website
and the release scripts only; the app never contains it).

- **`AUDIO_CHILL_SITE_URL`** (build time): the public URL of the website, baked
  into the app by `gui/src-tauri/src/endpoints.rs`. Set it when building a
  release; otherwise a placeholder default is used. `AUDIO_CHILL_API` overrides
  it at run time for testing.
- **Backup / mirrors:** the website fails over to each `MIRROR_URLS` entry when
  the release server errors; the app additionally falls back to a legacy host
  list in `endpoints.rs` for reads. Every installer and add-on download must
  match its published SHA-256 or it is refused.
