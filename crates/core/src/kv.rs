//! Redis: keys are shown as "tables" under one pseudo schema; the editor runs raw commands.

use redis::{IntoConnectionInfo, Value, aio::MultiplexedConnection};

use crate::{Column, Config, Error, QueryResult, Relation, Result};

pub const SCHEMA: &str = "keys";
/// Pseudo-command the Data tab uses to show a key of any type.
pub const VIEW: &str = "KEYVIEW";
// ponytail: navigator lists at most this many keys and KEYVIEW the first 1000 elements; add paging if needed.
const MAX_KEYS: usize = 5000;

pub struct Conn(MultiplexedConnection);

pub async fn connect(c: &Config) -> Result<Conn> {
    let db = c.dbname.trim().parse().unwrap_or(0);
    let mut settings = redis::RedisConnectionInfo::default().set_db(db);
    if !c.user.is_empty() {
        settings = settings.set_username(&c.user);
    }
    if !c.password.is_empty() {
        settings = settings.set_password(&c.password);
    }
    let addr = match c.tls {
        crate::Tls::Off => redis::ConnectionAddr::Tcp(c.host.clone(), c.port),
        t => redis::ConnectionAddr::TcpTls {
            host: c.host.clone(),
            port: c.port,
            insecure: t == crate::Tls::Require,
            tls_params: None,
        },
    };
    let info = addr
        .into_connection_info()?
        .set_redis_settings(settings);
    let client = redis::Client::open(info)?;
    Ok(Conn(client.get_multiplexed_async_connection().await?))
}

impl Conn {
    /// One command per line, e.g. `HGETALL user:1`; the last result is shown.
    pub async fn run(&self, text: &str) -> Result<QueryResult> {
        let mut last = QueryResult::default();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let args = split(line)?;
            last = if args[0].eq_ignore_ascii_case(VIEW) {
                let key = args.get(1).ok_or_else(|| Error::Other(format!("usage: {VIEW} <key>")))?;
                self.view(key).await?
            } else {
                let mut cmd = redis::cmd(&args[0]);
                for a in &args[1..] {
                    cmd.arg(a);
                }
                table(cmd.query_async(&mut self.0.clone()).await?)
            };
        }
        Ok(last)
    }

    pub async fn version(&self) -> Result<String> {
        let info: String = redis::cmd("INFO").arg("server").query_async(&mut self.0.clone()).await?;
        Ok(info
            .lines()
            .find_map(|l| l.strip_prefix("redis_version:"))
            .map_or(info.clone(), |v| format!("Redis {v}")))
    }

    pub async fn keys(&self) -> Result<Vec<Relation>> {
        let mut c = self.0.clone();
        let (mut cursor, mut keys) = (0u64, Vec::new());
        loop {
            let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut c)
                .await?;
            keys.extend(batch);
            cursor = next;
            if cursor == 0 || keys.len() >= MAX_KEYS {
                break;
            }
        }
        keys.sort();
        keys.dedup();
        keys.truncate(MAX_KEYS);
        Ok(keys.into_iter().map(|name| Relation { name, view: false }).collect())
    }

    /// Shown in the Properties tab.
    pub async fn key_info(&self, key: &str) -> Result<Vec<Column>> {
        let mut c = self.0.clone();
        let ty: String = redis::cmd("TYPE").arg(key).query_async(&mut c).await?;
        let ttl: i64 = redis::cmd("TTL").arg(key).query_async(&mut c).await?;
        Ok(vec![
            Column { name: "type".into(), data_type: ty, nullable: false, pk: false },
            Column { name: "ttl".into(), data_type: ttl.to_string(), nullable: false, pk: false },
        ])
    }

    async fn view(&self, key: &str) -> Result<QueryResult> {
        let mut c = self.0.clone();
        let ty: String = redis::cmd("TYPE").arg(key).query_async(&mut c).await?;
        let (name, extra, cols): (&str, &[&str], &[&str]) = match ty.as_str() {
            "hash" => ("HGETALL", &[], &["field", "value"]),
            "list" => ("LRANGE", &["0", "999"], &["value"]),
            "set" => ("SMEMBERS", &[], &["member"]),
            "zset" => ("ZRANGE", &["0", "999", "WITHSCORES"], &["member", "score"]),
            "stream" => ("XRANGE", &["-", "+", "COUNT", "1000"], &["id", "fields"]),
            "none" => return Err(Error::Other(format!("key not found: {key}"))),
            _ => ("GET", &[], &["value"]),
        };
        let mut cmd = redis::cmd(name);
        cmd.arg(key).arg(extra);
        let rows = match cmd.query_async(&mut c).await? {
            Value::Map(m) => m.into_iter().map(|(k, v)| vec![fmt(k), fmt(v)]).collect(),
            Value::Array(a) | Value::Set(a) if cols.len() == 2 => pairs(a),
            v => table(v).rows,
        };
        Ok(QueryResult { columns: cols.iter().map(|s| s.to_string()).collect(), rows, affected: None })
    }
}

