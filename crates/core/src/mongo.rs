//! MongoDB: databases act as schemas, collections as tables.
//! The editor takes mongosh-style calls (`db.users.find({"age": {"$gt": 30}})`)
//! or a raw JSON command (`{"ping": 1}`); arguments are Extended JSON.


use futures_util::TryStreamExt;
use mongodb::{
    Client,
    bson::{Bson, Document, doc},
    options::{ClientOptions, Credential, ServerAddress},
};
use serde_json::Value;

use crate::{Column, Config, Error, QueryResult, Relation, Result};

/// Rows a `find` without `.limit()` returns, and documents sampled for "columns".
const DEFAULT_LIMIT: i64 = 200;
const SAMPLE: i64 = 100;

pub struct Conn {
    client: Client,
    db: String,
}

impl From<mongodb::error::Error> for Error {
    fn from(e: mongodb::error::Error) -> Self {
        Error::Other(e.to_string())
    }
}

pub async fn connect(c: &Config) -> Result<Conn> {
    // `host` may also be a full connection string (mongodb+srv://… for Atlas).
    let mut opts = if c.host.starts_with("mongodb://") || c.host.starts_with("mongodb+srv://") {
        ClientOptions::parse(&c.host).await?
    } else {
        let mut o = ClientOptions::default();
        o.hosts = vec![ServerAddress::Tcp { host: c.host.clone(), port: Some(c.port) }];
        o
    };
    if opts.credential.is_some() {
        // URI mode: user, authSource and mechanism come from the URI; the password is kept apart.
        if let Some(cred) = opts.credential.as_mut().filter(|_| !c.password.is_empty()) {
            cred.password = Some(c.password.clone());
        }
    } else if !c.user.is_empty() {
        let mut cred = Credential::default();
        cred.username = Some(c.user.clone());
        cred.password = Some(c.password.clone());
        // ponytail: authSource fixed to "admin" in host mode; use a connection string for another.
        cred.source = Some("admin".into());
        opts.credential = Some(cred);
    }
    // URI mode keeps its own tls=… options unless the dialog asks for TLS.
    if c.tls != crate::Tls::Off {
        let mut t = mongodb::options::TlsOptions::default();
        t.allow_invalid_certificates = Some(c.tls == crate::Tls::Require);
        t.allow_invalid_hostnames = Some(c.tls == crate::Tls::Require);
        opts.tls = Some(mongodb::options::Tls::Enabled(t));
    }
    opts.app_name = Some("DbRust".into());
    opts.server_selection_timeout = Some(std::time::Duration::from_secs(8));
    let db = if c.dbname.is_empty() { "admin".to_owned() } else { c.dbname.clone() };
    let conn = Conn { client: Client::with_options(opts)?, db };
    conn.client.database("admin").run_command(doc! { "ping": 1 }).await?;
    Ok(conn)
}

impl Conn {
    pub async fn version(&self) -> Result<String> {
        let info = self.client.database("admin").run_command(doc! { "buildInfo": 1 }).await?;
        Ok(format!("MongoDB {}", info.get_str("version").unwrap_or("?")))
    }

    pub async fn databases(&self) -> Result<Vec<String>> {
        let mut dbs = self.client.list_database_names().await?;
        dbs.sort();
        Ok(dbs)
    }

    pub async fn collections(&self, db: &str) -> Result<Vec<Relation>> {
        let mut names = self.client.database(db).list_collection_names().await?;
        names.sort();
        Ok(names.into_iter().map(|name| Relation { name, view: false }).collect())
    }

    /// Field names and BSON types seen in a sample of documents.
    pub async fn fields(&self, db: &str, coll: &str) -> Result<Vec<Column>> {
        let docs: Vec<Document> = self
            .client
            .database(db)
            .collection::<Document>(coll)
            .find(doc! {})
            .limit(SAMPLE)
            .await?
            .try_collect()
            .await?;
        let mut seen: Vec<Column> = Vec::new();
        for d in &docs {
            for (k, v) in d {
                let ty = format!("{:?}", v.element_type());
                match seen.iter_mut().find(|c| c.name == *k) {
                    Some(c) if !c.data_type.split(" | ").any(|t| t == ty) => c.data_type = format!("{} | {ty}", c.data_type),
                    Some(_) => {}
                    None => seen.push(Column { name: k.clone(), data_type: ty, nullable: true, pk: k == "_id" }),
                }
            }
        }
        Ok(seen)
    }

