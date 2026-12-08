use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use dbrust_core::{Column, Config, ErTable, QueryResult, Relation, Session};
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
}

pub enum Reply {
    Connected,
    Schemas(Vec<String>),
    Databases(Vec<String>),
    Tables(String, Vec<Relation>),
    Columns(String, String, Vec<Column>),
    Result(u64, RunResult),
    Er(u64, Result<Vec<ErTable>, String>),
    Test(Result<String, String>),
    Error(String),
}

type Sessions = Arc<Mutex<HashMap<ConnId, Arc<Session>>>>;

/// Owns a tokio runtime on a background thread so the UI never blocks on the network.
/// One worker serves every connection; messages are tagged with `ConnId`.
pub struct Worker {
    tx: tokio::sync::mpsc::UnboundedSender<(ConnId, Cmd)>,
    pub rx: mpsc::Receiver<(ConnId, Reply)>,
}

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
                        dbrust_core::connect(&config).await?.version().await
                    };
                    reply(Reply::Test(r.await.map_err(|e| e.to_string())));
                });
            }
            Cmd::Disconnect => {
                sessions.lock().unwrap().remove(&conn);
            }
            cmd => {
                let Some(s) = session else {
                    reply(match cmd {
                        Cmd::Run(id, _) => Reply::Result(id, Err("Not connected".into())),
                        Cmd::Er(id, _) => Reply::Er(id, Err("Not connected".into())),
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
async fn connect(config: &Config) -> dbrust_core::Result<(Session, Vec<String>, Vec<String>)> {
    let s = dbrust_core::connect(config).await?;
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
        Cmd::Connect(_) | Cmd::Test(_) | Cmd::Disconnect => unreachable!("handled in serve"),
    })
}
