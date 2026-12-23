mod clickhouse;
mod kv;
mod mongo;
mod mssql;
mod sqlite;
mod ssh;

pub use ssh::Ssh;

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
    /// Data grid edits can be saved (see `change_sql`).
    pub fn editable(self) -> bool {
        matches!(self, Self::Postgres | Self::SqlServer | Self::Sqlite | Self::MongoDb | Self::ClickHouse)
    }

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

/// Transport encryption (Postgres sslmode-like, applied to every network driver).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Tls {
    /// Plain TCP.
    #[default]
    Off,
    /// Encrypted, certificate not checked (self-signed servers).
    Require,
    /// Encrypted, certificate and host name verified.
    Verify,
}

impl Tls {
    pub const ALL: [Tls; 3] = [Self::Off, Self::Require, Self::Verify];

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Require => "Require",
            Self::Verify => "Verify full",
        }
    }

    /// native-tls connector for this mode (`None` = plain).
    fn connector(self) -> Result<Option<native_tls::TlsConnector>> {
        if self == Self::Off {
            return Ok(None);
        }
        let insecure = self == Self::Require;
        native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(insecure)
            .danger_accept_invalid_hostnames(insecure)
            .build()
            .map(Some)
            .map_err(|e| Error::Other(format!("TLS: {e}")))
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
    pub tls: Tls,
    /// Optional SSH tunnel to reach `host:port` (see `open`).
    pub ssh: Ssh,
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
    /// Part of the primary key (rows are matched by it when saving edits).
    pub pk: bool,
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

/// A session plus the SSH tunnel it runs through (kept alive as long as this lives).
pub struct Live {
    pub session: Session,
    _tunnel: Option<ssh::Tunnel>,
}

impl std::ops::Deref for Live {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}

/// `connect`, through the SSH tunnel when one is configured.
pub async fn open(c: &Config) -> Result<Live> {
    if !c.ssh.enabled() || c.driver == Driver::Sqlite {
        return Ok(Live { session: connect(c).await?, _tunnel: None });
    }
    if c.host.starts_with("mongodb") {
        return Err(Error::Other("SSH tunnel needs Host mode (not a connection string)".into()));
    }
    let tunnel = c.ssh.open(&c.host, c.port).await?;
    // TLS certificates name the real host, not 127.0.0.1: only "Require" (no host check) fits a tunnel
    // unless the server cert lists localhost. ponytail: SNI/host override for Verify through SSH.
    let local = Config { host: "127.0.0.1".into(), port: tunnel.local_port, ..c.clone() };
    Ok(Live { session: connect(&local).await?, _tunnel: Some(tunnel) })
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
    let Some(tls) = c.tls.connector()? else {
        let (client, connection) = cfg.connect(NoTls).await?;
        tokio::spawn(connection);
        return Ok(client);
    };
    cfg.ssl_mode(tokio_postgres::config::SslMode::Require);
    let (client, connection) = cfg.connect(postgres_native_tls::MakeTlsConnector::new(tls)).await?;
    tokio::spawn(connection);
    Ok(client)
}

/// Double-quoted identifier (Postgres, SQL Server and ClickHouse all accept it).
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What the Data tab shows of a table.
#[derive(Debug, Clone)]
pub struct Page<'a> {
    /// DBGate-style column filters: plain text = case-insensitive substring, `=value` = exact.
    pub filters: &'a BTreeMap<String, String>,
    /// DBeaver's filter bar: a raw SQL condition (Mongo: a JSON filter document), ANDed in.
    pub where_sql: &'a str,
    /// (column, descending).
    pub sort: Option<(&'a str, bool)>,
    /// None = all rows.
    pub limit: Option<u64>,
    pub offset: u64,
}

static NO_FILTERS: BTreeMap<String, String> = BTreeMap::new();

impl Default for Page<'_> {
    fn default() -> Self {
        Self { filters: &NO_FILTERS, where_sql: "", sort: None, limit: None, offset: 0 }
    }
}

/// Statements the navigator offers for a table: (label, SQL). Opened in a script for review,
/// never run directly. Mongo: mongosh calls.
pub fn table_ops(driver: Driver, schema: &str, table: &str, view: bool) -> Vec<(&'static str, String)> {
    if driver == Driver::MongoDb {
        let t = format!("db.getSiblingDB({}).getCollection({})", serde_json::Value::String(schema.into()), serde_json::Value::String(table.into()));
        return vec![("🧹 Delete all documents…", format!("{t}.deleteMany({{}})")), ("🗑 Drop collection…", format!("{t}.drop()"))];
    }
    if driver == Driver::Redis {
        return vec![("🗑 Delete key…", format!("DEL {}", kv::quote(table)))];
    }
    let full = format!("{}.{}", quote_ident(schema), quote_ident(table));
    if view {
        return vec![("🗑 Drop view…", format!("DROP VIEW {full};"))];
    }
    let truncate = match driver {
        Driver::Sqlite => format!("DELETE FROM {full};"),
        _ => format!("TRUNCATE TABLE {full};"),
    };
    vec![("🧹 Truncate…", truncate), ("🗑 Drop table…", format!("DROP TABLE {full};"))]
}

/// CREATE TABLE template for a schema (navigator "Create table…").
pub fn create_table_template(driver: Driver, schema: &str) -> String {
    let full = format!("{}.{}", quote_ident(schema), quote_ident("new_table"));
    match driver {
        Driver::MongoDb => format!("db.getSiblingDB({}).createCollection(\"new_collection\", {{}})", serde_json::Value::String(schema.into())),
        Driver::SqlServer => format!("CREATE TABLE {full} (\n    id int IDENTITY PRIMARY KEY,\n    name nvarchar(200) NOT NULL,\n    created_at datetime2 DEFAULT SYSDATETIME()\n);"),
        Driver::ClickHouse => format!("CREATE TABLE {full} (\n    id UInt64,\n    name String,\n    created_at DateTime DEFAULT now()\n) ENGINE = MergeTree ORDER BY id;"),
        Driver::Sqlite => format!("CREATE TABLE {full} (\n    id INTEGER PRIMARY KEY,\n    name TEXT NOT NULL,\n    created_at TEXT DEFAULT CURRENT_TIMESTAMP\n);"),
        _ => format!("CREATE TABLE {full} (\n    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,\n    name text NOT NULL,\n    created_at timestamptz DEFAULT now()\n);"),
    }
}

