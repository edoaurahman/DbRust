mod clickhouse;
mod kv;
mod mongo;
mod mssql;
mod sqlite;

use std::collections::BTreeMap;
use std::time::Duration;

use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", pg_message(.0))]
    Pg(#[from] tokio_postgres::Error),
    #[error(transparent)]
    Mssql(#[from] tiberius::error::Error),
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Server errors carry the useful text (message/detail/hint) in `DbError`, not in `Display`.
fn pg_message(e: &tokio_postgres::Error) -> String {
    e.as_db_error()
        .map_or_else(|| e.to_string(), ToString::to_string)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Driver {
    #[default]
    Postgres,
    SqlServer,
    ClickHouse,
    Redis,
    MongoDb,
    Sqlite,
}

impl Driver {
    pub const ALL: [Driver; 6] = [Self::Postgres, Self::SqlServer, Self::ClickHouse, Self::Redis, Self::MongoDb, Self::Sqlite];

    pub fn name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::SqlServer => "SQL Server",
            Self::ClickHouse => "ClickHouse",
            Self::Redis => "Redis",
            Self::MongoDb => "MongoDB",
            Self::Sqlite => "SQLite",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Postgres => "🐘",
            Self::SqlServer => "🗄",
            Self::ClickHouse => "📊",
            Self::Redis => "🔑",
            Self::MongoDb => "🍃",
            Self::Sqlite => "🪶",
        }
    }

    pub fn scheme(self) -> &'static str {
        match self {
            Self::Postgres => "postgresql",
            Self::SqlServer => "sqlserver",
            Self::ClickHouse => "clickhouse",
            Self::Redis => "redis",
            Self::MongoDb => "mongodb",
            Self::Sqlite => "sqlite",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Postgres => 5432,
            Self::SqlServer => 1433,
            Self::ClickHouse => 8123,
            Self::Redis => 6379,
            Self::MongoDb => 27017,
            Self::Sqlite => 0,
        }
    }

    pub fn default_user(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::SqlServer => "sa",
            Self::ClickHouse => "default",
            Self::Redis | Self::MongoDb | Self::Sqlite => "",
        }
    }

    /// Redis: database index.
    pub fn default_db(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::SqlServer => "master",
            Self::ClickHouse => "default",
            Self::Redis => "0",
            Self::MongoDb => "admin",
            Self::Sqlite => "main",
        }
    }

    /// String literal for this dialect.
    pub fn lit(self, s: &str) -> String {
        match self {
            Self::ClickHouse => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
            Self::SqlServer => format!("N'{}'", s.replace('\'', "''")),
            _ => format!("'{}'", s.replace('\'', "''")),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub driver: Driver,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub dbname: String,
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

/// Table as drawn in the ER diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct ErTable {
    pub name: String,
    pub columns: Vec<ErColumn>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErColumn {
    pub name: String,
    pub data_type: String,
    pub pk: bool,
    /// Referenced (table, column) in the same schema.
    pub fk: Option<(String, String)>,
}

/// Rows of (table, column, type, pk, ref_table, ref_column), ordered by table, into tables.
fn group_er(rows: &[Vec<Option<String>>]) -> Vec<ErTable> {
    let mut out: Vec<ErTable> = Vec::new();
    for r in rows {
        let table = cell(r, 0);
        if out.last().is_none_or(|t| t.name != table) {
            out.push(ErTable { name: table, columns: Vec::new() });
        }
        let (rt, rc) = (cell(r, 4), cell(r, 5));
        out.last_mut().expect("pushed above").columns.push(ErColumn {
            name: cell(r, 1),
            data_type: cell(r, 2),
            pk: truthy(r, 3),
            fk: (!rt.is_empty() && !rc.is_empty()).then_some((rt, rc)),
        });
    }
    out
}

pub enum Session {
    Pg(Client),
    Mssql(mssql::Conn),
    ClickHouse(clickhouse::Conn),
    Redis(kv::Conn),
    Mongo(mongo::Conn),
    Sqlite(sqlite::Conn),
}

pub async fn connect(c: &Config) -> Result<Session> {
    let fut = async {
        Ok(match c.driver {
            Driver::Postgres => Session::Pg(pg_connect(c).await?),
            Driver::SqlServer => Session::Mssql(mssql::connect(c).await?),
            Driver::ClickHouse => Session::ClickHouse(clickhouse::connect(c).await?),
            Driver::Redis => Session::Redis(kv::connect(c).await?),
            Driver::MongoDb => Session::Mongo(mongo::connect(c).await?),
            Driver::Sqlite => Session::Sqlite(sqlite::connect(c).await?),
        })
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .map_err(|_| Error::Other("connection timed out".into()))?
}

// ponytail: NoTls only; add tokio-postgres-rustls when remote/TLS servers needed.
async fn pg_connect(c: &Config) -> Result<Client> {
    let mut cfg = tokio_postgres::Config::new();
    cfg.host(&c.host)
        .port(c.port)
        .user(&c.user)
        .dbname(&c.dbname)
        .application_name("DbRust");
    if !c.password.is_empty() {
        cfg.password(&c.password);
    }
    let (client, connection) = cfg.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("connection error: {e}");
        }
    });
    Ok(client)
}

