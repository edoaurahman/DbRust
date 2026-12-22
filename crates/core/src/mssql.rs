//! SQL Server over TDS (tiberius).

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use futures_util::TryStreamExt;
use tiberius::{AuthMethod, Client, ColumnData, FromSql, QueryItem};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::{Config, QueryResult, Result};

/// tiberius needs `&mut Client`; the mutex serialises queries on one connection.
pub struct Conn(Mutex<Client<Compat<TcpStream>>>);

pub async fn connect(c: &Config) -> Result<Conn> {
    let mut cfg = tiberius::Config::new();
    cfg.host(&c.host);
    cfg.port(c.port);
    cfg.database(&c.dbname);
    cfg.application_name("DbRust");
    cfg.authentication(AuthMethod::sql_server(&c.user, &c.password));
    // SQL Server always negotiates TLS for the login; Off/Require trust its (usually self-signed) certificate.
    match c.tls {
        crate::Tls::Off => cfg.trust_cert(),
        crate::Tls::Require => {
            cfg.encryption(tiberius::EncryptionLevel::Required);
            cfg.trust_cert();
        }
        crate::Tls::Verify => cfg.encryption(tiberius::EncryptionLevel::Required),
    }
    let tcp = TcpStream::connect(cfg.get_addr()).await?;
    tcp.set_nodelay(true)?;
    Ok(Conn(Mutex::new(Client::connect(cfg, tcp.compat_write()).await?)))
}

impl Conn {
    // ponytail: rows-affected for DML isn't reported (tiberius hides DONE counts in simple_query).
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        let mut client = self.0.lock().await;
        let mut stream = client.simple_query(sql).await?;
        let mut result = QueryResult::default();
        while let Some(item) = stream.try_next().await? {
            match item {
                QueryItem::Metadata(m) => {
                    result = QueryResult {
                        columns: m.columns().iter().map(|c| c.name().to_owned()).collect(),
                        ..Default::default()
                    };
                }
                QueryItem::Row(row) => result.rows.push(row.into_iter().map(|v| text(&v)).collect()),
            }
        }
        Ok(result)
    }
}

#[allow(unreachable_patterns)]
fn text(v: &ColumnData<'static>) -> Option<String> {
    Some(match v {
        ColumnData::U8(x) => x.as_ref()?.to_string(),
        ColumnData::I16(x) => x.as_ref()?.to_string(),
        ColumnData::I32(x) => x.as_ref()?.to_string(),
        ColumnData::I64(x) => x.as_ref()?.to_string(),
        ColumnData::F32(x) => x.as_ref()?.to_string(),
        ColumnData::F64(x) => x.as_ref()?.to_string(),
        ColumnData::Bit(x) => x.as_ref()?.to_string(),
        ColumnData::String(x) => x.as_ref()?.to_string(),
        ColumnData::Guid(x) => x.as_ref()?.to_string(),
        ColumnData::Numeric(x) => x.as_ref()?.to_string(),
        ColumnData::Xml(x) => x.as_ref()?.to_string(),
        ColumnData::Binary(x) => {
            let hex: String = x.as_ref()?.iter().map(|b| format!("{b:02X}")).collect();
            format!("0x{hex}")
        }
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(v).ok()??.to_string()
        }
        ColumnData::Date(_) => NaiveDate::from_sql(v).ok()??.to_string(),
        ColumnData::Time(_) => NaiveTime::from_sql(v).ok()??.to_string(),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(v).ok()??.to_string(),
        _ => return None,
    })
}
