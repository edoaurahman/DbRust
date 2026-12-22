use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use dbrust_core::{Column, Config, ErTable, Live, QueryResult, Relation, Session};
use eframe::egui;

pub type RunResult = Result<(QueryResult, Duration), String>;

/// Connection id (index-free: stays stable when other connections are removed).
pub type ConnId = u64;

pub enum Cmd {
    Connect(Box<Config>),
    /// Connect, read server version, drop. Doesn't touch the session.
    Test(Box<Config>),
    Disconnect,
    Schemas,
    Databases,
    /// Tab id + SQL; the reply is routed back to that tab.
    Run(u64, String),
    Tables(String),
    Columns(String, String),
    /// Tab id + schema.
    Er(u64, String),
    /// Tab id, edit statements (one transaction), then the page query to reload.
    Save(u64, Vec<String>, String),
    /// Tab id + COUNT query (the reply carries the query back, to match it later).
    Count(u64, String),
    /// Tab id, query, then render the rows in this format and write them to the path.
    Export(u64, String, crate::export::Format, std::path::PathBuf, String),
    /// Echo a status note back to a tab (used by off-thread work like file writes).
    Note(u64, Result<String, String>),
    /// Tab id + statements, run one after another; stops at the first error.
    Script(u64, Vec<String>),
    /// Ask the server to stop the running query.
    Cancel,
    /// Tab id, schema, table: CREATE statement for the DDL tab.
    Ddl(u64, String, String),
}

pub enum Reply {
    Connected,
    Schemas(Vec<String>),
    Databases(Vec<String>),
    Tables(String, Vec<Relation>),
    Columns(String, String, Vec<Column>),
    Result(u64, RunResult),
    Er(u64, Result<Vec<ErTable>, String>),
    /// Save outcome; Ok carries the reloaded page.
    Saved(u64, Result<RunResult, String>),
    Counted(u64, String, Result<u64, String>),
    /// Status line text for the tab.
    Note(u64, Result<String, String>),
    Ddl(u64, Result<String, String>),
    /// Per statement: its text and outcome (the failed one last).
    Script(u64, Vec<(String, RunResult)>),
    Test(Result<String, String>),
    Error(String),
}

type Sessions = Arc<Mutex<HashMap<ConnId, Arc<Live>>>>;

/// Owns a tokio runtime on a background thread so the UI never blocks on the network.
/// One worker serves every connection; messages are tagged with `ConnId`.
pub struct Worker {
    tx: tokio::sync::mpsc::UnboundedSender<(ConnId, Cmd)>,
    pub rx: mpsc::Receiver<(ConnId, Reply)>,
}

/// Cloneable handle for sending commands from other threads.
pub type Sender = tokio::sync::mpsc::UnboundedSender<(ConnId, Cmd)>;

impl Worker {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (reply_tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new()
                .expect("tokio runtime")
                .block_on(serve(cmd_rx, reply_tx, ctx));
        });
        Self { tx, rx }
    }

    pub fn sender(&self) -> Sender {
        self.tx.clone()
    }

    pub fn send(&self, conn: ConnId, cmd: Cmd) {
        let _ = self.tx.send((conn, cmd));
    }
}