/// SELECT for one page of a table (or the Mongo / Redis equivalent).
pub fn page_query(driver: Driver, schema: &str, table: &str, p: &Page) -> String {
    match driver {
        Driver::Redis => return format!("{} {}", kv::VIEW, kv::quote(table)),
        Driver::MongoDb => return mongo::page(schema, table, p),
        _ => {}
    }
    let from = format!("{}.{}", quote_ident(schema), quote_ident(table));
    let filter = where_clause(driver, p);
    let order = p.sort.map(|(c, desc)| format!(" ORDER BY {}{}", quote_ident(c), if desc { " DESC" } else { "" }));
    let offset = p.offset;
    match (driver, p.limit) {
        (Driver::SqlServer, Some(limit)) => format!(
            "SELECT * FROM {from}{filter}{} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY;",
            order.as_deref().unwrap_or(" ORDER BY (SELECT NULL)")
        ),
        (Driver::SqlServer, None) => format!("SELECT * FROM {from}{filter}{};", order.unwrap_or_default()),
        (_, Some(limit)) => format!("SELECT * FROM {from}{filter}{} LIMIT {limit} OFFSET {offset};", order.unwrap_or_default()),
        (_, None) => format!("SELECT * FROM {from}{filter}{};", order.unwrap_or_default()),
    }
}

/// Rows the page's filters match, for "go to last page". One cell, a number.
pub fn count_query(driver: Driver, schema: &str, table: &str, p: &Page) -> Option<String> {
    match driver {
        Driver::Redis => None,
        Driver::MongoDb => Some(mongo::count(schema, table, p)),
        _ => Some(format!(
            "SELECT COUNT(*) FROM {}.{}{};",
            quote_ident(schema),
            quote_ident(table),
            where_clause(driver, p)
        )),
    }
}

