use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use dbrust_core::{Column, Config, QueryResult, Relation, Session};
use eframe::egui;

pub type RunResult = Result<(QueryResult, Duration), String>;

pub enum Cmd {
    Connect(Box<Config>),
    Disconnect,
    Schemas,
    Databases,
    /// Tab id + SQL; the reply is routed back to that tab.
    Run(u64, String),
    Tables(String),
    Columns(String, String),
}

pub enum Reply {
    Schemas(Vec<String>),
    Databases(Vec<String>),
    Tables(String, Vec<Relation>),
    Columns(String, String, Vec<Column>),
    Result(u64, RunResult),
    Error(String),
}

/// Owns a tokio runtime on a background thread so the UI never blocks on the network.
pub struct Worker {
    tx: tokio::sync::mpsc::UnboundedSender<Cmd>,
    pub rx: mpsc::Receiver<Reply>,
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

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

async fn serve(
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<Cmd>,
    reply_tx: mpsc::Sender<Reply>,
    ctx: egui::Context,
) {
    let reply = move |r: Reply| {
        let _ = reply_tx.send(r);
        ctx.request_repaint();
    };
    let mut session: Option<Arc<Session>> = None;
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::Connect(config) => {
                session = None;
                match connect(&config).await {
                    Ok((s, schemas, dbs)) => {
                        session = Some(Arc::new(s));
                        reply(Reply::Schemas(schemas));
                        reply(Reply::Databases(dbs));
                    }
                    Err(e) => reply(Reply::Error(e.to_string())),
                }
            }
            Cmd::Disconnect => session = None,
            cmd => {
                let Some(s) = session.clone() else {
                    reply(match cmd {
                        Cmd::Run(id, _) => Reply::Result(id, Err("Not connected".into())),
                        _ => Reply::Error("Not connected".into()),
                    });
                    continue;
                };
                let reply = reply.clone();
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
        Cmd::Connect(_) | Cmd::Disconnect => unreachable!("handled in serve"),
    })
}