    /// Indexes and the validator, as mongosh commands that recreate them.
    pub async fn ddl(&self, db: &str, coll: &str) -> Result<String> {
        let d = self.client.database(db);
        let info = d
            .run_command(doc! { "listCollections": 1, "filter": { "name": coll } })
            .await?
            .get_document("cursor")
            .ok()
            .and_then(|c| c.get_array("firstBatch").ok())
            .and_then(|b| b.first().and_then(Bson::as_document).cloned());
        let opts = info.and_then(|i| i.get_document("options").ok().cloned()).unwrap_or_default();
        let t = target(db, coll);
        let json = |d: Document| Bson::Document(d).into_relaxed_extjson().to_string();
        let mut out = vec![format!("db.getSiblingDB({}).createCollection({}, {});", Value::String(db.into()), Value::String(coll.into()), json(opts))];
        let idx: Vec<Document> = d.collection::<Document>(coll).list_indexes().await?.map_ok(|m| {
            let mut o = m.options.map(|o| mongodb::bson::to_document(&o).unwrap_or_default()).unwrap_or_default();
            o.remove("v");
            doc! { "key": m.keys, "options": o }
        }).try_collect().await?;
        for i in idx {
            let key = i.get_document("key").cloned().unwrap_or_default();
            if key == doc! { "_id": 1 } {
                continue;
            }
            out.push(format!("{t}.createIndex({}, {});", json(key), json(i.get_document("options").cloned().unwrap_or_default())));
        }
        Ok(out.join("\n"))
    }

    /// Grid save: each statement (from `change`) must hit exactly one document.
    // ponytail: not atomic (multi-document transactions need a replica set); stops at the first miss.
    pub async fn save(&self, stmts: &[String], miss: impl Fn(usize) -> String) -> Result<()> {
        for (i, s) in stmts.iter().enumerate() {
            self.save_one(s, i, &miss).await.map_err(|e| Error::Other(format!("{e} ({i} earlier change(s) already applied)")))?;
        }
        Ok(())
    }

    async fn save_one(&self, s: &str, i: usize, miss: &impl Fn(usize) -> String) -> Result<()> {
        let call = parse_call(s)?;
        let coll = self.client.database(&call.db.clone().unwrap_or_else(|| self.db.clone())).collection::<Document>(&call.coll);
        let arg = |i: usize| call.args.get(i).cloned().map_or_else(|| Ok(Document::new()), to_doc);
        let n = match call.method.as_str() {
            "updateOne" => coll.update_one(arg(0)?, arg(1)?).await?.matched_count,
            "deleteOne" => coll.delete_one(arg(0)?).await?.deleted_count,
            "insertOne" => coll.insert_one(arg(0)?).await.map(|_| 1)?,
            m => return Err(Error::Other(format!("unexpected save statement: {m}"))),
        };
        if n != 1 {
            return Err(Error::Other(miss(i)));
        }
        Ok(())
    }