/// Double-quoted identifier (Postgres, SQL Server and ClickHouse all accept it).
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// One page of a table for the Data tab, with DBGate-style column filters
/// (plain text = case-insensitive substring, `=value` = exact match) and an optional
/// sort: (column, descending).
pub fn page_query(
    driver: Driver,
    schema: &str,
    table: &str,
    filters: &BTreeMap<String, String>,
    sort: Option<(&str, bool)>,
    limit: u64,
    offset: u64,
) -> String {
    match driver {
        Driver::Redis => return format!("{} {}", kv::VIEW, kv::quote(table)),
        Driver::MongoDb => return mongo::page(schema, table, filters, sort, limit, offset),
        _ => {}
    }
    let conds: Vec<String> = filters
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(col, v)| {
            let text = as_text(driver, col);
            match v.strip_prefix('=') {
                Some(exact) => format!("{text} = {}", driver.lit(exact)),
                // SQL Server's default collations are case-insensitive already.
                None if matches!(driver, Driver::SqlServer | Driver::Sqlite) => format!("{text} LIKE {}", driver.lit(&format!("%{v}%"))),
                None => format!("{text} ILIKE {}", driver.lit(&format!("%{v}%"))),
            }
        })
        .collect();
    let filter = if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    };
    let from = format!("{}.{}", quote_ident(schema), quote_ident(table));
    let order = sort.map(|(c, desc)| format!(" ORDER BY {}{}", quote_ident(c), if desc { " DESC" } else { "" }));
    match driver {
        Driver::SqlServer => format!(
            "SELECT * FROM {from}{filter}{} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY;",
            order.as_deref().unwrap_or(" ORDER BY (SELECT NULL)")
        ),
        _ => format!("SELECT * FROM {from}{filter}{} LIMIT {limit} OFFSET {offset};", order.unwrap_or_default()),
    }
}

/// Column cast to text, so it compares against the text values shown in the grid.
fn as_text(driver: Driver, col: &str) -> String {
    let col = quote_ident(col);
    match driver {
        Driver::SqlServer => format!("CAST({col} AS NVARCHAR(MAX))"),
        Driver::ClickHouse => format!("toString({col})"),
        // SQLite: LIKE is already case-insensitive for ASCII; CAST makes numbers searchable.
        Driver::Sqlite => format!("CAST({col} AS TEXT)"),
        _ => format!("{col}::text"),
    }
}

