# DbRust

Lightweight PostgreSQL desktop client written in Rust (egui). A fast alternative to DBeaver.

## Features (MVP)
- Connection form, profile remembered; password optional in OS keyring (Secret Service / Keychain / Credential Manager)
- Schema tree: schemas → tables/views → columns (lazy loaded)
- SQL editor, run with Ctrl+Enter
- Virtualized result grid (only visible rows rendered)
- Double-click table to preview, paged 200 rows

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
- `crates/app` — egui UI; tokio runtime on background thread

## Not yet
TLS, multiple connections/tabs, inline editing, export, ER diagram.
