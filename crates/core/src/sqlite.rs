//! SQLite: a local file. Attached databases ("main", "temp", …) act as schemas.

use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OpenFlags, fallible_iterator::FallibleIterator, types::ValueRef};

use crate::{Column, Config, Error, QueryResult, Relation, Result};

/// rusqlite is synchronous: every call runs on a blocking thread, one at a time.
pub struct Conn(Arc<Mutex<Connection>>, rusqlite::InterruptHandle);

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Other(e.to_string())
    }
}

pub async fn connect(c: &Config) -> Result<Conn> {
    let path = c.host.trim().to_owned();
    if path.is_empty() {
        return Err(Error::Other("choose a database file".into()));
    }
    let conn = blocking(move || {
        // No CREATE: a mistyped path must fail, not silently make an empty database.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&path, flags)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // Fails here (not later) when the file isn't a database.
        conn.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        Ok(conn)
    })
    .await?;
    let stop = conn.get_interrupt_handle();
    Ok(Conn(Arc::new(Mutex::new(conn)), stop))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
}

impl Conn {
    /// Stops the running statement (it fails with "interrupted").
    pub fn cancel(&self) {
        self.1.interrupt();
    }

    async fn with<T: Send + 'static>(&self, f: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> Result<T> {
        let conn = self.0.clone();
        blocking(move || {
            let guard = conn.lock().map_err(|_| Error::Other("connection poisoned".into()))?;
            f(&guard)
        })
        .await
    }

    /// Grid edits in one transaction (rolled back on drop if any statement fails).
    pub async fn save(&self, stmts: Vec<String>, miss: impl Fn(usize) -> String + Send + 'static) -> Result<()> {
        self.with(move |c| {
            let tx = c.unchecked_transaction()?;
            for (i, s) in stmts.iter().enumerate() {
                if tx.execute(s, [])? != 1 {
                    return Err(Error::Other(miss(i)));
                }
            }
            Ok(tx.commit()?)
        })
        .await
    }

    /// Runs every statement; the last one that returns rows wins (like the other drivers).
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        let sql = sql.to_owned();
        self.with(move |c| {
            let mut result = QueryResult::default();
            let mut batch = rusqlite::Batch::new(c, &sql);
            while let Some(mut stmt) = batch.next()? {
                if stmt.column_count() == 0 {
                    result = QueryResult { affected: Some(stmt.raw_execute()? as u64), ..Default::default() };
                    continue;
                }
                let columns: Vec<String> = stmt.column_names().map(str::to_owned).collect();
                let n = columns.len();
                let mut rows = stmt.raw_query();
                let mut out = Vec::new();
                while let Some(row) = rows.next()? {
                    out.push((0..n).map(|i| row.get_ref(i).map(text)).collect::<rusqlite::Result<_>>()?);
                }
                result = QueryResult { columns, rows: out, affected: None };
            }
            Ok(result)
        })
        .await
    }

    pub async fn version(&self) -> Result<String> {
        Ok(format!("SQLite {}", rusqlite::version()))
    }

    pub async fn schemas(&self) -> Result<Vec<String>> {
        let r = self.run("SELECT name FROM pragma_database_list ORDER BY seq").await?;
        Ok(r.rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }

    pub async fn tables(&self, schema: &str) -> Result<Vec<Relation>> {
        let sql = format!(
            "SELECT name, type = 'view' FROM {}.sqlite_schema \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
            crate::quote_ident(schema)
        );
        let r = self.run(&sql).await?;
        Ok(r.rows.iter().map(|r| Relation { name: crate::cell(r, 0), view: crate::truthy(r, 1) }).collect())
    }

    pub async fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>> {
        let sql = format!(
            "SELECT name, type, \"notnull\" = 0, pk > 0 FROM pragma_table_info({}, {}) ORDER BY cid",
            lit(table),
            lit(schema)
        );
        let r = self.run(&sql).await?;
        Ok(r.rows.iter().map(|r| Column { name: crate::cell(r, 0), data_type: crate::cell(r, 1), nullable: crate::truthy(r, 2), pk: crate::truthy(r, 3) }).collect())
    }

    /// Rows of (table, column, type, pk, ref_table, ref_column) for the ER diagram.
    pub async fn er_rows(&self, schema: &str) -> Result<Vec<Vec<Option<String>>>> {
        let s = lit(schema);
        let sql = format!(
            "SELECT m.name, c.name, c.type, c.pk > 0, f.\"table\", \
             coalesce(f.\"to\", (SELECT p.name FROM pragma_table_info(f.\"table\", {s}) p WHERE p.pk = 1)) \
             FROM {}.sqlite_schema m \
             JOIN pragma_table_info(m.name, {s}) c \
             LEFT JOIN pragma_foreign_key_list(m.name, {s}) f ON f.\"from\" = c.name \
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             GROUP BY m.name, c.cid ORDER BY m.name, c.cid",
            crate::quote_ident(schema)
        );
        Ok(self.run(&sql).await?.rows)
    }
}

fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn text(v: ValueRef<'_>) -> Option<String> {
    Some(match v {
        ValueRef::Null => return None,
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => format!("x'{}'", b.iter().map(|x| format!("{x:02X}")).collect::<String>()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("dbrust-sqlite-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.db");
        let _ = std::fs::remove_file(&path);
        let cfg = |p: &std::path::Path| Config { host: p.display().to_string(), ..Default::default() };

        // Missing file is an error, and no file is created.
        assert!(connect(&cfg(&path)).await.is_err());
        assert!(!path.exists());

        Connection::open(&path).unwrap().execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, pic BLOB);
             CREATE TABLE posts (id INTEGER PRIMARY KEY, user_id INT REFERENCES users, title TEXT);
             CREATE VIEW v AS SELECT name FROM users;
             INSERT INTO users VALUES (1, 'Ana', x'CAFE'), (2, 'it''s', NULL);",
        ).unwrap();
        let s = connect(&cfg(&path)).await.unwrap();
        assert!(s.version().await.unwrap().starts_with("SQLite 3."));
        assert_eq!(s.schemas().await.unwrap()[0], "main");
        let t = s.tables("main").await.unwrap();
        assert_eq!(t.iter().map(|t| (t.name.as_str(), t.view)).collect::<Vec<_>>(), [("posts", false), ("users", false), ("v", true)]);
        let c = s.columns("main", "users").await.unwrap();
        assert_eq!((c[1].name.as_str(), c[1].data_type.as_str(), c[1].nullable, c[2].nullable), ("name", "TEXT", false, true));

        let r = s.run("SELECT * FROM users ORDER BY id").await.unwrap();
        assert_eq!(r.columns, ["id", "name", "pic"]);
        assert_eq!(r.rows[0], [Some("1".into()), Some("Ana".into()), Some("x'CAFE'".into())]);
        assert_eq!(r.rows[1][2], None);
        let r = s.run("UPDATE users SET name = name || '!'; DELETE FROM users WHERE id = 2").await.unwrap();
        assert_eq!(r.affected, Some(1));
        assert!(s.run("SELECT * FROM nope").await.unwrap_err().to_string().contains("no such table"));
        assert!(c[0].pk && !c[1].pk);

        // Grid save is all-or-nothing: a statement matching no row rolls back the earlier ones.
        let miss = |i| format!("miss {i}");
        let ok = "UPDATE users SET name = 'x' WHERE id = 1".to_string();
        let err = s.save(vec![ok.clone(), "DELETE FROM users WHERE id = 99".into()], miss).await.unwrap_err();
        assert_eq!(err.to_string(), "miss 1");
        assert_eq!(s.run("SELECT name FROM users").await.unwrap().rows[0][0].as_deref(), Some("Ana!"));
        s.save(vec![ok], miss).await.unwrap();
        assert_eq!(s.run("SELECT name FROM users").await.unwrap().rows[0][0].as_deref(), Some("x"));

        let er = crate::group_er(&s.er_rows("main").await.unwrap());
        let posts = er.iter().find(|t| t.name == "posts").unwrap();
        // `REFERENCES users` without a column resolves to its primary key.
        assert_eq!(posts.columns[1].fk, Some(("users".into(), "id".into())));
        assert!(er.iter().find(|t| t.name == "users").unwrap().columns[0].pk);
        drop(s); // Windows can't delete an open file
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