    pub async fn run(&self, text: &str) -> Result<QueryResult> {
        let text = text.trim().trim_end_matches(';').trim();
        if text.starts_with('{') {
            let cmd = to_doc(parse_json(text)?)?;
            let reply = self.client.database(&self.db).run_command(cmd).await?;
            return Ok(table(vec![reply]));
        }
        let call = parse_call(text)?;
        let coll = self.client.database(&call.db.clone().unwrap_or_else(|| self.db.clone())).collection::<Document>(&call.coll);
        let arg = |i: usize| call.args.get(i).cloned().unwrap_or(Value::Object(Default::default()));
        let docs: Vec<Document> = match call.method.as_str() {
            "find" => {
                let mut q = coll.find(to_doc(arg(0))?).limit(call.limit.unwrap_or(DEFAULT_LIMIT));
                if let Some(p) = call.args.get(1) {
                    q = q.projection(to_doc(p.clone())?);
                }
                if let Some(s) = call.sort.clone() {
                    q = q.sort(to_doc(s)?);
                }
                if let Some(n) = call.skip {
                    q = q.skip(n);
                }
                q.await?.try_collect().await?
            }
            "findOne" => coll.find_one(to_doc(arg(0))?).await?.into_iter().collect(),
            "aggregate" => {
                let Value::Array(stages) = arg(0) else {
                    return Err(Error::Other("aggregate expects an array of stages".into()));
                };
                let pipeline = stages.into_iter().map(to_doc).collect::<Result<Vec<_>>>()?;
                coll.aggregate(pipeline).await?.try_collect().await?
            }
            "countDocuments" | "count" => {
                let n = coll.count_documents(to_doc(arg(0))?).await?;
                vec![doc! { "count": n as i64 }]
            }
            "distinct" => {
                let field = arg(0).as_str().map(str::to_owned).ok_or_else(|| Error::Other("distinct expects a field name".into()))?;
                let filter = call.args.get(1).cloned().map(to_doc).transpose()?.unwrap_or_default();
                coll.distinct(&field, filter).await?.into_iter().map(|v| doc! { field.as_str(): v }).collect()
            }
            "insertOne" => {
                let r = coll.insert_one(to_doc(arg(0))?).await?;
                return Ok(affected(1, Some(r.inserted_id)));
            }
            "insertMany" => {
                let Value::Array(items) = arg(0) else {
                    return Err(Error::Other("insertMany expects an array".into()));
                };
                let docs = items.into_iter().map(to_doc).collect::<Result<Vec<_>>>()?;
                let r = coll.insert_many(docs).await?;
                return Ok(affected(r.inserted_ids.len() as u64, None));
            }
            "updateOne" | "updateMany" => {
                let (f, u) = (to_doc(arg(0))?, to_doc(arg(1))?);
                let r = if call.method == "updateOne" { coll.update_one(f, u).await? } else { coll.update_many(f, u).await? };
                return Ok(affected(r.modified_count, None));
            }
            "deleteOne" | "deleteMany" => {
                let f = to_doc(arg(0))?;
                let r = if call.method == "deleteOne" { coll.delete_one(f).await? } else { coll.delete_many(f).await? };
                return Ok(affected(r.deleted_count, None));
            }
            "drop" => {
                coll.drop().await?;
                return Ok(affected(0, None));
            }
            "createIndex" => {
                let mut index = doc! { "key": to_doc(arg(0))? };
                index.extend(to_doc(arg(1))?);
                if !index.contains_key("name") {
                    // Server default naming: field_1_other_-1.
                    let key = index.get_document("key").cloned().unwrap_or_default();
                    let name: Vec<String> = key.iter().map(|(k, v)| format!("{k}_{}", self::text(v.clone()))).collect();
                    index.insert("name", name.join("_"));
                }
                let db = self.client.database(&call.db.clone().unwrap_or_else(|| self.db.clone()));
                let reply = db.run_command(doc! { "createIndexes": &call.coll, "indexes": [index] }).await?;
                return Ok(table(vec![reply]));
            }
            m => return Err(Error::Other(format!("unsupported method: {m} (find, findOne, aggregate, countDocuments, distinct, insertOne/Many, updateOne/Many, deleteOne/Many, drop, createIndex)"))),
        };
        Ok(table(docs))
    }
}

/// Data tab filter: the raw JSON filter bar ANDed with per-field filters
/// (plain = case-insensitive regex substring, `=v` = exact).
fn filter(p: &crate::Page) -> Value {
    let mut cond: serde_json::Map<String, Value> = p
        .filters
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| {
            let cond = match v.strip_prefix('=') {
                // Exact: match the string, or the number/bool it spells (`=7` finds 7 and "7").
                Some(exact) => match serde_json::from_str::<Value>(exact) {
                    Ok(n @ (Value::Number(_) | Value::Bool(_))) => serde_json::json!({ "$in": [n, exact] }),
                    _ => Value::String(exact.into()),
                },
                None => serde_json::json!({ "$regex": regex_escape(v), "$options": "i" }),
            };
            (k.clone(), cond)
        })
        .collect();
    // An invalid filter-bar document is kept as text: the server then reports the error.
    let raw = p.where_sql.trim();
    if !raw.is_empty() {
        let extra = parse_json(raw).unwrap_or_else(|_| Value::String(raw.into()));
        cond = match cond.is_empty() {
            true => return extra,
            false => [("$and".to_string(), Value::Array(vec![extra, Value::Object(cond)]))].into_iter().collect(),
        };
    }
    Value::Object(cond)
}

