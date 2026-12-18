//! DBeaver-style SQL autocomplete: keywords, schemas, tables, columns (incl. `alias.`).

use std::collections::BTreeMap;

use dbrust_core::quote_ident;

use crate::navigator::Schema;

const KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "IS", "NULL", "LIKE", "ILIKE",
    "BETWEEN", "EXISTS", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "ON",
    "USING", "GROUP", "BY", "ORDER", "HAVING", "LIMIT", "OFFSET", "ASC", "DESC", "DISTINCT",
    "AS", "CASE", "WHEN", "THEN", "ELSE", "END", "UNION", "ALL", "INSERT", "INTO", "VALUES",
    "UPDATE", "SET", "DELETE", "RETURNING", "CREATE", "ALTER", "DROP", "TABLE", "VIEW",
    "INDEX", "SCHEMA", "TRUNCATE", "WITH", "COUNT", "SUM", "AVG", "MIN", "MAX", "COALESCE",
    "CAST", "TRUE", "FALSE", "BEGIN", "COMMIT", "ROLLBACK", "EXPLAIN", "ANALYZE",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Column,
    Table,
    View,
    Schema,
    Keyword,
}

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Column => "▪",
            Kind::Table => "▦",
            Kind::View => "👁",
            Kind::Schema => "🗁",
            Kind::Keyword => "🔑",
        }
    }
}

/// Popup state kept in egui temp memory between frames.
#[derive(Clone, Default)]
pub struct Popup {
    /// (text to insert, kind)
    pub items: Vec<(String, Kind)>,
    pub sel: usize,
    /// Chars before the cursor that get replaced on accept.
    pub prefix: usize,
    /// Char index of the cursor when the list was built.
    pub cursor: usize,
    /// Opened with Ctrl+Space: list even with an empty prefix.
    pub forced: bool,
}

#[derive(Debug, PartialEq)]
pub enum Need {
    Tables(String),
    Columns(String, String),
}

#[derive(Default)]
pub struct Found {
    pub prefix: usize,
    pub items: Vec<(String, Kind)>,
    /// Metadata that must be fetched before the list is complete.
    pub need: Vec<Need>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_keyword(s: &str) -> bool {
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(s))
}

/// Start byte of the identifier ending at `end`.
fn ident_start(s: &str, end: usize) -> usize {
    s[..end]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map_or(end, |(i, _)| i)
}

/// `FROM/JOIN/UPDATE/INTO [schema.]table [AS] alias` → (schema, table, alias).
// ponytail: first table after each keyword only (no `FROM a, b`), no quoted idents.
fn table_refs(text: &str) -> Vec<(Option<&str>, &str, Option<&str>)> {
    let toks: Vec<&str> = text
        .split(|c: char| !(is_ident(c) || c == '.'))
        .filter(|t| !t.is_empty())
        .collect();
    let mut refs = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let kw = ["from", "join", "update", "into"];
        let (true, Some(r)) = (kw.iter().any(|k| t.eq_ignore_ascii_case(k)), toks.get(i + 1)) else {
            continue;
        };
        let (schema, table) = match r.split_once('.') {
            Some((s, t)) => (Some(s), t),
            None => (None, *r),
        };
        let mut a = toks.get(i + 2).copied();
        if a.is_some_and(|a| a.eq_ignore_ascii_case("as")) {
            a = toks.get(i + 3).copied();
        }
        refs.push((schema, table, a.filter(|a| !is_keyword(a) && !a.contains('.'))));
    }
    refs
}

/// Schema owning `table` (explicit, else `public`, else first match).
fn resolve<'a>(meta: &'a BTreeMap<String, Schema>, schema: Option<&str>, table: &str) -> Option<&'a str> {
    let has = |s: &Schema| s.tables.as_ref().is_some_and(|t| t.iter().any(|r| r.name == table));
    if let Some(s) = schema {
        return meta.get_key_value(s).map(|(k, _)| k.as_str());
    }
    meta.get_key_value("public")
        .filter(|(_, s)| has(s))
        .or_else(|| meta.iter().find(|(_, s)| has(s)))
        .map(|(k, _)| k.as_str())
}

