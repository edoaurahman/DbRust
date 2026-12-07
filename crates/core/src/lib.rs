pub use tokio_postgres::Config;
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", pg_message(.0))]
    Pg(#[from] tokio_postgres::Error),
}

/// Server errors carry the useful text (message/detail/hint) in `DbError`, not in `Display`.
fn pg_message(e: &tokio_postgres::Error) -> String {
    e.as_db_error()
        .map_or_else(|| e.to_string(), ToString::to_string)
}

#[derive(Debug, Default, Clone)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub affected: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

#[derive(Debug, Clone)]
pub struct Relation {
    pub name: String,
    pub view: bool,
}

pub struct Session {
    client: Client,
}

// ponytail: NoTls only; add tokio-postgres-rustls when remote/TLS servers needed.
pub async fn connect(config: &Config) -> Result<Session> {
    let mut config = config.clone();
    config.connect_timeout(std::time::Duration::from_secs(10));
    let (client, connection) = config.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("connection error: {e}");
        }
    });
    Ok(Session { client })
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Session {
    /// Runs arbitrary SQL via the simple protocol; values come back as text.
    /// With multiple statements, the last result set wins.
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        let mut result = QueryResult::default();
        for msg in self.client.simple_query(sql).await? {
            match msg {
                SimpleQueryMessage::RowDescription(cols) => {
                    result = QueryResult {
                        columns: cols.iter().map(|c| c.name().to_owned()).collect(),
                        ..Default::default()
                    };
                }
                SimpleQueryMessage::Row(row) => {
                    result.rows.push(
                        (0..row.len())
                            .map(|i| row.get(i).map(str::to_owned))
                            .collect(),
                    );
                }
                SimpleQueryMessage::CommandComplete(n) => result.affected = Some(n),
                _ => {}
            }
        }
        Ok(result)
    }

    pub async fn databases(&self) -> Result<Vec<String>> {
        self.strings(
            "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY 1",
            &[],
        )
        .await
    }

    pub async fn schemas(&self) -> Result<Vec<String>> {
        self.strings(
            "SELECT nspname FROM pg_namespace \
             WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' ORDER BY 1",
            &[],
        )
        .await
    }

    /// Tables, views, materialized views and foreign tables in a schema.
    pub async fn tables(&self, schema: &str) -> Result<Vec<Relation>> {
        let rows = self
            .client
            .query(
                "SELECT c.relname, c.relkind IN ('v','m') FROM pg_class c \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = $1 AND c.relkind IN ('r','v','m','f','p') ORDER BY 1",
                &[&schema],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Relation {
                name: r.get(0),
                view: r.get(1),
            })
            .collect())
    }

    pub async fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>> {
        let rows = self
            .client
            .query(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull \
                 FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY a.attnum",
                &[&schema, &table],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Column {
                name: r.get(0),
                data_type: r.get(1),
                nullable: r.get(2),
            })
            .collect())
    }

    async fn strings(
        &self,
        sql: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> Result<Vec<String>> {
        let rows = self.client.query(sql, params).await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_identifiers() {
        assert_eq!(quote_ident("users"), "\"users\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
    }

    /// Requires a running server: DBRUST_TEST_URL="host=localhost user=postgres" cargo test
    #[tokio::test]
    async fn roundtrip_against_server() {
        let Ok(url) = std::env::var("DBRUST_TEST_URL") else {
            return;
        };
        let s = connect(&url.parse().unwrap()).await.unwrap();
        let r = s.run("SELECT 1 AS a, NULL::text AS b").await.unwrap();
        assert_eq!(r.columns, ["a", "b"]);
        assert_eq!(r.rows, vec![vec![Some("1".into()), None]]);
        assert!(s.schemas().await.unwrap().contains(&"public".to_string()));
        assert!(!s.databases().await.unwrap().is_empty());
        for t in s.tables("public").await.unwrap() {
            assert!(!s.columns("public", &t.name).await.unwrap().is_empty());
        }
        let err = s.run("SELECT * FROM no_such_table_xyz").await.unwrap_err();
        assert!(err.to_string().contains("no_such_table_xyz"), "{err}");
    }
}