/// mongosh statement for one grid edit; rows are matched by `_id` (`keys` must hold it).
pub fn change(db: &str, coll: &str, columns: &[String], keys: &[usize], c: &crate::Change) -> Option<String> {
    let id = *keys.iter().find(|&&k| columns[k] == "_id")?;
    let t = target(db, coll);
    let fields = |orig: Option<&[Option<String>]>, set: &[(usize, Option<&str>)]| {
        let m: serde_json::Map<String, Value> = set
            .iter()
            .map(|&(c, v)| (columns[c].clone(), typed(orig.and_then(|r| r.get(c).cloned().flatten()).as_deref(), v)))
            .collect();
        Value::Object(m)
    };
    Some(match c {
        crate::Change::Update(row, set) => {
            let set = fields(Some(row), set);
            format!("{t}.updateOne({}, {})", id_filter(row.get(id)?.as_deref()), serde_json::json!({ "$set": set }))
        }
        crate::Change::Delete(row) => format!("{t}.deleteOne({})", id_filter(row.get(id)?.as_deref())),
        crate::Change::Insert(set) => format!("{t}.insertOne({})", fields(None, set)),
    })
}

/// `_id` as the grid shows it can be an ObjectId, a number or a string: match any of them.
fn id_filter(v: Option<&str>) -> Value {
    let Some(v) = v else { return serde_json::json!({ "_id": null }) };
    let mut any = vec![Value::String(v.into())];
    if v.len() == 24 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        any.push(serde_json::json!({ "$oid": v }));
    }
    if let Ok(n) = v.parse::<i64>() {
        any.push(n.into());
    }
    serde_json::json!({ "_id": { "$in": any } })
}

/// Typed text keeps the type the cell had: numbers / booleans / objects stay JSON,
/// ObjectIds and dates stay so; everything else is a string.
// ponytail: a string field holding "123" is taken for a number; use the editor for such edge cases.
fn typed(orig: Option<&str>, new: Option<&str>) -> Value {
    let Some(new) = new else { return Value::Null };
    let hex = |s: &str| s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let date = |s: &str| chrono::DateTime::parse_from_rfc3339(s).is_ok();
    match orig {
        Some(o) if hex(o) && hex(new) => serde_json::json!({ "$oid": new }),
        Some(o) if date(o) && date(new) => serde_json::json!({ "$date": new }),
        Some(o) if serde_json::from_str::<Value>(o).is_ok_and(|v| !v.is_string()) => {
            serde_json::from_str(new).unwrap_or_else(|_| Value::String(new.into()))
        }
        None => serde_json::from_str::<Value>(new).ok().filter(|v| !v.is_string()).unwrap_or_else(|| Value::String(new.into())),
        _ => Value::String(new.into()),
    }
}

fn target(db: &str, coll: &str) -> String {
    format!("db.getSiblingDB({}).getCollection({})", Value::String(db.into()), Value::String(coll.into()))
}

pub fn page(db: &str, coll: &str, p: &crate::Page) -> String {
    let sort = p.sort.map_or(String::new(), |(k, desc)| format!(".sort({})", serde_json::json!({ k: if desc { -1 } else { 1 } })));
    // A huge limit stands for "all" (find without .limit() stops at DEFAULT_LIMIT).
    let limit = p.limit.unwrap_or(i64::MAX as u64);
    format!("{}.find({}){sort}.skip({}).limit({limit})", target(db, coll), filter(p), p.offset)
}

pub fn count(db: &str, coll: &str, p: &crate::Page) -> String {
    format!("{}.countDocuments({})", target(db, coll), filter(p))
}