async fn serve(
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<(ConnId, Cmd)>,
    reply_tx: mpsc::Sender<(ConnId, Reply)>,
    ctx: egui::Context,
) {
    let sessions: Sessions = Arc::default();
    while let Some((conn, cmd)) = cmd_rx.recv().await {
        let reply = {
            let (tx, ctx) = (reply_tx.clone(), ctx.clone());
            move |r: Reply| {
                let _ = tx.send((conn, r));
                ctx.request_repaint();
            }
        };
        let session = sessions.lock().unwrap().get(&conn).cloned();
        match cmd {
            Cmd::Connect(config) => {
                sessions.lock().unwrap().remove(&conn);
                let sessions = sessions.clone();
                // ponytail: a Disconnect sent while this is in flight is ignored; add a generation counter if that bites.
                tokio::spawn(async move {
                    match connect(&config).await {
                        Ok((s, schemas, dbs)) => {
                            sessions.lock().unwrap().insert(conn, Arc::new(s));
                            reply(Reply::Connected);
                            reply(Reply::Schemas(schemas));
                            reply(Reply::Databases(dbs));
                        }
                        Err(e) => reply(Reply::Error(e.to_string())),
                    }
                });
            }
            Cmd::Test(config) => {
                tokio::spawn(async move {
                    let r = async {
                        dbrust_core::open(&config).await?.version().await
                    };
                    reply(Reply::Test(r.await.map_err(|e| e.to_string())));
                });
            }
            Cmd::Note(id, note) => reply(Reply::Note(id, note)),
            Cmd::Cancel => {
                if let Some(s) = session {
                    tokio::spawn(async move {
                        if let Err(e) = s.cancel().await {
                            reply(Reply::Error(format!("Cancel: {e}")));
                        }
                    });
                }
            }
            Cmd::Disconnect => {
                sessions.lock().unwrap().remove(&conn);
            }
            cmd => {
                let Some(s) = session else {
                    reply(match cmd {
                        Cmd::Run(id, _) => Reply::Result(id, Err("Not connected".into())),
                        Cmd::Er(id, _) => Reply::Er(id, Err("Not connected".into())),
                        Cmd::Save(id, ..) => Reply::Saved(id, Err("Not connected".into())),
                        Cmd::Count(id, sql) => Reply::Counted(id, sql, Err("Not connected".into())),
                        Cmd::Export(id, ..) => Reply::Note(id, Err("Not connected".into())),
                        Cmd::Script(id, _) => Reply::Result(id, Err("Not connected".into())),
                        Cmd::Ddl(id, ..) => Reply::Ddl(id, Err("Not connected".into())),
                        _ => Reply::Error("Not connected".into()),
                    });
                    continue;
                };
                tokio::spawn(async move {
                    reply(
                        handle(&s, cmd)
                            .await
                            .unwrap_or_else(|e| Reply::Error(e.to_string())),
                    );
                });
            }
        }
    }
}
async fn connect(config: &Config) -> dbrust_core::Result<(Live, Vec<String>, Vec<String>)> {
    let s = dbrust_core::open(config).await?;
    let schemas = s.schemas().await?;
    let dbs = s.databases().await?;
    Ok((s, schemas, dbs))
}

async fn handle(s: &Session, cmd: Cmd) -> dbrust_core::Result<Reply> {
    Ok(match cmd {
        Cmd::Run(id, sql) => {
            let start = Instant::now();
            let r = s.run(&sql).await;
            Reply::Result(
                id,
                r.map(|r| (r, start.elapsed())).map_err(|e| e.to_string()),
            )
        }
        Cmd::Save(id, stmts, reload) => {
            let r = match s.save(&stmts).await {
                Ok(()) => {
                    let start = Instant::now();
                    Ok(s.run(&reload).await.map(|r| (r, start.elapsed())).map_err(|e| e.to_string()))
                }
                Err(e) => Err(e.to_string()),
            };
            Reply::Saved(id, r)
        }
        Cmd::Count(id, sql) => {
            let r = s.run(&sql).await.map_err(|e| e.to_string()).and_then(|r| {
                let cell = r.rows.first().and_then(|row| row.first().cloned().flatten());
                // Mongo's countDocuments comes back as {"count": n}.
                cell.and_then(|v| v.parse::<u64>().ok()).ok_or_else(|| "unexpected count result".to_string())
            });
            Reply::Counted(id, sql, r)
        }
        Cmd::Export(id, sql, format, path, table) => {
            let r = match s.run(&sql).await {
                Ok(q) => {
                    let rows: Vec<crate::export::Row> = q.rows.iter().map(|r| r.iter().map(Option::as_deref).collect()).collect();
                    let text = crate::export::render(format, &q.columns, &rows, &table);
                    std::fs::write(&path, text)
                        .map(|()| format!("✔ Exported {} row(s) to {}", q.rows.len(), path.display()))
                        .map_err(|e| format!("Export failed: {e}"))
                }
                Err(e) => Err(format!("Export failed: {e}")),
            };
            Reply::Note(id, r)
        }
        Cmd::Script(id, stmts) => {
            let mut done = Vec::new();
            for sql in stmts {
                let start = Instant::now();
                let r = s.run(&sql).await.map(|r| (r, start.elapsed())).map_err(|e| e.to_string());
                let failed = r.is_err();
                done.push((sql, r));
                if failed {
                    break;
                }
            }
            Reply::Script(id, done)
        }
        Cmd::Ddl(id, schema, table) => Reply::Ddl(id, s.ddl(&schema, &table).await.map_err(|e| e.to_string())),
        Cmd::Er(id, schema) => Reply::Er(id, s.er(&schema).await.map_err(|e| e.to_string())),
        Cmd::Schemas => Reply::Schemas(s.schemas().await?),
        Cmd::Databases => Reply::Databases(s.databases().await?),
        Cmd::Tables(schema) => {
            let t = s.tables(&schema).await?;
            Reply::Tables(schema, t)
        }
        Cmd::Columns(schema, table) => {
            let c = s.columns(&schema, &table).await?;
            Reply::Columns(schema, table, c)
        }
        Cmd::Connect(_) | Cmd::Test(_) | Cmd::Disconnect | Cmd::Note(..) | Cmd::Cancel => unreachable!("handled in serve"),
    })
}
