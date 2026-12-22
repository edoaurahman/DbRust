//! ClickHouse over its HTTP interface (no extra dependency).

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

use crate::{Config, Error, QueryResult, Result};

pub struct Conn {
    tls: Option<tokio_native_tls::TlsConnector>,
    host: String,
    port: u16,
    user: String,
    password: String,
    db: String,
}

pub async fn connect(c: &Config) -> Result<Conn> {
    // Credentials go into HTTP headers: refuse anything that could inject a header.
    if [&c.host, &c.user, &c.password].iter().any(|s| s.contains(['\r', '\n'])) {
        return Err(Error::Other("host/user/password must not contain line breaks".into()));
    }
    let conn = Conn {
        tls: c.tls.connector()?.map(Into::into),
        host: c.host.clone(),
        port: c.port,
        user: c.user.clone(),
        password: c.password.clone(),
        db: c.dbname.clone(),
    };
    conn.run("SELECT 1").await?;
    Ok(conn)
}

impl Conn {
    pub async fn run(&self, sql: &str) -> Result<QueryResult> {
        Ok(parse_tsv(&String::from_utf8_lossy(&self.post(sql).await?)))
    }

    // ponytail: one connection per query (HTTP/1.0); add keep-alive if latency matters.
    async fn post(&self, sql: &str) -> Result<Vec<u8>> {
        let tcp = TcpStream::connect((self.host.as_str(), self.port)).await?;
        let head = format!(
            "POST /?database={}&default_format=TabSeparatedWithNames HTTP/1.0\r\n\
             Host: {}\r\nX-ClickHouse-User: {}\r\nX-ClickHouse-Key: {}\r\n\
             Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            urlencode(&self.db),
            self.host,
            self.user,
            self.password,
            sql.len()
        );
        let req = [head.as_bytes(), sql.as_bytes()].concat();
        let raw = match &self.tls {
            Some(tls) => {
                let s = tls.connect(&self.host, tcp).await.map_err(|e| Error::Other(format!("TLS: {e}")))?;
                exchange(s, &req).await?
            }
            None => exchange(tcp, &req).await?,
        };
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| Error::Other("malformed HTTP response from ClickHouse".into()))?;
        let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
        let mut body = raw[split + 4..].to_vec();
        if head.contains("transfer-encoding: chunked") {
            body = dechunk(&body);
        }
        if head.split(' ').nth(1) != Some("200") {
            return Err(Error::Other(String::from_utf8_lossy(&body).trim().to_string()));
        }
        Ok(body)
    }
}

async fn exchange(mut s: impl AsyncRead + AsyncWrite + Unpin, req: &[u8]) -> Result<Vec<u8>> {
    s.write_all(req).await?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await?;
    Ok(raw)
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = b.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&b[..i]).unwrap_or("0");
        let n = usize::from_str_radix(size.split(';').next().unwrap_or("0").trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        let start = i + 2;
        out.extend_from_slice(&b[start..(start + n).min(b.len())]);
        b = &b[(start + n + 2).min(b.len())..];
    }
    out
}

/// TabSeparatedWithNames: header line, then rows; `\N` = NULL; tabs/newlines are escaped.
fn parse_tsv(body: &str) -> QueryResult {
    let mut lines = body.lines();
    let columns = match lines.next() {
        Some(h) if !h.is_empty() => h.split('\t').map(unescape).collect(),
        _ => return QueryResult::default(),
    };
    let rows = lines
        .map(|l| l.split('\t').map(|v| (v != "\\N").then(|| unescape(v))).collect())
        .collect();
    QueryResult { columns, rows, affected: None }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tsv_and_chunks() {
        let r = parse_tsv("a\tb\n1\t\\N\nx\\ty\tz\\\\\n");
        assert_eq!(r.columns, ["a", "b"]);
        assert_eq!(r.rows, vec![vec![Some("1".into()), None], vec![Some("x\ty".into()), Some("z\\".into())]]);
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
        assert_eq!(urlencode("my db"), "my%20db");
    }
}