fn regex_escape(s: &str) -> String {
    s.chars().fold(String::new(), |mut out, c| {
        if "\\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

fn affected(n: u64, id: Option<Bson>) -> QueryResult {
    let mut r = QueryResult { affected: Some(n), ..Default::default() };
    if let Some(id) = id {
        r.columns = vec!["insertedId".into()];
        r.rows = vec![vec![Some(text(id))]];
    }
    r
}

/// Documents into a grid: union of top-level keys (first-seen order), nested values as JSON.
fn table(docs: Vec<Document>) -> QueryResult {
    let mut columns: Vec<String> = Vec::new();
    for d in &docs {
        for k in d.keys() {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
    }
    let rows = docs
        .into_iter()
        .map(|mut d| columns.iter().map(|c| d.remove(c).map(text)).collect())
        .collect();
    QueryResult { columns, rows, affected: None }
}

fn text(v: Bson) -> String {
    match v {
        Bson::String(s) => s,
        Bson::ObjectId(o) => o.to_hex(),
        Bson::Int32(n) => n.to_string(),
        Bson::Int64(n) => n.to_string(),
        Bson::Double(n) => n.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".into(),
        Bson::DateTime(d) => d.try_to_rfc3339_string().unwrap_or_else(|_| d.to_string()),
        Bson::Decimal128(d) => d.to_string(),
        other => other.into_relaxed_extjson().to_string(),
    }
}

fn parse_json(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(|e| Error::Other(format!("invalid JSON ({e}): {s}")))
}

fn to_doc(v: Value) -> Result<Document> {
    match Bson::try_from(v).map_err(|e| Error::Other(format!("invalid Extended JSON: {e}")))? {
        Bson::Document(d) => Ok(d),
        other => Err(Error::Other(format!("expected an object, got {other}"))),
    }
}

#[derive(Debug, Default, PartialEq)]
struct Call {
    db: Option<String>,
    coll: String,
    method: String,
    args: Vec<Value>,
    sort: Option<Value>,
    skip: Option<u64>,
    limit: Option<i64>,
}

/// `db[.getSiblingDB("x")](.coll|.getCollection("c")|["c"]).method(args…)[.sort(..)][.skip(n)][.limit(n)]`
fn parse_call(s: &str) -> Result<Call> {
    let bad = || Error::Other(format!("expected db.<collection>.<method>(…) or a JSON command, got: {s}"));
    let mut rest = s.strip_prefix("db").ok_or_else(bad)?;
    let mut call = Call::default();
    let mut coll = None;
    while coll.is_none() {
        if let Some(r) = rest.strip_prefix(".getSiblingDB(") {
            let (arg, r) = take_args(r).ok_or_else(bad)?;
            call.db = Some(arg.first().and_then(Value::as_str).ok_or_else(bad)?.to_owned());
            rest = r;
        } else if let Some(r) = rest.strip_prefix(".getCollection(") {
            let (arg, r) = take_args(r).ok_or_else(bad)?;
            coll = Some(arg.first().and_then(Value::as_str).ok_or_else(bad)?.to_owned());
            rest = r;
        } else if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']').ok_or_else(bad)?;
            coll = Some(parse_json(&r[..end])?.as_str().ok_or_else(bad)?.to_owned());
            rest = &r[end + 1..];
        } else if let Some(r) = rest.strip_prefix('.') {
            let end = r.find('.').ok_or_else(bad)?;
            coll = Some(r[..end].to_owned());
            rest = &r[end..];
        } else {
            return Err(bad());
        }
    }
    call.coll = coll.expect("loop exits with a collection");
    // Chained methods: the first is the operation, the rest are cursor modifiers.
    while let Some(r) = rest.trim_start().strip_prefix('.') {
        let open = r.find('(').ok_or_else(bad)?;
        let name = r[..open].trim();
        let (args, r) = take_args(&r[open + 1..]).ok_or_else(bad)?;
        let num = || args.first().and_then(Value::as_i64).ok_or_else(bad);
        match name {
            _ if call.method.is_empty() => (call.method, call.args) = (name.to_owned(), args),
            "sort" => call.sort = args.into_iter().next(),
            "skip" => call.skip = Some(num()?.max(0) as u64),
            "limit" => call.limit = Some(num()?),
            // Display helpers from mongosh: no-op here.
            "pretty" | "toArray" => {}
            other => return Err(Error::Other(format!("unsupported cursor method: {other}"))),
        }
        rest = r;
    }
    if call.method.is_empty() || !rest.trim().is_empty() {
        return Err(bad());
    }
    Ok(call)
}

/// Arguments up to the matching `)`, parsed as a JSON array; returns them and the remainder.
fn take_args(s: &str) -> Option<(Vec<Value>, &str)> {
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if esc => esc = false,
            '\\' if in_str => esc = true,
            '"' => in_str = !in_str,
            _ if in_str => {}
            '(' | '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ')' if depth == 0 => {
                let inner = s[..i].trim();
                let args = if inner.is_empty() { Vec::new() } else { serde_json::from_str(&format!("[{inner}]")).ok()? };
                return Some((args, &s[i + 1..]));
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn grid_edit_values() {
        let oid = "65a1b2c3d4e5f60718293a4b";
        assert_eq!(typed(Some(oid), Some(oid)), serde_json::json!({ "$oid": oid }));
        assert_eq!(typed(Some("5"), Some("6.5")), serde_json::json!(6.5));
        assert_eq!(typed(Some("true"), Some("false")), serde_json::json!(false));
        assert_eq!(typed(Some("abc"), Some("123")), serde_json::json!("123"));
        assert_eq!(typed(Some("x"), None), Value::Null);
        assert_eq!(typed(None, Some("[1,2]")), serde_json::json!([1, 2]));
        assert_eq!(id_filter(Some(oid)), serde_json::json!({ "_id": { "$in": [oid, { "$oid": oid }] } }));
        assert_eq!(id_filter(Some("7")), serde_json::json!({ "_id": { "$in": ["7", 7] } }));
    }

    #[test]
    fn parses_mongosh_calls() {
        let c = parse_call(r#"db.users.find({"name": "a)b"}, {"_id": 0}).sort({"age": -1}).skip(5).limit(10)"#).unwrap();
        assert_eq!(c.coll, "users");
        assert_eq!(c.method, "find");
        assert_eq!(c.args, [json!({"name": "a)b"}), json!({"_id": 0})]);
        assert_eq!((c.sort, c.skip, c.limit), (Some(json!({"age": -1})), Some(5), Some(10)));
        let c = parse_call(r#"db.getSiblingDB("shop").getCollection("my.orders").countDocuments()"#).unwrap();
        assert_eq!((c.db.as_deref(), c.coll.as_str(), c.method.as_str()), (Some("shop"), "my.orders", "countDocuments"));
        assert_eq!(parse_call(r#"db["a b"].aggregate([{"$match": {}}])"#).unwrap().coll, "a b");
        assert!(parse_call("db.users").is_err());
        assert!(parse_call("db.users.find({) ").is_err());
        assert!(parse_call("db.users.find().bogus()").is_err());
    }

    #[test]
    fn page_round_trips_through_parser() {
        let f = BTreeMap::from([("name".to_string(), "a.b".to_string()), ("age".to_string(), "=7".to_string())]);
        let p = crate::Page { filters: &f, sort: Some(("age", true)), limit: Some(200), offset: 400, ..Default::default() };
        let q = page("shop", "my coll", &p);
        let c = parse_call(&q).unwrap();
        assert_eq!(c.sort, Some(json!({"age": -1})));
        assert_eq!((c.db.as_deref(), c.coll.as_str(), c.skip, c.limit), (Some("shop"), "my coll", Some(400), Some(200)));
        assert_eq!(c.args[0], json!({"age": {"$in": [7, "7"]}, "name": {"$regex": "a\\.b", "$options": "i"}}));
        let p = crate::Page { filters: &f, where_sql: r#"{"x": 1}"#, ..Default::default() };
        let c = parse_call(&count("shop", "c", &p)).unwrap();
        assert_eq!(c.method, "countDocuments");
        assert_eq!(c.args[0]["$and"][0], json!({"x": 1}));
    }

    #[test]
    fn documents_become_rows() {
        let r = table(vec![doc! {"_id": 1, "a": {"x": 1}}, doc! {"_id": 2, "b": "s"}]);
        assert_eq!(r.columns, ["_id", "a", "b"]);
        assert_eq!(r.rows[0], [Some("1".into()), Some(r#"{"x":1}"#.into()), None]);
        assert_eq!(r.rows[1], [Some("2".into()), None, Some("s".into())]);
        assert!(to_doc(json!({"d": {"$date": "2024-01-01T00:00:00Z"}})).unwrap().get_datetime("d").is_ok());
    }
}
