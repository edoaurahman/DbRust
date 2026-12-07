use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use dbrust_core::{Column, Config, QueryResult, Session};
use eframe::egui;

pub enum Cmd {
    Connect(Box<Config>),
    Run(String),
    Tables(String),
    Columns(String, String),
}

pub enum Reply {
    Connected(Vec<String>),
    Tables(String, Vec<String>),
    Columns(String, String, Vec<Column>),
    Result(QueryResult, Duration),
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
        if let Cmd::Connect(config) = cmd {
            match connect(&config).await {
                Ok((s, schemas)) => {
                    session = Some(Arc::new(s));
                    reply(Reply::Connected(schemas));
                }
                Err(e) => reply(Reply::Error(e.to_string())),
            }
            continue;
        }
        let Some(s) = session.clone() else {
            reply(Reply::Error("Not connected".into()));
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

async fn connect(config: &Config) -> dbrust_core::Result<(Session, Vec<String>)> {
    let s = dbrust_core::connect(config).await?;
    let schemas = s.schemas().await?;
    Ok((s, schemas))
}

async fn handle(s: &Session, cmd: Cmd) -> dbrust_core::Result<Reply> {
    Ok(match cmd {
        Cmd::Run(sql) => {
            let start = Instant::now();
            let r = s.run(&sql).await?;
            Reply::Result(r, start.elapsed())
        }
        Cmd::Tables(schema) => {
            let t = s.tables(&schema).await?;
            Reply::Tables(schema, t)
        }
        Cmd::Columns(schema, table) => {
            let c = s.columns(&schema, &table).await?;
            Reply::Columns(schema, table, c)
        }
        Cmd::Connect(_) => unreachable!("handled in serve"),
    })
}
