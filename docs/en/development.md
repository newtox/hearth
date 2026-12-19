# Development

[Deutsch](../de/entwicklung.md) · [All docs](../README.md)

Requirements: Rust, Node 22, Docker.

```sh
docker compose up -d
cp .env.example server/.env
cd web && npm install && npm run build
cd ../server && cargo run --release
```

The app runs at http://localhost:8080 and creates its tables on start. For hot reload, keep the server running and start `npm run dev` in `web`. The dev server forwards the API, uploads and the WebSocket to `http://127.0.0.1:8080`. Set `HEARTH_SERVER` to use another server, e.g. `HEARTH_SERVER=https://chat.example.com npm run dev`.

## Layout

- `server/` Rust backend: Axum, WebSocket gateway, PostgreSQL through sqlx, migrations in `server/migrations`
- `web/` Svelte 5 interface, texts in `web/src/lib/lang/` (`de.ts`, `en.ts`, `da.ts`, one key per text such as `chat_delete_message`, checked by `python3 scripts/check_i18n.py`)
- `web/src-tauri/` Tauri 2 shell for the apps
- `deploy/` stack for servers
- `.github/workflows/image.yml` server image, `.github/workflows/apps.yml` apps and releases

## Tests

```sh
pip install requests websockets
python3 scripts/smoke.py http://127.0.0.1:8080
```


Password reset by email: `pip install aiosmtpd`, start `python3 scripts/mock_smtp.py`, run the server with `PUBLIC_URL=http://127.0.0.1:8080 SMTP_HOST=127.0.0.1 SMTP_PORT=2525 SMTP_TLS=none SMTP_FROM=chat@example.com`, then `python3 scripts/password_reset.py`.
