# Changelog

## 0.1.8 — 2026-12-23

- SSL/TLS for PostgreSQL, SQL Server, ClickHouse (HTTPS), Redis (rediss) and MongoDB: Off / Require / Verify.
- SSH tunnel through the system `ssh` client (key or agent auth).
- MongoDB documents editable in the grid (update / insert / delete by `_id`).
- ClickHouse rows editable in the grid (ALTER TABLE … UPDATE / DELETE mutations, each must match exactly one row).
- Script runner: Ctrl+Enter runs the selection or the statement at the caret; Alt+X runs the whole script with one result tab per statement; Cancel stops the query (server-side on PostgreSQL and SQLite).
- Per-connection query history (⟲ History).
- DDL tab on tables; navigator actions for create / truncate / drop (opened as a script, never run directly).
- Import CSV / TSV into a table as pending rows.
- Error details dialog with Copy.
- Startup check for a new release (can be turned off in Appearance).
- Builds for Windows x86_64 and universal macOS (Apple Silicon + Intel); Homebrew cask.
- Native file pickers on macOS and Windows.
- Fix: "Copy as SQL INSERT" used a placeholder table name.
- Fix: UI froze on Connect when no Secret Service was running.

## 0.1.7 — 2026-12-22

- Fix: macOS app icon was drawn top-left on a white square.

## 0.1.6 — 2026-12-18

- Prebuilt Linux x86_64 and macOS arm64 builds from GitHub Actions; `dbrust-bin` on the AUR.

## 0.1.5 — 2026-12-18

- DBeaver-style data editor: bulk edits held as pending changes, Save / Cancel, insert, duplicate and delete rows, value panel, text and record views, paging, row count.

## 0.1.4 — 2026-12-17

- Click a column header to sort (server-side ORDER BY).

## 0.1.3 — 2026-12-16

- Inline cell editing for PostgreSQL, SQL Server and SQLite.
- macOS .app bundle.

## 0.1.2 — 2026-12-16

- SQLite driver.

## 0.1.0 – 0.1.1 — 2026-12-08

- First releases: PostgreSQL, SQL Server, ClickHouse, Redis and MongoDB; SQL editor with highlighting and completion; ER diagram; DBeaver import; AUR package.