/// Candidates for the cursor at byte `at`. `manual` = Ctrl+Space (shows list even with empty prefix).
pub fn complete(text: &str, at: usize, meta: &BTreeMap<String, Schema>, manual: bool) -> Found {
    let start = ident_start(text, at);
    let prefix = &text[start..at];
    let qualifier = text[..start]
        .strip_suffix('.')
        .map(|b| &b[ident_start(b, b.len())..])
        .filter(|q| !q.is_empty());
    if qualifier.is_none() && prefix.is_empty() && !manual {
        return Found::default();
    }

    let mut found = Found {
        prefix: prefix.chars().count(),
        ..Default::default()
    };
    let mut raw: Vec<(String, Kind)> = Vec::new();
    let refs = table_refs(text);
    let columns = |schema: &str, table: &str, raw: &mut Vec<_>, need: &mut Vec<Need>| {
        match meta.get(schema).and_then(|s| s.columns.get(table)) {
            Some(cols) => raw.extend(cols.iter().map(|c| (c.name.clone(), Kind::Column))),
            None => need.push(Need::Columns(schema.to_owned(), table.to_owned())),
        }
    };
    let relations = |s: &Schema, raw: &mut Vec<_>| {
        for r in s.tables.iter().flatten() {
            raw.push((r.name.clone(), if r.view { Kind::View } else { Kind::Table }));
        }
    };

    // Unqualified table names can live in any schema: load them all.
    found.need.extend(
        meta.iter()
            .filter(|(_, s)| s.tables.is_none())
            .map(|(k, _)| Need::Tables(k.clone())),
    );
    match qualifier {
        Some(q) if meta.contains_key(q) => {
            relations(&meta[q], &mut raw);
        }
        Some(q) => {
            let (schema, table) = refs
                .iter()
                .find(|(_, t, a)| *a == Some(q) || *t == q)
                .map_or((None, q), |(s, t, _)| (*s, *t));
            if let Some(s) = resolve(meta, schema, table) {
                columns(s, table, &mut raw, &mut found.need);
            }
        }
        None => {
            for (schema, table, _) in &refs {
                if let Some(s) = resolve(meta, *schema, table) {
                    columns(s, table, &mut raw, &mut found.need);
                }
            }
            meta.values().for_each(|s| relations(s, &mut raw));
            raw.extend(meta.keys().map(|k| (k.clone(), Kind::Schema)));
            raw.extend(KEYWORDS.iter().map(|k| (k.to_string(), Kind::Keyword)));
        }
    }

    let p = prefix.to_lowercase();
    let mut seen = std::collections::HashSet::new();
    found.items = raw
        .into_iter()
        .filter(|(n, _)| {
            let l = n.to_lowercase();
            l.starts_with(&p) && l != p && seen.insert(l)
        })
        .take(50)
        .map(|(n, k)| {
            let plain = n.chars().all(|c| c.is_lowercase() || c.is_ascii_digit() || c == '_');
            (if k == Kind::Keyword || plain { n } else { quote_ident(&n) }, k)
        })
        .collect();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbrust_core::{Column, Relation};

    fn meta() -> BTreeMap<String, Schema> {
        let mut s = Schema {
            tables: Some(vec![Relation { name: "users".into(), view: false }]),
            ..Default::default()
        };
        s.columns.insert(
            "users".into(),
            vec![Column { name: "email".into(), data_type: "text".into(), nullable: true, pk: false }],
        );
        BTreeMap::from([("public".into(), s), ("audit".into(), Schema::default())])
    }

    fn names(text: &str, manual: bool) -> Vec<String> {
        complete(text, text.len(), &meta(), manual).items.into_iter().map(|i| i.0).collect()
    }

    #[test]
    fn completes() {
        let t = "SELECT u. FROM users u";
        assert_eq!(complete(t, 9, &meta(), false).items[0].0, "email");
        assert_eq!(names("SELECT * FROM public.us", false), ["users"]);
        assert_eq!(names("sel", false), ["SELECT"]);
        assert!(names("SELECT ", false).is_empty());
        assert!(names("SELECT ", true).contains(&"users".to_string()));
        assert_eq!(complete("SELECT * FROM audit.", 20, &meta(), false).need, [Need::Tables("audit".into())]);
        assert_eq!(names("SELECT", false), Vec::<String>::new()); // exact match hidden so Enter stays newline
    }
}