/// Flat `[k, v, k, v]` (RESP2 hashes/zsets) or `[[id, fields], ...]` (streams) into 2-column rows.
fn pairs(a: Vec<Value>) -> Vec<Vec<Option<String>>> {
    let mut rows = Vec::new();
    let mut it = a.into_iter();
    while let Some(v) = it.next() {
        match v {
            Value::Array(inner) if inner.len() == 2 => rows.push(inner.into_iter().map(fmt).collect()),
            v => rows.push(vec![fmt(v), it.next().and_then(fmt)]),
        }
    }
    rows
}

fn table(v: Value) -> QueryResult {
    let (columns, rows) = match v {
        Value::Map(m) => (vec!["field", "value"], m.into_iter().map(|(k, v)| vec![fmt(k), fmt(v)]).collect()),
        Value::Array(a) | Value::Set(a) => (vec!["value"], a.into_iter().map(|v| vec![fmt(v)]).collect()),
        v => (vec!["value"], vec![vec![fmt(v)]]),
    };
    QueryResult { columns: columns.into_iter().map(String::from).collect(), rows, affected: None }
}

fn fmt(v: Value) -> Option<String> {
    let join = |items: Vec<String>| items.join(", ");
    Some(match v {
        Value::Nil => return None,
        Value::Int(i) => i.to_string(),
        Value::BulkString(b) => String::from_utf8_lossy(&b).into_owned(),
        Value::SimpleString(s) => s,
        Value::Okay => "OK".into(),
        Value::Double(d) => d.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::VerbatimString { text, .. } => text,
        Value::Array(a) | Value::Set(a) => {
            format!("[{}]", join(a.into_iter().map(|v| fmt(v).unwrap_or_else(|| "nil".into())).collect()))
        }
        Value::Map(m) => format!(
            "{{{}}}",
            join(m.into_iter().map(|(k, v)| format!("{}: {}", fmt(k).unwrap_or_default(), fmt(v).unwrap_or_default())).collect())
        ),
        other => format!("{other:?}"),
    })
}

/// redis-cli style argument splitting: whitespace-separated, `"..."` / `'...'` quoting.
fn split(line: &str) -> Result<Vec<String>> {
    let (mut args, mut cur, mut quote, mut quoted) = (Vec::new(), String::new(), None, false);
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => {
                if let Some(n) = it.next() {
                    cur.push(match n {
                        'n' => '\n',
                        't' => '\t',
                        o => o,
                    });
                }
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => (quote, quoted) = (Some(c), true),
            None if c.is_whitespace() => {
                if quoted || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                    quoted = false;
                }
            }
            None => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err(Error::Other("unbalanced quotes".into()));
    }
    if quoted || !cur.is_empty() {
        args.push(cur);
    }
    if args.is_empty() {
        return Err(Error::Other("empty command".into()));
    }
    Ok(args)
}

/// Inverse of `split` for one argument.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_redis_cli() {
        assert_eq!(split("SET k 'a b' \"x\\\"y\" \"\"").unwrap(), ["SET", "k", "a b", "x\"y", ""]);
        let key = "we\\ird \"key\"";
        assert_eq!(split(&format!("GET {}", quote(key))).unwrap(), ["GET", key]);
        assert!(split("GET \"open").is_err());
        assert_eq!(
            pairs(vec![Value::BulkString(b"f".to_vec()), Value::Int(1)]),
            vec![vec![Some("f".to_string()), Some("1".to_string())]]
        );
    }
}