/// Inline cell edit: sets `columns[col]` of one row. The row is matched by all its
/// shown values and pinned to a single physical row (ctid / rowid / TOP 1), so no
/// primary key is needed and duplicate rows are never all changed. `None` value = NULL.
/// Returns None where inline editing isn't supported.
// ponytail: values the grid renders differently from the server's text cast (e.g. SQL Server
// datetimes) won't match and update 0 rows; switch to PK matching if that bites.
pub fn update_query(
    driver: Driver,
    schema: &str,
    table: &str,
    columns: &[String],
    row: &[Option<String>],
    col: usize,
    value: Option<&str>,
) -> Option<String> {
    let from = format!("{}.{}", quote_ident(schema), quote_ident(table));
    let set = format!("{} = {}", quote_ident(columns.get(col)?), value.map_or("NULL".into(), |v| driver.lit(v)));
    let cond = columns
        .iter()
        .zip(row)
        .map(|(c, v)| match v {
            Some(v) => format!("{} = {}", as_text(driver, c), driver.lit(v)),
            None => format!("{} IS NULL", quote_ident(c)),
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    Some(match driver {
        Driver::Postgres => format!("UPDATE {from} SET {set} WHERE ctid = (SELECT ctid FROM {from} WHERE {cond} LIMIT 1);"),
        Driver::Sqlite => format!("UPDATE {from} SET {set} WHERE rowid = (SELECT rowid FROM {from} WHERE {cond} LIMIT 1);"),
        Driver::SqlServer => format!("UPDATE TOP (1) {from} SET {set} WHERE {cond};"),
        Driver::ClickHouse | Driver::Redis | Driver::MongoDb => return None,
    })
}

fn cell(r: &[Option<String>], i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}

fn truthy(r: &[Option<String>], i: usize) -> bool {
    matches!(cell(r, i).as_str(), "1" | "t" | "true")
}

impl Session {
    fn driver(&self) -> Driver {
        match self {
            Self::Pg(_) => Driver::Postgres,
            Self::Mssql(_) => Driver::SqlServer,
            Self::ClickHouse(_) => Driver::ClickHouse,
            Self::Redis(_) => Driver::Redis,
            Self::Mongo(_) => Driver::MongoDb,
            Self::Sqlite(_) => Driver::Sqlite,
        }
    }

    /// Runs arbitrary text (SQL, or Redis commands one per line); values come back as text.
    /// With multiple statements, the last result set wins.
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        match self {
            Self::Pg(c) => pg_run(c, sql).await,
            Self::Mssql(c) => c.run(sql).await,
            Self::ClickHouse(c) => c.run(sql).await,
            Self::Redis(c) => c.run(sql).await,
            Self::Mongo(c) => c.run(sql).await,
            Self::Sqlite(c) => c.run(sql).await,
        }
    }

    pub async fn version(&self) -> Result<String> {
        let sql = match self {
            Self::Redis(c) => return c.version().await,
            Self::Mongo(c) => return c.version().await,
            Self::Sqlite(c) => return c.version().await,
            Self::Mssql(_) => "SELECT @@VERSION",
            _ => "SELECT version()",
        };
        Ok(self.column0(sql).await?.into_iter().next().unwrap_or_default())
    }

    pub async fn databases(&self) -> Result<Vec<String>> {
        let sql = match self {
            Self::Pg(_) => "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY 1",
            Self::Mssql(_) => "SELECT name FROM sys.databases WHERE HAS_DBACCESS(name) = 1 ORDER BY 1",
            Self::ClickHouse(_) => "SELECT name FROM system.databases ORDER BY name",
            Self::Redis(_) => return Ok((0..16).map(|i| i.to_string()).collect()),
            Self::Mongo(c) => return c.databases().await,
            Self::Sqlite(_) => return Ok(Vec::new()),
        };
        self.column0(sql).await
    }

    pub async fn schemas(&self) -> Result<Vec<String>> {
        let sql = match self {
            Self::Pg(_) => {
                "SELECT nspname FROM pg_namespace \
                 WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' ORDER BY 1"
            }
            Self::Mssql(_) => "SELECT DISTINCT TABLE_SCHEMA FROM INFORMATION_SCHEMA.TABLES ORDER BY 1",
            // ClickHouse databases play the role of schemas.
            Self::ClickHouse(_) => {
                "SELECT name FROM system.databases \
                 WHERE name NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') ORDER BY name"
            }
            Self::Redis(_) => return Ok(vec![kv::SCHEMA.into()]),
            // Databases play the role of schemas; system ones hidden like in Compass.
            Self::Mongo(c) => {
                let dbs = c.databases().await?;
                return Ok(dbs.into_iter().filter(|d| !["admin", "config", "local"].contains(&d.as_str())).collect());
            }
            Self::Sqlite(c) => return c.schemas().await,
        };
        self.column0(sql).await
    }

    /// Tables and views in a schema (Redis: keys).
    pub async fn tables(&self, schema: &str) -> Result<Vec<Relation>> {
        let s = self.driver().lit(schema);
        let sql = match self {
            Self::Pg(c) => return pg_tables(c, schema).await,
            Self::Redis(c) => return c.keys().await,
            Self::Mongo(c) => return c.collections(schema).await,
            Self::Sqlite(c) => return c.tables(schema).await,
            Self::Mssql(_) => format!(
                "SELECT TABLE_NAME, CASE WHEN TABLE_TYPE = 'VIEW' THEN 1 ELSE 0 END \
                 FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = {s} ORDER BY 1"
            ),
            Self::ClickHouse(_) => format!(
                "SELECT name, engine LIKE '%View' FROM system.tables WHERE database = {s} ORDER BY name"
            ),
        };
        Ok(self
            .run(&sql)
            .await?
            .rows
            .iter()
            .map(|r| Relation { name: cell(r, 0), view: truthy(r, 1) })
            .collect())
    }

    /// Columns of a table (Redis: key type and TTL).
    pub async fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>> {
        let d = self.driver();
        let (s, t) = (d.lit(schema), d.lit(table));
        let sql = match self {
            Self::Pg(c) => return pg_columns(c, schema, table).await,
            Self::Redis(c) => return c.key_info(table).await,
            Self::Mongo(c) => return c.fields(schema, table).await,
            Self::Sqlite(c) => return c.columns(schema, table).await,
            Self::Mssql(_) => format!(
                "SELECT COLUMN_NAME, DATA_TYPE, CASE WHEN IS_NULLABLE = 'YES' THEN 1 ELSE 0 END \
                 FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = {s} AND TABLE_NAME = {t} \
                 ORDER BY ORDINAL_POSITION"
            ),
            Self::ClickHouse(_) => format!(
                "SELECT name, type, type LIKE 'Nullable(%' FROM system.columns \
                 WHERE database = {s} AND table = {t} ORDER BY position"
            ),
        };
        Ok(self
            .run(&sql)
            .await?
            .rows
            .iter()
            .map(|r| Column { name: cell(r, 0), data_type: cell(r, 1), nullable: truthy(r, 2) })
            .collect())
    }

    /// Tables with columns, primary keys and foreign keys for the ER diagram.
    // ponytail: FKs pointing to another schema are dropped (the diagram is one schema).
    pub async fn er(&self, schema: &str) -> Result<Vec<ErTable>> {
        let s = self.driver().lit(schema);
        let sql = match self {
            Self::Pg(_) => format!(
                "SELECT c.relname, a.attname, format_type(a.atttypid, a.atttypmod), \
                 EXISTS (SELECT 1 FROM pg_constraint p WHERE p.conrelid = c.oid AND p.contype = 'p' AND a.attnum = ANY (p.conkey)), \
                 rc.relname, ra.attname \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
                 LEFT JOIN LATERAL (SELECT f.confrelid, f.confkey[array_position(f.conkey, a.attnum)] AS rk \
                   FROM pg_constraint f WHERE f.conrelid = c.oid AND f.contype = 'f' AND a.attnum = ANY (f.conkey) LIMIT 1) fk ON true \
                 LEFT JOIN pg_class rc ON rc.oid = fk.confrelid AND rc.relnamespace = c.relnamespace \
                 LEFT JOIN pg_attribute ra ON ra.attrelid = rc.oid AND ra.attnum = fk.rk \
                 WHERE n.nspname = {s} AND c.relkind IN ('r', 'p') AND NOT c.relispartition \
                 ORDER BY c.relname, a.attnum"
            ),
            Self::Mssql(_) => format!(
                "SELECT t.name, c.name, ty.name, \
                 CASE WHEN EXISTS (SELECT 1 FROM sys.index_columns ic JOIN sys.indexes i \
                   ON i.object_id = ic.object_id AND i.index_id = ic.index_id \
                   WHERE i.is_primary_key = 1 AND ic.object_id = t.object_id AND ic.column_id = c.column_id) THEN 1 ELSE 0 END, \
                 rt.name, rc.name \
                 FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.columns c ON c.object_id = t.object_id \
                 JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
                 OUTER APPLY (SELECT TOP 1 fkc.referenced_object_id, fkc.referenced_column_id \
                   FROM sys.foreign_key_columns fkc WHERE fkc.parent_object_id = t.object_id AND fkc.parent_column_id = c.column_id) fk \
                 LEFT JOIN sys.tables rt ON rt.object_id = fk.referenced_object_id AND rt.schema_id = t.schema_id \
                 LEFT JOIN sys.columns rc ON rc.object_id = rt.object_id AND rc.column_id = fk.referenced_column_id \
                 WHERE s.name = {s} ORDER BY t.name, c.column_id"
            ),
            // ClickHouse has no foreign keys.
            Self::ClickHouse(_) => format!(
                "SELECT table, name, type, is_in_primary_key, '', '' FROM system.columns \
                 WHERE database = {s} ORDER BY table, position"
            ),
            Self::Sqlite(c) => return Ok(group_er(&c.er_rows(schema).await?)),
            Self::Redis(_) | Self::Mongo(_) => {
                return Err(Error::Other(format!("ER diagram is not available for {}", self.driver().name())));
            }
        };
        Ok(group_er(&self.run(&sql).await?.rows))
    }

    async fn column0(&self, sql: &str) -> Result<Vec<String>> {
        Ok(self.run(sql).await?.rows.iter().map(|r| cell(r, 0)).collect())
    }
}

async fn pg_run(client: &Client, sql: &str) -> Result<QueryResult> {
    let mut result = QueryResult::default();
    for msg in client.simple_query(sql).await? {
        match msg {
            SimpleQueryMessage::RowDescription(cols) => {
                result = QueryResult {
                    columns: cols.iter().map(|c| c.name().to_owned()).collect(),
                    ..Default::default()
                };
            }
            SimpleQueryMessage::Row(row) => {
                result
                    .rows
                    .push((0..row.len()).map(|i| row.get(i).map(str::to_owned)).collect());
            }
            SimpleQueryMessage::CommandComplete(n) => result.affected = Some(n),
            _ => {}
        }
    }
    Ok(result)
}

/// Tables, views, materialized views and foreign tables in a schema.
async fn pg_tables(client: &Client, schema: &str) -> Result<Vec<Relation>> {
    let rows = client
        .query(
            "SELECT c.relname, c.relkind IN ('v','m') FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relkind IN ('r','v','m','f','p') ORDER BY 1",
            &[&schema],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| Relation { name: r.get(0), view: r.get(1) })
        .collect())
}

