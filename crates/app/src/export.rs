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

/// RFC 4180 CSV (quotes, doubled quotes, newlines in quotes). Tab-separated if the first
/// line has tabs and no commas (Excel copy / TSV). Empty unquoted cells are NULL.
pub fn parse_csv(text: &str) -> Vec<Vec<Option<String>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first = text.lines().next().unwrap_or("");
    let sep = if first.contains('\t') && !first.contains(',') { '\t' } else { ',' };
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut was_quoted) = (false, false);
    let mut it = text.chars().peekable();
    let end_cell = |cell: &mut String, was_quoted: &mut bool, row: &mut Vec<Option<String>>| {
        let v = std::mem::take(cell);
        row.push((!v.is_empty() || *was_quoted).then_some(v));
        *was_quoted = false;
    };
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                it.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => (quoted, was_quoted) = (true, true),
            c if quoted => cell.push(c),
            c if c == sep => end_cell(&mut cell, &mut was_quoted, &mut row),
            '\r' => {}
            '\n' => {
                end_cell(&mut cell, &mut was_quoted, &mut row);
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || was_quoted || !row.is_empty() {
        end_cell(&mut cell, &mut was_quoted, &mut row);
        rows.push(row);
    }
    rows
}

/// Native "open file" dialog. Blocks: call it off the UI thread.
/// `filter` is zenity style: `"Label | *.a *.b"`.
pub fn open_dialog(title: &str, filter: &str) -> Option<PathBuf> {
    let globs = filter.split('|').nth(1).unwrap_or("*").trim();
    let ps_filter = format!("{}|{}|All files|*.*", filter.split('|').next().unwrap_or("Files").trim(), globs.replace(' ', ";"));
    dialog([
        ("zenity", vec!["--file-selection".into(), format!("--title={title}"), format!("--file-filter={filter}"), "--file-filter=All files | *".into()]),
        ("kdialog", vec!["--getopenfilename".into(), ".".into(), format!("{globs}|{title}")]),
        ("osascript", vec!["-e".into(), format!("POSIX path of (choose file with prompt {:?})", title)]),
        ("powershell", ps(&format!("$d=New-Object System.Windows.Forms.OpenFileDialog;$d.Title='{}';$d.Filter='{}'", title.replace('\'', "''"), ps_filter))),
    ])
}

/// Native "save as" dialog. Blocks: call it off the UI thread.
pub fn save_dialog(name: &str) -> Option<PathBuf> {
    dialog([
        ("zenity", vec!["--file-selection".into(), "--save".into(), "--confirm-overwrite".into(), format!("--filename={name}")]),
        ("kdialog", vec!["--getsavefilename".into(), name.into()]),
        ("osascript", vec!["-e".into(), format!("POSIX path of (choose file name default name {:?})", name)]),
        ("powershell", ps(&format!("$d=New-Object System.Windows.Forms.SaveFileDialog;$d.FileName='{}'", name.replace('\'', "''")))),
    ])
}

fn ps(setup: &str) -> Vec<String> {
    let script = format!("Add-Type -AssemblyName System.Windows.Forms;{setup};if($d.ShowDialog() -eq 'OK'){{[Console]::Out.Write($d.FileName)}}");
    vec!["-NoProfile".into(), "-STA".into(), "-Command".into(), script]
}

/// First picker tool that exists wins: zenity/kdialog (Linux), osascript (macOS), PowerShell (Windows).
fn dialog<const N: usize>(tries: [(&str, Vec<String>); N]) -> Option<PathBuf> {
    for (cmd, args) in tries {
        let mut c = std::process::Command::new(cmd);
        c.args(&args);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        let Ok(out) = c.output() else { continue };
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        // The tool ran: a cancel is final, don't open a second dialog.
        return (out.status.success() && !path.is_empty()).then(|| path.into());
    }
    None
}

#[test]
fn parses_csv() {
    let rows = parse_csv("\u{feff}id,name,note\r\n1,\"a, \"\"b\"\"\",\n2,\"multi\nline\",\"\"\n");
    assert_eq!(rows, vec![
        vec![Some("id".into()), Some("name".into()), Some("note".into())],
        vec![Some("1".into()), Some("a, \"b\"".into()), None],
        vec![Some("2".into()), Some("multi\nline".into()), Some(String::new())],
    ]);
    assert_eq!(parse_csv("a\tb\n1\t2"), vec![vec![Some("a".into()), Some("b".into())], vec![Some("1".into()), Some("2".into())]]);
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
