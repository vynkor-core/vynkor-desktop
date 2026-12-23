# Vynkor account in the app

Settings → Account and the wizard's AI step offer «Vynkor AI»: sign in with Google and the
assistant works without an API key, paid by credits on the Vynkor server.

- **Server address**: `VYNKOR_CLOUD_URL` when the app starts, else `VYNKOR_CLOUD_URL` at build
  time, else `https://vynkor.win` (later `vynkor.dev`; the old `cloud.vynkor.win` still answers). An empty `VYNKOR_CLOUD_URL=` turns accounts off: the
  card says so and the wizard shows only «Own key» and «Local».
- **Sign-in**: app-core asks the server for a device code and opens the browser on
  `<server>/link?code=…`; the person signs in with Google and confirms; app-core polls and saves
  the token in `<kernel data dir>/desktop/account.json` (0600). The window never sees the token.
- **Balance**: `AccountGet` asks `<server>/api/me` (every 30 s while Settings is open, every 2 s
  while waiting for the browser). A token revoked on the site signs this computer out.
- **Plans and payment**: only on the site. The app shows the balance and opens `<server>/account`
  («Plans») or its top-ups, `<server>/account#topups` («Buy credits»: any amount, or a pack);
  it has no prices or plan names of its own. Under ≈ 25 answers left the card warns that the
  credits are running out.
- **Vynkor AI**: `AccountUseAi` is the usual cloud AI setup with base URL `<server>/v1`, the
  token as the key and model `vynkor-ai`; it needs a restart like any AI change.

To try the app against another server, start it with
`VYNKOR_CLOUD_URL=http://127.0.0.1:8787`. The server is not open source.
