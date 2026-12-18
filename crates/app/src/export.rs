//! Result export / advanced copy formats, and the native "save as" dialog.

use std::path::PathBuf;

/// One result row, NULL = None.
pub type Row<'a> = Vec<Option<&'a str>>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Csv,
    Tsv,
    Json,
    Sql,
    Markdown,
    Text,
}

impl Format {
    pub const ALL: [Format; 6] = [Self::Csv, Self::Tsv, Self::Json, Self::Sql, Self::Markdown, Self::Text];

    pub fn name(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV (Excel)",
            Self::Json => "JSON",
            Self::Sql => "SQL INSERT",
            Self::Markdown => "Markdown",
            Self::Text => "Text table",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Json => "json",
            Self::Sql => "sql",
            Self::Markdown => "md",
            Self::Text => "txt",
        }
    }
}

/// `table` names the target of SQL INSERTs.
pub fn render(f: Format, cols: &[String], rows: &[Row], table: &str) -> String {
    let lines = |head: String, cell: &dyn Fn(Option<&str>) -> String, sep: &str| {
        std::iter::once(head)
            .chain(rows.iter().map(|r| r.iter().map(|v| cell(*v)).collect::<Vec<_>>().join(sep)))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    match f {
        Format::Csv => {
            let q = |s: &str| match s.contains([',', '"', '\n', '\r']) {
                true => format!("\"{}\"", s.replace('"', "\"\"")),
                false => s.to_owned(),
            };
            let head = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(",");
            lines(head, &|v| v.map_or(String::new(), q), ",")
        }
        Format::Tsv => {
            let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
            lines(cols.iter().map(|c| clean(c)).collect::<Vec<_>>().join("\t"), &|v| v.map_or(String::new(), clean), "\t")
        }
        Format::Json => {
            let s = |v: &str| serde_json::to_string(v).expect("strings serialize");
            let objs: Vec<String> = rows
                .iter()
                .map(|r| {
                    let fields = cols.iter().zip(r).map(|(c, v)| format!("{}: {}", s(c), v.map_or("null".into(), s)));
                    format!("  {{{}}}", fields.collect::<Vec<_>>().join(", "))
                })
                .collect();
            format!("[\n{}\n]\n", objs.join(",\n"))
        }
        Format::Sql => {
            let ident = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            let names = cols.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ");
            rows.iter()
                .map(|r| {
                    let vals = r.iter().map(|v| v.map_or("NULL".into(), |v| format!("'{}'", v.replace('\'', "''"))));
                    format!("INSERT INTO {} ({names}) VALUES ({});\n", ident(table), vals.collect::<Vec<_>>().join(", "))
                })
                .collect()
        }
        Format::Markdown => {
            let esc = |s: &str| s.replace('|', "\\|").replace('\n', "<br>");
            let row = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
            let head = row(cols.iter().map(|c| esc(c)).collect());
            let rule = row(cols.iter().map(|_| "---".into()).collect());
            let body = rows.iter().map(|r| row(r.iter().map(|v| v.map_or(String::new(), esc)).collect()));
            std::iter::once(head).chain(std::iter::once(rule)).chain(body).collect::<Vec<_>>().join("\n") + "\n"
        }
        Format::Text => text_table(cols, rows),
    }
}

/// psql-style fixed-width table (DBeaver's "Text" view). Cells are cut at 40 chars.
pub fn text_table(cols: &[String], rows: &[Row]) -> String {
    const MAX: usize = 40;
    let cell = |v: Option<&str>| -> String {
        let s = v.unwrap_or("[NULL]").replace(['\n', '\r', '\t'], " ");
        match s.chars().count() > MAX {
            true => s.chars().take(MAX - 1).chain(['…']).collect(),
            false => s,
        }
    };
    let cells: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|v| cell(*v)).collect()).collect();
    let width: Vec<usize> = (0..cols.len())
        .map(|i| {
            let head = cell(Some(&cols[i])).chars().count();
            cells.iter().map(|r| r[i].chars().count()).fold(head, usize::max)
        })
        .collect();
    let line = |vals: Vec<String>| {
        let padded = vals.iter().zip(&width).map(|(v, w)| format!("{v}{}", " ".repeat(w - v.chars().count())));
        padded.collect::<Vec<_>>().join(" | ").trim_end().to_owned()
    };
    let mut out = vec![line(cols.iter().map(|c| cell(Some(c))).collect())];
    out.push(width.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("-+-"));
    out.extend(cells.into_iter().map(line));
    out.join("\n") + "\n"
}

/// Native "save as" dialog via zenity/kdialog. Blocks: call it off the UI thread.
// ponytail: Linux only, like the SQLite "open" picker; add the `rfd` crate for other desktops.
pub fn save_dialog(name: &str) -> Option<PathBuf> {
    let tries: [(&str, Vec<String>); 2] = [
        ("zenity", vec!["--file-selection".into(), "--save".into(), "--confirm-overwrite".into(), format!("--filename={name}")]),
        ("kdialog", vec!["--getsavefilename".into(), name.into()]),
    ];
    for (cmd, args) in tries {
        let Ok(out) = std::process::Command::new(cmd).args(&args).output() else { continue };
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        // The tool ran: a cancel is final, don't open a second dialog.
        return (out.status.success() && !path.is_empty()).then(|| path.into());
    }
    None
}

#[test]
fn renders_formats() {
    let cols = ["id".to_string(), "note".to_string()];
    let rows = vec![vec![Some("1"), Some("a,\"b\"")], vec![Some("2"), None]];
    assert_eq!(render(Format::Csv, &cols, &rows, "t"), "id,note\n1,\"a,\"\"b\"\"\"\n2,\n");
    assert_eq!(render(Format::Json, &cols, &rows, "t"), "[\n  {\"id\": \"1\", \"note\": \"a,\\\"b\\\"\"},\n  {\"id\": \"2\", \"note\": null}\n]\n");
    assert_eq!(render(Format::Sql, &cols, &rows[1..], "my t"), "INSERT INTO \"my t\" (\"id\", \"note\") VALUES ('2', NULL);\n");
    assert_eq!(render(Format::Markdown, &cols, &rows[1..], "t"), "| id | note |\n| --- | --- |\n| 2 |  |\n");
    assert_eq!(text_table(&cols, &rows), "id | note\n---+-------\n1  | a,\"b\"\n2  | [NULL]\n");
}
