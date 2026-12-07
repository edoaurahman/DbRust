# DbRust

Lightweight PostgreSQL desktop client written in Rust (egui). A fast alternative to DBeaver.

## Features (MVP)
DBeaver-like layout: toolbar, Database Navigator, tabbed editors, status bar.
- Connect dialog, profile remembered; password optional in OS keyring (Secret Service / Keychain / Credential Manager)
- Navigator: connection → Schemas → schema → Tables/Views → columns (lazy loaded); right-click: Open / Generate SELECT
- SQL Editor tabs (Ctrl+] new, Ctrl+Enter execute), resizable results pane
- Table tabs (double-click): Properties (columns) and Data (paged 200 rows)
- Virtualized result grid, [NULL] marker

## Run
```sh
cargo run --release -p dbrust
```

## Test
```sh
cargo test                                                   # unit tests
DBRUST_TEST_URL="host=localhost user=postgres" cargo test    # + live server test
```

## Layout
- `crates/core` — connection, query, metadata (no UI)
- `crates/app` — egui UI (`navigator`, `tabs`, `grid`, `connection`); tokio runtime on background thread (`worker`)

## Not yet
TLS, multiple connections, syntax highlight, inline editing, export, ER diagram.
