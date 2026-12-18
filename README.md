# DbRust

Lightweight database desktop client (PostgreSQL, SQL Server, ClickHouse, Redis, MongoDB, SQLite) written in Rust (egui). A fast alternative to DBeaver.

## Features (MVP)
DBeaver-like layout: toolbar, Database Navigator, tabbed editors, status bar.
- Connect dialog, profile remembered; password optional in OS keyring (Secret Service / Keychain / Credential Manager)
- Navigator: connection → Schemas → schema → Tables/Views → columns (lazy loaded); right-click: Open / Generate SELECT
- SQL Editor tabs (Ctrl+] new, Ctrl+Enter execute), resizable results pane
- SQL syntax highlight; autocomplete for keywords, schemas, tables, columns, `alias.` (Ctrl+Space, ↑↓, Enter/Tab, Esc)
- Persistent: connection (named), open tabs + scripts, tree expand state, auto-reconnect on startup; Test Connection
- Table tabs (double-click): Properties (columns) and Data
- DBeaver-style data editor (Postgres, SQL Server, SQLite): edit cells in place, paste from Excel, add / duplicate / delete rows; changes stay pending until Save (one transaction) or Cancel; Ctrl+S, Ctrl+Z
- Paging (first / last with row count, page size, fetch more, fetch all), SQL filter bar with history, per-column filters, click-to-sort
- Grid / Text / Record views, value panel (pretty JSON), Copy as and Export: CSV, TSV, JSON, SQL INSERT, Markdown
- Drivers: PostgreSQL, SQL Server (TDS), ClickHouse (HTTP 8123), Redis (keys in navigator; editor runs commands one per line, e.g. `HGETALL user:1`), MongoDB (databases → collections; editor takes mongosh-style `db.users.find({"age": {"$gt": 30}})` or a JSON command; or connect by connection string `mongodb://user:pass@host:27017/` (password moved to OS keyring)), SQLite (open a `.db` file, Browse… via zenity/kdialog; ER diagram from foreign keys)
- Import connections from DBeaver (passwords decrypted)
- Appearance (⚙ in toolbar): System / Light / Dark theme and accent colour, remembered
- ER diagram per schema (right-click schema → ER Diagram): PK/FK, draggable tables, scroll to zoom

## Install
Arch Linux:
```sh
yay -S dbrust-bin   # prebuilt from GitHub releases
yay -S dbrust       # or build from source
```
macOS (Apple Silicon) and Linux builds: [Releases](https://github.com/edoaurahman/DbRust/releases).
The macOS app isn't notarized: right-click → Open the first time (or `xattr -dr com.apple.quarantine DbRust.app`).

## Run
```sh
cargo run --release -p dbrust
```

## macOS app bundle
```sh
scripts/build-app.sh          # -> dist/DbRust.app  (--open to launch it)
```

## Test
```sh
cargo test                                                   # unit tests
DBRUST_TEST_PG_USER=postgres cargo test    # + live server test
```

## Layout
- `crates/core` — connection, query, metadata (no UI)
- `crates/app` — egui UI (`navigator`, `tabs`, `grid`, `connection`); tokio runtime on background thread (`worker`)

## Not yet
TLS (Postgres/ClickHouse/Redis), editing for ClickHouse/Redis/MongoDB, Windows / Intel Mac builds.

## Release
```sh
scripts/release.sh 0.1.1   # bump, tag, push; CI builds Linux + macOS into a GitHub release; updates AUR dbrust + dbrust-bin
```

## License
MIT