fn where_clause(driver: Driver, p: &Page) -> String {
    let mut conds: Vec<String> = p
        .filters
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
    let raw = p.where_sql.trim();
    if !raw.is_empty() {
        conds.insert(0, format!("({raw})"));
    }
    if conds.is_empty() { String::new() } else { format!(" WHERE {}", conds.join(" AND ")) }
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

/// One unsaved grid edit. Rows are the values as fetched; sets are (column index, value; None = NULL).
pub enum Change<'a> {
    Update(&'a [Option<String>], Vec<(usize, Option<&'a str>)>),
    Delete(&'a [Option<String>]),
    /// Only the columns the user set; the rest get their DEFAULT.
    Insert(Vec<(usize, Option<&'a str>)>),
}

/// SQL for one grid edit. With primary-key columns (`keys`, indices into `columns`) the row
/// is matched by them; without, by all its shown values, pinned to one physical row
/// (ctid / rowid / TOP 1) so duplicate rows are never all changed.
/// Returns None where editing isn't supported.
// ponytail: without a key, values the grid renders differently from the server's text cast
// (e.g. SQL Server datetimes) won't match; the save then reports "matched no row".
pub fn change_sql(driver: Driver, schema: &str, table: &str, columns: &[String], keys: &[usize], change: &Change) -> Option<String> {
    if !driver.editable() {
        return None;
    }
    if driver == Driver::MongoDb {
        return mongo::change(schema, table, columns, keys, change);
    }
    let from = format!("{}.{}", quote_ident(schema), quote_ident(table));
    let val = |v: Option<&str>| v.map_or("NULL".into(), |v| driver.lit(v));
    let set = |set: &[(usize, Option<&str>)]| {
        set.iter().map(|&(c, v)| format!("{} = {}", quote_ident(&columns[c]), val(v))).collect::<Vec<_>>().join(", ")
    };
    let cond = |row: &[Option<String>]| {
        let idx: Vec<usize> = if keys.is_empty() { (0..columns.len()).collect() } else { keys.to_vec() };
        idx.iter()
            .map(|&i| match row.get(i).and_then(Option::as_ref) {
                Some(v) if keys.is_empty() => format!("{} = {}", as_text(driver, &columns[i]), driver.lit(v)),
                Some(v) => format!("{} = {}", quote_ident(&columns[i]), driver.lit(v)),
                None => format!("{} IS NULL", quote_ident(&columns[i])),
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    // `verb` is "UPDATE {from} SET …" or "DELETE FROM {from}".
    let target = |verb: String, row: &[Option<String>]| {
        let cond = cond(row);
        match driver {
            // No row ids and keys aren't unique: a mutation only runs when exactly one row matches.
            Driver::ClickHouse => format!(
                "{verb} WHERE {cond} AND (SELECT throwIf(count() <> 1, 'matched 0 or several rows') FROM {from} WHERE {cond}) = 0 \
                 SETTINGS mutations_sync = 2;"
            ),
            _ if !keys.is_empty() => format!("{verb} WHERE {cond};"),
            Driver::Postgres => format!("{verb} WHERE ctid = (SELECT ctid FROM {from} WHERE {cond} LIMIT 1);"),
            Driver::SqlServer => format!("{} WHERE {cond};", verb.replacen("UPDATE ", "UPDATE TOP (1) ", 1).replacen("DELETE ", "DELETE TOP (1) ", 1)),
            _ => format!("{verb} WHERE rowid = (SELECT rowid FROM {from} WHERE {cond} LIMIT 1);"),
        }
    };
    let ch = driver == Driver::ClickHouse;
    Some(match change {
        Change::Update(row, s) if ch => target(format!("ALTER TABLE {from} UPDATE {}", set(s)), row),
        Change::Delete(row) if ch => target(format!("ALTER TABLE {from} DELETE"), row),
        Change::Update(row, s) => target(format!("UPDATE {from} SET {}", set(s)), row),
        Change::Delete(row) => target(format!("DELETE FROM {from}"), row),
        Change::Insert(s) if s.is_empty() && ch => format!("INSERT INTO {from} ({}) VALUES (DEFAULT);", quote_ident(columns.first()?)),
        Change::Insert(s) if s.is_empty() => format!("INSERT INTO {from} DEFAULT VALUES;"),
        Change::Insert(s) => format!(
            "INSERT INTO {from} ({}) VALUES ({});",
            s.iter().map(|&(c, _)| quote_ident(&columns[c])).collect::<Vec<_>>().join(", "),
            s.iter().map(|&(_, v)| val(v)).collect::<Vec<_>>().join(", ")
        ),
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

    /// Asks the server to stop the running query (Postgres, SQLite). Other drivers have no
    /// cancel request here; the caller stops waiting for the reply instead.
    // ponytail: SQL Server ATTENTION / ClickHouse KILL QUERY / Mongo killOp not wired.
    pub async fn cancel(&self) -> Result<bool> {
        match self {
            Self::Pg(c) => {
                // The token keeps the session's ssl mode; a TLS connector serves both cases.
                let tls = Tls::Require.connector()?.expect("Require has a connector");
                c.cancel_token().cancel_query(postgres_native_tls::MakeTlsConnector::new(tls)).await?;
                Ok(true)
            }
            Self::Sqlite(c) => {
                c.cancel();
                Ok(true)
            }
            _ => Ok(false),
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

    /// Runs grid edits atomically: all or nothing. Every statement must hit exactly one row,
    /// otherwise the whole save is rolled back (the row changed or vanished since it was fetched).
    pub async fn save(&self, stmts: &[String]) -> Result<()> {
        let miss = |i: usize| format!("change {} matched no row (changed or deleted since it was loaded?)", i + 1);
        match self {
            // One simple-query message is one implicit transaction; a DO block per change
            // raises (and so aborts it) when nothing matched.
            Self::Pg(c) => {
                if stmts.iter().any(|s| s.contains("$dbrust$")) {
                    return Err(Error::Other("a value contains $dbrust$; save it from the SQL editor".into()));
                }
                let sql: String = stmts
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("DO $dbrust$ BEGIN {s} IF NOT FOUND THEN RAISE EXCEPTION '{}'; END IF; END $dbrust$;\n", miss(i)))
                    .collect();
                c.simple_query(&sql).await?;
                Ok(())
            }
            Self::Mssql(c) => {
                let body: String = stmts
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("{s}\nIF @@ROWCOUNT <> 1 THROW 50000, '{}', 1;\n", miss(i)))
                    .collect();
                let sql = format!(
                    "BEGIN TRY\nBEGIN TRANSACTION;\n{body}COMMIT TRANSACTION;\nEND TRY\n\
                     BEGIN CATCH\nIF @@TRANCOUNT > 0 ROLLBACK TRANSACTION;\nTHROW;\nEND CATCH;"
                );
                c.run(&sql).await.map(|_| ())
            }
            Self::Sqlite(c) => c.save(stmts.to_vec(), miss).await,
            // No transactions: changes before a failing one stay applied.
            Self::ClickHouse(c) => {
                for (i, s) in stmts.iter().enumerate() {
                    c.run(s).await.map_err(|e| Error::Other(format!("change {}: {e} ({i} earlier change(s) already applied)", i + 1)))?;
                }
                Ok(())
            }
            Self::Mongo(c) => c.save(stmts, miss).await,
            _ => Err(Error::Other(format!("Editing isn't supported for {}", self.driver().name()))),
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
                "SELECT c.COLUMN_NAME, c.DATA_TYPE, CASE WHEN c.IS_NULLABLE = 'YES' THEN 1 ELSE 0 END, \
                 CASE WHEN EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
                 JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND k.TABLE_SCHEMA = tc.TABLE_SCHEMA \
                 WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME \
                 AND k.COLUMN_NAME = c.COLUMN_NAME) THEN 1 ELSE 0 END \
                 FROM INFORMATION_SCHEMA.COLUMNS c WHERE c.TABLE_SCHEMA = {s} AND c.TABLE_NAME = {t} \
                 ORDER BY c.ORDINAL_POSITION"
            ),
            Self::ClickHouse(_) => format!(
                "SELECT name, type, type LIKE 'Nullable(%', is_in_primary_key FROM system.columns \
                 WHERE database = {s} AND table = {t} ORDER BY position"
            ),
        };
        Ok(self
            .run(&sql)
            .await?
            .rows
            .iter()
            .map(|r| Column { name: cell(r, 0), data_type: cell(r, 1), nullable: truthy(r, 2), pk: truthy(r, 3) })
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

    /// CREATE statement of a table or view (DBeaver's "DDL" tab). Mongo: indexes + validator.
    pub async fn ddl(&self, schema: &str, table: &str) -> Result<String> {
        let lit = |v: &str| self.driver().lit(v);
        let (s, t) = (lit(schema), lit(table));
        let full = format!("{}.{}", quote_ident(schema), quote_ident(table));
        let text = |sql: String| async move { Ok::<_, Error>(self.run(&sql).await?.rows.iter().map(|r| cell(r, 0)).collect::<Vec<_>>()) };
        match self {
            Self::Pg(_) => {
                let rel = format!("{}::regclass", lit(&full));
                if let Some(v) = text(format!("SELECT pg_get_viewdef({rel}, true) WHERE (SELECT relkind FROM pg_class WHERE oid = {rel}) IN ('v', 'm')")).await?.pop() {
                    return Ok(format!("CREATE OR REPLACE VIEW {full} AS\n{}", v.trim_end()));
                }
                let cols = text(format!(
                    "SELECT '    ' || quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod) \
                     || COALESCE(' DEFAULT ' || pg_get_expr(d.adbin, d.adrelid), '') || CASE WHEN a.attnotnull THEN ' NOT NULL' ELSE '' END \
                     FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                     WHERE a.attrelid = {rel} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
                ))
                .await?;
                let cons = text(format!(
                    "SELECT '    CONSTRAINT ' || quote_ident(conname) || ' ' || pg_get_constraintdef(oid) FROM pg_constraint \
                     WHERE conrelid = {rel} AND contype IN ('p', 'u', 'f', 'c', 'x') ORDER BY contype = 'p' DESC, conname"
                ))
                .await?;
                let idx = text(format!(
                    "SELECT indexdef || ';' FROM pg_indexes i WHERE schemaname = {s} AND tablename = {t} \
                     AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = (quote_ident(i.schemaname) || '.' || quote_ident(i.indexname))::regclass) \
                     ORDER BY indexname"
                ))
                .await?;
                let body = cols.into_iter().chain(cons).collect::<Vec<_>>().join(",\n");
                Ok(format!("CREATE TABLE {full} (\n{body}\n);{}", idx.iter().map(|i| format!("\n{i}")).collect::<String>()))
            }
            Self::Mssql(_) => {
                let obj = lit(&format!("[{}].[{}]", schema.replace(']', "]]"), table.replace(']', "]]")));
                if let Some(v) = text(format!("SELECT OBJECT_DEFINITION(OBJECT_ID({obj})) WHERE OBJECTPROPERTY(OBJECT_ID({obj}), 'IsView') = 1")).await?.pop() {
                    return Ok(v);
                }
                let cols = text(format!(
                    "SELECT '    ' + QUOTENAME(c.name) + ' ' + ty.name \
                     + CASE WHEN ty.name IN ('varchar','char','varbinary','binary') THEN '(' + IIF(c.max_length = -1, 'max', CAST(c.max_length AS varchar)) + ')' \
                       WHEN ty.name IN ('nvarchar','nchar') THEN '(' + IIF(c.max_length = -1, 'max', CAST(c.max_length / 2 AS varchar)) + ')' \
                       WHEN ty.name IN ('decimal','numeric') THEN '(' + CAST(c.precision AS varchar) + ',' + CAST(c.scale AS varchar) + ')' ELSE '' END \
                     + IIF(c.is_identity = 1, ' IDENTITY', '') + IIF(c.is_nullable = 1, ' NULL', ' NOT NULL') \
                     + ISNULL(' DEFAULT ' + dc.definition, '') \
                     FROM sys.columns c JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
                     LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
                     WHERE c.object_id = OBJECT_ID({obj}) ORDER BY c.column_id"
                ))
                .await?;
                let pk = text(format!(
                    "SELECT '    CONSTRAINT ' + QUOTENAME(i.name) + ' PRIMARY KEY (' + STRING_AGG(QUOTENAME(c.name), ', ') WITHIN GROUP (ORDER BY ic.key_ordinal) + ')' \
                     FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                     JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
                     WHERE i.object_id = OBJECT_ID({obj}) AND i.is_primary_key = 1 GROUP BY i.name"
                ))
                .await?;
                let body = cols.into_iter().chain(pk).collect::<Vec<_>>().join(",\n");
                // ponytail: foreign keys, checks and secondary indexes not listed for SQL Server.
                Ok(format!("CREATE TABLE [{}].[{}] (\n{body}\n);", schema.replace(']', "]]"), table.replace(']', "]]")))
            }
            Self::ClickHouse(_) => Ok(text(format!("SHOW CREATE TABLE {full}")).await?.join("\n").replace("\\n", "\n")),
            Self::Sqlite(_) => {
                let sql = format!("SELECT sql || ';' FROM {}.sqlite_schema WHERE tbl_name = {t} AND sql IS NOT NULL ORDER BY type = 'table' DESC, name", quote_ident(schema));
                Ok(text(sql).await?.join("\n\n"))
            }
            Self::Mongo(c) => c.ddl(schema, table).await,
            Self::Redis(_) => Err(Error::Other("Redis keys have no DDL".into())),
        }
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
            "SELECT a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
             EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid AND i.indisprimary AND a.attnum = ANY (i.indkey)) \
             FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum",
            &[&schema, &table],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| Column { name: r.get(0), data_type: r.get(1), nullable: r.get(2), pk: r.get(3) })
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
        let none = BTreeMap::new();
        let pg = |filters, where_sql, sort, limit, offset| Page { filters, where_sql, sort, limit, offset };
        assert_eq!(
            page_query(Driver::Postgres, "public", "users", &pg(&f, "", None, Some(200), 0)),
            "SELECT * FROM \"public\".\"users\" WHERE \"id\"::text = '7' AND \"name\"::text ILIKE '%o''k%' LIMIT 200 OFFSET 0;"
        );
        assert_eq!(
            page_query(Driver::SqlServer, "dbo", "t", &pg(&none, "", None, Some(200), 400)),
            "SELECT * FROM \"dbo\".\"t\" ORDER BY (SELECT NULL) OFFSET 400 ROWS FETCH NEXT 200 ROWS ONLY;"
        );
        assert_eq!(
            page_query(Driver::SqlServer, "dbo", "t", &pg(&none, "", Some(("id", true)), Some(200), 0)),
            "SELECT * FROM \"dbo\".\"t\" ORDER BY \"id\" DESC OFFSET 0 ROWS FETCH NEXT 200 ROWS ONLY;"
        );
        assert_eq!(page_query(Driver::SqlServer, "dbo", "t", &pg(&none, "", None, None, 0)), "SELECT * FROM \"dbo\".\"t\";");
        assert!(page_query(Driver::Postgres, "s", "t", &pg(&f, "", Some(("name", false)), Some(200), 0)).ends_with("ORDER BY \"name\" LIMIT 200 OFFSET 0;"));
        assert!(page_query(Driver::ClickHouse, "db", "t", &pg(&f, "", None, Some(200), 0)).contains("toString(\"name\") ILIKE '%o\\'k%'"));
        assert_eq!(page_query(Driver::Redis, "keys", "a b", &pg(&f, "", None, Some(200), 0)), "KEYVIEW \"a b\"");
        assert!(page_query(Driver::Sqlite, "main", "t", &pg(&f, "", None, Some(200), 0)).contains("CAST(\"name\" AS TEXT) LIKE '%o''k%'"));
        assert_eq!(
            count_query(Driver::Sqlite, "main", "t", &pg(&f, "id > 5 OR x", None, Some(200), 0)).unwrap(),
            "SELECT COUNT(*) FROM \"main\".\"t\" WHERE (id > 5 OR x) AND CAST(\"id\" AS TEXT) = '7' AND CAST(\"name\" AS TEXT) LIKE '%o''k%';"
        );
    }

    #[test]
    fn builds_changes() {
        let cols = ["id".to_string(), "name".to_string()];
        let row = [Some("7".to_string()), None];
        let sql = |d, keys: &[usize], c: &Change| change_sql(d, "s", "t", &cols, keys, c);
        let upd = Change::Update(&row, vec![(1, Some("o'k"))]);
        assert_eq!(
            sql(Driver::Postgres, &[], &upd).unwrap(),
            "UPDATE \"s\".\"t\" SET \"name\" = 'o''k' WHERE ctid = (SELECT ctid FROM \"s\".\"t\" WHERE \"id\"::text = '7' AND \"name\" IS NULL LIMIT 1);"
        );
        assert_eq!(sql(Driver::Postgres, &[0], &upd).unwrap(), "UPDATE \"s\".\"t\" SET \"name\" = 'o''k' WHERE \"id\" = '7';");
        assert!(sql(Driver::SqlServer, &[], &Change::Delete(&row)).unwrap().starts_with("DELETE TOP (1) FROM \"s\".\"t\" WHERE"));
        assert!(sql(Driver::Sqlite, &[], &Change::Delete(&row)).unwrap().contains("WHERE rowid = (SELECT rowid"));
        assert_eq!(sql(Driver::Sqlite, &[0], &Change::Insert(vec![(1, None)])).unwrap(), "INSERT INTO \"s\".\"t\" (\"name\") VALUES (NULL);");
        assert_eq!(sql(Driver::Postgres, &[0], &Change::Insert(vec![])).unwrap(), "INSERT INTO \"s\".\"t\" DEFAULT VALUES;");
        assert!(sql(Driver::MongoDb, &[], &upd).is_none());
        let ch = sql(Driver::ClickHouse, &[0], &upd).unwrap();
        assert!(ch.starts_with("ALTER TABLE \"s\".\"t\" UPDATE \"name\" = 'o\\'k' WHERE \"id\" = '7' AND (SELECT throwIf(count() <> 1"), "{ch}");
        assert!(ch.ends_with("SETTINGS mutations_sync = 2;"), "{ch}");
        assert!(sql(Driver::ClickHouse, &[], &Change::Delete(&row)).unwrap().starts_with("ALTER TABLE \"s\".\"t\" DELETE WHERE toString(\"id\") = '7' AND \"name\" IS NULL"));
        assert_eq!(sql(Driver::ClickHouse, &[], &Change::Insert(vec![])).unwrap(), "INSERT INTO \"s\".\"t\" (\"id\") VALUES (DEFAULT);");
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

    /// Requires a running server: DBRUST_TEST_PG_USER=postgres [DBRUST_TEST_PG_PASSWORD=..] [DBRUST_TEST_PG_PORT=..]
    /// [DBRUST_TEST_PG_TLS=1] [DBRUST_TEST_PG_DRIVER=sqlserver] cargo test roundtrip
    #[tokio::test]
    async fn roundtrip_against_server() {
        let Ok(user) = std::env::var("DBRUST_TEST_PG_USER") else {
            return;
        };
        // DBRUST_TEST_PG_DRIVER=sqlserver runs the same checks on SQL Server (schema dbo, db master).
        let driver = std::env::var("DBRUST_TEST_PG_DRIVER").map_or(Driver::Postgres, |d| {
            *Driver::ALL.iter().find(|x| x.scheme() == d).expect("driver scheme")
        });
        let ms = driver == Driver::SqlServer;
        let schema = if ms { "dbo" } else { "public" };
        let cfg = Config {
            driver,
            host: "localhost".into(),
            port: std::env::var("DBRUST_TEST_PG_PORT").map_or(driver.default_port(), |p| p.parse().unwrap()),
            user,
            password: std::env::var("DBRUST_TEST_PG_PASSWORD").unwrap_or_default(),
            dbname: driver.default_db().into(),
            tls: std::env::var("DBRUST_TEST_PG_TLS").map_or(Tls::Off, |_| Tls::Require),
            ssh: Ssh::default(),
        };
        if cfg.tls != Tls::Off {
            // Self-signed test server: "Verify full" must refuse it.
            assert!(connect(&Config { tls: Tls::Verify, ..cfg.clone() }).await.is_err());
        }
        let s = connect(&cfg).await.unwrap();
        let r = s.run(if ms { "SELECT 1 AS a, CAST(NULL AS nvarchar) AS b" } else { "SELECT 1 AS a, NULL::text AS b" }).await.unwrap();
        assert_eq!(r.columns, ["a", "b"]);
        assert_eq!(r.rows, vec![vec![Some("1".into()), None]]);
        assert!(s.schemas().await.unwrap().contains(&schema.to_string()));
        assert!(!s.databases().await.unwrap().is_empty());
        for t in s.tables(schema).await.unwrap() {
            assert!(!s.columns(schema, &t.name).await.unwrap().is_empty());
        }
        let err = s.run("SELECT * FROM no_such_table_xyz").await.unwrap_err();
        assert!(err.to_string().contains("no_such_table_xyz"), "{err}");

        // Grid save: all-or-nothing, and a change matching no row aborts the whole batch.
        let text = if ms { "nvarchar(50)" } else { "text" };
        s.run(&format!("DROP TABLE IF EXISTS dbrust_t; CREATE TABLE dbrust_t (id int PRIMARY KEY, name {text}); INSERT INTO dbrust_t VALUES (1, 'a'), (2, 'b')")).await.unwrap();
        let c = s.columns(schema, "dbrust_t").await.unwrap();
        assert!(c[0].pk && !c[1].pk, "pk detection");
        let ddl = s.ddl(schema, "dbrust_t").await.unwrap();
        assert!(ddl.starts_with("CREATE TABLE") && ddl.contains("PRIMARY KEY") && ddl.contains("name"), "{ddl}");
        let cols = ["id".to_string(), "name".to_string()];
        let row1 = [Some("1".to_string()), Some("a".to_string())];
        let sql = |keys: &[usize], c: &Change| change_sql(driver, schema, "dbrust_t", &cols, keys, c).unwrap();
        let upd = sql(&[0], &Change::Update(&row1, vec![(1, Some("it's"))]));
        let gone = sql(&[0], &Change::Delete(&[Some("9".into()), None]));
        let err = s.save(&[upd.clone(), gone]).await.unwrap_err();
        assert!(err.to_string().contains("change 2 matched no row"), "{err}");
        let names = "SELECT name FROM dbrust_t ORDER BY id";
        assert_eq!(s.run(names).await.unwrap().rows[0][0].as_deref(), Some("a"));
        let ins = sql(&[0], &Change::Insert(vec![(0, Some("3"))]));
        let del = sql(&[], &Change::Delete(&[Some("2".into()), Some("b".into())]));
        s.save(&[upd, ins, del]).await.unwrap();
        assert_eq!(s.run(names).await.unwrap().rows, vec![vec![Some("it's".into())], vec![None]]);
        // Paging + count as the Data tab builds them.
        let none = BTreeMap::new();
        let page = Page { filters: &none, sort: Some(("id", true)), limit: Some(1), offset: 1, ..Default::default() };
        assert_eq!(s.run(&page_query(driver, schema, "dbrust_t", &page)).await.unwrap().rows, vec![vec![Some("1".into()), Some("it's".into())]]);
        assert_eq!(s.run(&count_query(driver, schema, "dbrust_t", &page).unwrap()).await.unwrap().rows[0][0].as_deref(), Some("2"));
        s.run("DROP TABLE dbrust_t").await.unwrap();
    }

}

/// Grid edits against a live ClickHouse: DBRUST_TEST_CH=host:port:password cargo test clickhouse_edits
#[cfg(test)]
#[tokio::test]
async fn clickhouse_edits() {
    let Ok(spec) = std::env::var("DBRUST_TEST_CH") else { return };
    let mut it = spec.splitn(3, ':');
    let (host, port, password) = (it.next().unwrap(), it.next().unwrap().parse().unwrap(), it.next().unwrap_or(""));
    let c = Config { driver: Driver::ClickHouse, host: host.into(), port, user: "default".into(), password: password.into(), dbname: "default".into(), ..Default::default() };
    let s = connect(&c).await.unwrap();
    s.run("DROP TABLE IF EXISTS dbrust_e").await.unwrap();
    s.run("CREATE TABLE dbrust_e (id UInt32, name String, score Nullable(Float64), tags Array(String)) ENGINE = MergeTree ORDER BY id").await.unwrap();
    s.run("INSERT INTO dbrust_e VALUES (1, 'a', NULL, ['x']), (2, 'b', 1.5, []), (2, 'b', 1.5, [])").await.unwrap();
    let cols: Vec<String> = ["id", "name", "score", "tags"].map(String::from).into();
    let sql = |keys: &[usize], c: &Change| change_sql(Driver::ClickHouse, "default", "dbrust_e", &cols, keys, c).unwrap();
    let r1 = [Some("1".to_string()), Some("a".into()), None, Some("['x']".into())];
    let dup = [Some("2".to_string()), Some("b".into()), Some("1.5".into()), Some("[]".into())];
    // Duplicate rows: refused, nothing changed.
    let err = s.save(&[sql(&[], &Change::Delete(&dup))]).await.unwrap_err();
    assert!(err.to_string().contains("change 1") && err.to_string().contains("matched 0 or several rows"), "{err}");
    let upd = sql(&[], &Change::Update(&r1, vec![(1, Some("it's")), (2, Some("2.25")), (3, Some("['y','z']"))]));
    let ins = sql(&[0], &Change::Insert(vec![(0, Some("3")), (1, Some("new"))]));
    s.save(&[upd, ins]).await.unwrap();
    let after = s.run("SELECT id, name, score, tags FROM dbrust_e ORDER BY id, name").await.unwrap().rows;
    assert_eq!(after[0], vec![Some("1".into()), Some("it's".into()), Some("2.25".into()), Some("['y','z']".into())]);
    assert_eq!(after.len(), 4);
    let r3 = [Some("3".to_string()), Some("new".into()), None, Some("[]".into())];
    s.save(&[sql(&[0], &Change::Delete(&r3))]).await.unwrap();
    assert_eq!(s.run("SELECT count() FROM dbrust_e").await.unwrap().rows[0][0].as_deref(), Some("3"));
    s.run("DROP TABLE dbrust_e").await.unwrap();
}

/// TLS against a live server with a self-signed certificate:
/// DBRUST_TEST_TLS=redis:localhost:56380 (or clickhouse:host:8443, mongodb:host:27017) cargo test tls_live
/// Require must connect and run a query; Verify full must refuse the certificate.
#[cfg(test)]
#[tokio::test]
async fn tls_live() {
    let Ok(spec) = std::env::var("DBRUST_TEST_TLS") else { return };
    let [driver, host, port] = spec.splitn(3, ':').collect::<Vec<_>>()[..] else { panic!("driver:host:port") };
    let driver = *Driver::ALL.iter().find(|d| d.scheme() == driver).expect("driver");
    let cfg = Config {
        driver,
        host: host.into(),
        port: port.parse().unwrap(),
        user: std::env::var("DBRUST_TEST_TLS_USER").unwrap_or_default(),
        password: std::env::var("DBRUST_TEST_TLS_PASSWORD").unwrap_or_default(),
        dbname: driver.default_db().into(),
        tls: Tls::Require,
        ssh: Ssh::default(),
    };
    let q = match driver {
        Driver::Redis => "PING",
        Driver::MongoDb => "{\"ping\": 1}",
        _ => "SELECT 1",
    };
    connect(&cfg).await.unwrap().run(q).await.unwrap();
    assert!(connect(&Config { tls: Tls::Off, ..cfg.clone() }).await.is_err(), "plain connect must fail on a TLS-only port");
    assert!(connect(&Config { tls: Tls::Verify, ..cfg }).await.is_err(), "self-signed cert must be refused");
}

/// MongoDB against a live server: DBRUST_TEST_MONGO=localhost:27017 cargo test mongo_live
#[cfg(test)]
#[tokio::test]
async fn mongo_live() {
    let Ok(addr) = std::env::var("DBRUST_TEST_MONGO") else { return };
    let (host, port) = addr.split_once(':').expect("host:port");
    let cfg = Config { driver: Driver::MongoDb, host: host.into(), port: port.parse().unwrap(), dbname: "dbrust_test".into(), ..Default::default() };
    let s = connect(&cfg).await.unwrap();
    s.run(r#"db.t.drop()"#).await.ok();
    s.run(r#"db.t.insertMany([{"_id": 1, "name": "a", "n": 5}, {"_id": 2, "name": "b", "n": 7, "x": {"y": 1}}])"#).await.unwrap();
    assert!(s.schemas().await.unwrap().contains(&"dbrust_test".to_string()));
    let cols: Vec<_> = s.columns("dbrust_test", "t").await.unwrap().into_iter().map(|c| (c.name, c.pk)).collect();
    assert!(cols.contains(&("_id".into(), true)) && cols.iter().any(|c| c.0 == "x"), "{cols:?}");
    let f = BTreeMap::from([("name".to_string(), "=b".to_string())]);
    let p = Page { filters: &f, where_sql: r#"{"n": {"$gt": 1}}"#, sort: Some(("n", true)), limit: Some(10), ..Default::default() };
    let r = s.run(&page_query(Driver::MongoDb, "dbrust_test", "t", &p)).await.unwrap();
    assert_eq!(r.rows.len(), 1, "{r:?}");
    let n = s.run(&count_query(Driver::MongoDb, "dbrust_test", "t", &p).unwrap()).await.unwrap();
    assert_eq!(n.rows[0][0].as_deref(), Some("1"));

    // Grid edits: typed values kept, a miss reported.
    let cols: Vec<String> = ["_id", "name", "n", "x"].map(String::from).into();
    let row = [Some("2".into()), Some("b".into()), Some("7".into()), Some(r#"{"y":1}"#.into())];
    let ch = |c: &Change| change_sql(Driver::MongoDb, "dbrust_test", "t", &cols, &[0], c).unwrap();
    let upd = ch(&Change::Update(&row, vec![(1, Some("it's")), (2, Some("8")), (3, Some(r#"{"y":2}"#))]));
    let ins = ch(&Change::Insert(vec![(0, Some("3")), (1, Some("c"))]));
    let del = ch(&Change::Delete(&[Some("1".into()), None, None, None]));
    s.save(&[upd, ins, del]).await.unwrap();
    let r = s.run(r#"db.t.find({}).sort({"_id": 1})"#).await.unwrap();
    assert_eq!(r.rows.len(), 2, "{r:?}");
    assert_eq!(r.rows[0], vec![Some("2".into()), Some("it's".into()), Some("8".into()), Some(r#"{"y":2}"#.into())]);
    s.run(r#"db.t.createIndex({"name": 1}, {"unique": true})"#).await.ok();
    let ddl = s.ddl("dbrust_test", "t").await.unwrap();
    assert!(ddl.contains("createCollection(\"t\"") && ddl.contains(r#"createIndex({"name":1}"#) && ddl.contains("unique"), "{ddl}");
    let gone = ch(&Change::Delete(&[Some("99".into()), None, None, None]));
    assert!(s.save(&[gone]).await.unwrap_err().to_string().contains("change 1 matched no row"));
    s.run(r#"{"dropDatabase": 1}"#).await.unwrap();
}

/// SSH tunnel to a Postgres only the SSH host can reach:
/// DBRUST_TEST_SSH="user@host:port:/key" DBRUST_TEST_SSH_DB="pg-host:5432:password" cargo test ssh_live
#[cfg(test)]
#[tokio::test]
async fn ssh_live() {
    let (Ok(ssh), Ok(db)) = (std::env::var("DBRUST_TEST_SSH"), std::env::var("DBRUST_TEST_SSH_DB")) else { return };
    let (user, rest) = ssh.split_once('@').unwrap();
    let [host, port, key] = rest.splitn(3, ':').collect::<Vec<_>>()[..] else { panic!("user@host:port:key") };
    let [db_host, db_port, password] = db.splitn(3, ':').collect::<Vec<_>>()[..] else { panic!("host:port:password") };
    let ssh = Ssh { host: host.into(), port: port.parse().unwrap(), user: user.into(), key: key.into() };
    let cfg = Config {
        driver: Driver::Postgres,
        host: db_host.into(),
        port: db_port.parse().unwrap(),
        user: "postgres".into(),
        password: password.into(),
        dbname: "postgres".into(),
        ssh,
        ..Default::default()
    };
    let live = open(&cfg).await.unwrap();
    assert_eq!(live.run("SELECT 1").await.unwrap().rows, vec![vec![Some("1".into())]]);
    // A wrong key must fail fast with ssh's message, not hang on a prompt.
    let bad = Config { ssh: Ssh { key: "/nonexistent".into(), ..cfg.ssh.clone() }, ..cfg.clone() };
    let t = std::time::Instant::now();
    let err = open(&bad).await.err().expect("bad key must fail").to_string();
    assert!(err.contains("SSH tunnel failed") && t.elapsed().as_secs() < 15, "{err}");
}

/// Byte ranges of the statements in a SQL script, split on `;` and on blank lines
/// (DBeaver's "blank line is a delimiter"), ignoring those inside quotes, comments and
/// Postgres $tag$ bodies. Empty / comment-only pieces are dropped.
pub fn split_sql(s: &str) -> Vec<std::ops::Range<usize>> {
    let b = s.as_bytes();
    let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
    let push = |from: usize, to: usize, out: &mut Vec<std::ops::Range<usize>>| {
        let piece = &s[from..to];
        let code = piece.lines().map(|l| l.split("--").next().unwrap_or("")).collect::<String>();
        if !code.trim().is_empty() {
            let lead = piece.len() - piece.trim_start().len();
            out.push(from + lead..from + piece.trim_end().len());
        }
    };
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`' | b'[') => {
                let close = if q == b'[' { b']' } else { q };
                i += 1;
                while i < b.len() && b[i] != close {
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = s[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 1);
            }
            b'$' => {
                // $tag$ … $tag$ (tag may be empty); a lone $1 parameter is not one.
                let tag_end = s[i + 1..].find(|c: char| !(c.is_alphanumeric() || c == '_')).map(|e| i + 1 + e);
                if let Some(e) = tag_end.filter(|&e| b[e] == b'$' && !b[i + 1].is_ascii_digit()) {
                    let tag = &s[i..=e];
                    i = s[e + 1..].find(tag).map_or(b.len(), |f| e + 1 + f + tag.len() - 1);
                }
            }
            b';' => {
                push(start, i, &mut out);
                start = i + 1;
            }
            b'\n' if s[i + 1..].starts_with('\n') || s[i + 1..].starts_with("\r\n") => {
                push(start, i, &mut out);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    push(start, s.len().max(start), &mut out);
    out
}

/// The statement at byte `cursor` (or the nearest one before it).
pub fn statement_at(s: &str, cursor: usize) -> Option<&str> {
    let all = split_sql(s);
    all.iter().find(|r| cursor <= r.end + 1 && cursor >= r.start).or_else(|| all.iter().rev().find(|r| r.end <= cursor)).or(all.first()).map(|r| &s[r.clone()])
}

#[cfg(test)]
#[test]
fn splits_scripts() {
    let s = "select 1; select ';' as x;\n\n-- note\nselect 2\n\nDO $$ BEGIN PERFORM 1; END $$;\nselect [a;b] /* ; */ from t";
    let parts: Vec<&str> = split_sql(s).into_iter().map(|r| &s[r]).collect();
    assert_eq!(parts, ["select 1", "select ';' as x", "-- note\nselect 2", "DO $$ BEGIN PERFORM 1; END $$", "select [a;b] /* ; */ from t"]);
    assert_eq!(split_sql("-- only\n;  ;"), vec![]);
    assert_eq!(statement_at(s, 3), Some("select 1"));
    assert_eq!(statement_at(s, s.find("PERFORM").unwrap()), Some("DO $$ BEGIN PERFORM 1; END $$"));
    assert_eq!(statement_at(s, 8), Some("select 1"), "caret right after the ;");
    assert_eq!(statement_at("select $1", 0), Some("select $1"));
}

#[cfg(test)]
#[tokio::test]
async fn sqlite_ddl() {
    let path = std::env::temp_dir().join(format!("dbrust-ddl-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, n TEXT); CREATE INDEX t_n ON t(n);").unwrap();
    let s = connect(&Config { driver: Driver::Sqlite, host: path.display().to_string(), ..Default::default() }).await.unwrap();
    assert_eq!(s.ddl("main", "t").await.unwrap(), "CREATE TABLE t (id INTEGER PRIMARY KEY, n TEXT);\n\nCREATE INDEX t_n ON t(n);");
    let _ = std::fs::remove_file(&path);
}

#[cfg(test)]
#[test]
fn table_ops_and_templates() {
    let ops = table_ops(Driver::Postgres, "s", "t\"x", false);
    assert_eq!(ops.iter().map(|o| o.1.as_str()).collect::<Vec<_>>(), ["TRUNCATE TABLE \"s\".\"t\"\"x\";", "DROP TABLE \"s\".\"t\"\"x\";"]);
    assert_eq!(table_ops(Driver::Sqlite, "main", "t", false)[0].1, "DELETE FROM \"main\".\"t\";");
    assert_eq!(table_ops(Driver::Postgres, "s", "v", true)[0].1, "DROP VIEW \"s\".\"v\";");
    assert!(table_ops(Driver::MongoDb, "db", "c", false)[1].1.ends_with(".getCollection(\"c\").drop()"));
    for d in Driver::ALL {
        assert!(!create_table_template(d, "s").is_empty());
    }
}
