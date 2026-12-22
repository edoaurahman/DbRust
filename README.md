<p align="center">
  <img src="packaging/dbrust.png" width="112" alt="DbRust logo">
</p>

<h1 align="center">DbRust</h1>

<p align="center">
  <b>A fast, lightweight database client — a native DBeaver alternative written in Rust.</b><br>
  PostgreSQL · SQL Server · SQLite · MongoDB · ClickHouse · Redis
</p>

<p align="center">
  <a href="https://github.com/edoaurahman/DbRust/releases/latest"><img src="https://img.shields.io/github/v/release/edoaurahman/DbRust?color=e8743b" alt="Release"></a>
  <a href="https://aur.archlinux.org/packages/dbrust-bin"><img src="https://img.shields.io/aur/version/dbrust-bin?label=AUR&color=1793d1" alt="AUR"></a>
  <a href="https://github.com/edoaurahman/DbRust/actions/workflows/build.yml"><img src="https://github.com/edoaurahman/DbRust/actions/workflows/build.yml/badge.svg" alt="Build"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey" alt="Platforms">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/edoaurahman/DbRust" alt="MIT"></a>
</p>

<p align="center"><img src="docs/data.png" alt="DbRust data editor: pending edits and a deleted row before Save"></p>

DbRust is a single native binary (~30 MB, no JVM, no Electron) that starts instantly and stays light on memory.
If you like DBeaver's layout but not its startup time, this is for you.

## Why DbRust
- **Instant start, low RAM**: Rust + [egui](https://github.com/emilk/egui), GPU-rendered, one binary.
- **DBeaver-style workflow**: Database Navigator, tabbed SQL editors, Data / Properties / ER Diagram tabs.
- **Spreadsheet-like data editor**: edit cells, paste from Excel, add / duplicate / delete rows. Changes stay pending until **Save** (one transaction) or **Cancel**, with Undo.
- **Six databases in one app**: SQL and NoSQL.
- **Import your DBeaver connections**, passwords included.

## Features
| | |
|---|---|
| **SQL editor** | Syntax highlight, autocomplete (keywords, schemas, tables, columns, `alias.`), Ctrl+Enter runs the statement at the caret, Alt+X runs the whole script (one result tab per statement), Cancel, query history |
| **Data editor** | In-place editing, bulk select, paste, Undo, SQL preview before Save, Import CSV |
| **Browse** | Paging, row count, fetch more / all, SQL filter bar with history, per-column filters, click-to-sort |
| **Views** | Grid, Text, Record, value panel with pretty JSON |
| **Export / Copy as** | CSV, TSV, JSON, SQL INSERT, Markdown |
| **Schema** | DDL tab, create / truncate / drop table templates, ER diagram from foreign keys |
| **Connections** | SSL/TLS, SSH tunnel, saved profiles, passwords in OS keyring, auto-reconnect, DBeaver import, connection strings |
| **Appearance** | System / Light / Dark theme, accent colour |

| Database | Browse | Query | Edit data |
|---|:-:|:-:|:-:|
| PostgreSQL | ✅ | ✅ | ✅ |
| SQL Server | ✅ | ✅ | ✅ |
| SQLite | ✅ | ✅ | ✅ |
| MongoDB | ✅ | ✅ mongosh-style `db.users.find({...})` | ✅ |
| ClickHouse | ✅ | ✅ | — |
| Redis | ✅ keys | ✅ commands | — |

## Screenshots
| SQL editor | ER diagram |
|---|---|
| ![SQL editor](docs/editor.png) | ![ER diagram](docs/er.png) |

![Connection dialog](docs/connect.png)

## Install
**Arch Linux** (AUR)
```sh
yay -S dbrust-bin   # prebuilt
yay -S dbrust       # build from source
```

**macOS** (Homebrew, Apple Silicon + Intel)
```sh
brew tap edoaurahman/dbrust https://github.com/edoaurahman/DbRust
brew install --cask dbrust
```

**Windows / macOS / Linux x86_64**: download from [Releases](https://github.com/edoaurahman/DbRust/releases/latest).
The macOS app isn't notarized: right-click → Open the first time (or `xattr -dr com.apple.quarantine DbRust.app`).
Windows SmartScreen may warn on first run (unsigned): More info → Run anyway.

**From source** (Rust stable)
```sh
cargo run --release -p dbrust
```

## Development
```sh
cargo test                                   # unit tests
DBRUST_TEST_PG_USER=postgres cargo test      # + live Postgres test
scripts/build-app.sh                         # macOS: dist/DbRust.app
scripts/release.sh 0.1.8                     # bump, tag, push; CI builds Linux, macOS, Windows; updates AUR
```
- `crates/core`: connections, queries, metadata (no UI)
- `crates/app`: egui UI; tokio runtime on a background thread (`worker`)

## Roadmap
ClickHouse data editing · MySQL / MariaDB · macOS notarization. See [CHANGELOG](CHANGELOG.md).
Issues and PRs welcome.

## License
[MIT](LICENSE)