async fn pg_columns(client: &Client, schema: &str, table: &str) -> Result<Vec<Column>> {
    let rows = client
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
        .map(|r| Column { name: r.get(0), data_type: r.get(1), nullable: r.get(2) })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_identifiers() {
        assert_eq!(quote_ident("users"), "\"users\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
    }

    #[test]
    fn pages_per_dialect() {
        let f = BTreeMap::from([("name".to_string(), "o'k".to_string()), ("id".to_string(), "=7".to_string())]);
        assert_eq!(
            page_query(Driver::Postgres, "public", "users", &f, None, 200, 0),
            "SELECT * FROM \"public\".\"users\" WHERE \"id\"::text = '7' AND \"name\"::text ILIKE '%o''k%' LIMIT 200 OFFSET 0;"
        );
        assert_eq!(
            page_query(Driver::SqlServer, "dbo", "t", &BTreeMap::new(), None, 200, 400),
            "SELECT * FROM \"dbo\".\"t\" ORDER BY (SELECT NULL) OFFSET 400 ROWS FETCH NEXT 200 ROWS ONLY;"
        );
        assert!(page_query(Driver::ClickHouse, "db", "t", &f, None, 200, 0).contains("toString(\"name\") ILIKE '%o\\'k%'"));
        assert_eq!(
            page_query(Driver::SqlServer, "dbo", "t", &BTreeMap::new(), Some(("id", true)), 200, 0),
            "SELECT * FROM \"dbo\".\"t\" ORDER BY \"id\" DESC OFFSET 0 ROWS FETCH NEXT 200 ROWS ONLY;"
        );
        assert!(page_query(Driver::Postgres, "s", "t", &f, Some(("name", false)), 200, 0).ends_with("ORDER BY \"name\" LIMIT 200 OFFSET 0;"));
        assert_eq!(page_query(Driver::Redis, "keys", "a b", &f, None, 200, 0), "KEYVIEW \"a b\"");
        assert!(page_query(Driver::Sqlite, "main", "t", &f, None, 200, 0).contains("CAST(\"name\" AS TEXT) LIKE '%o''k%'"));
    }

    #[test]
    fn builds_cell_updates() {
        let cols = ["id".to_string(), "name".to_string()];
        let row = [Some("7".to_string()), None];
        assert_eq!(
            update_query(Driver::Postgres, "public", "t", &cols, &row, 1, Some("o'k")).unwrap(),
            "UPDATE \"public\".\"t\" SET \"name\" = 'o''k' WHERE ctid = (SELECT ctid FROM \"public\".\"t\" WHERE \"id\"::text = '7' AND \"name\" IS NULL LIMIT 1);"
        );
        assert!(update_query(Driver::SqlServer, "dbo", "t", &cols, &row, 0, None).unwrap().starts_with("UPDATE TOP (1) \"dbo\".\"t\" SET \"id\" = NULL WHERE"));
        assert!(update_query(Driver::MongoDb, "d", "c", &cols, &row, 0, None).is_none());
    }

    #[test]
    fn groups_er_rows() {
        let row = |v: [&str; 6]| v.iter().map(|s| Some(s.to_string())).collect::<Vec<_>>();
        let t = group_er(&[
            row(["orders", "id", "int", "t", "", ""]),
            row(["orders", "user_id", "int", "f", "users", "id"]),
            row(["users", "id", "int", "1", "", ""]),
        ]);
        assert_eq!(t.len(), 2);
        assert!(t[0].columns[0].pk && t[0].columns[0].fk.is_none());
        assert_eq!(t[0].columns[1].fk, Some(("users".into(), "id".into())));
        assert!(t[1].columns[0].pk);
    }

    /// Requires a running server: DBRUST_TEST_PG_USER=postgres [DBRUST_TEST_PG_PASSWORD=..] cargo test
    #[tokio::test]
    async fn roundtrip_against_server() {
        let Ok(user) = std::env::var("DBRUST_TEST_PG_USER") else {
            return;
        };
        let cfg = Config {
            driver: Driver::Postgres,
            host: "localhost".into(),
            port: 5432,
            user,
            password: std::env::var("DBRUST_TEST_PG_PASSWORD").unwrap_or_default(),
            dbname: "postgres".into(),
        };
        let s = connect(&cfg).await.unwrap();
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
