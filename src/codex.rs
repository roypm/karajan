use crate::ipc::read_line;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::Command,
    sync::{Mutex, mpsc, oneshot, watch},
    time::timeout,
};

#[derive(Debug)]
pub enum Event {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Disconnected(String),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Inner {
    outgoing: mpsc::Sender<Value>,
    pending: Pending,
    next_id: AtomicU64,
    dead: AtomicBool,
    shutdown: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    pub async fn spawn(binary: &Path, events: mpsc::Sender<Event>) -> Result<Self> {
        let mut child = Command::new(binary)
            .args(["app-server", "--listen", "stdio://"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("No se pudo iniciar Codex app-server")?;
        let mut stdin = child.stdin.take().context("Codex no abrió stdin")?;
        let stdout = child.stdout.take().context("Codex no abrió stdout")?;
        let mut stderr = child.stderr.take().context("Codex no abrió stderr")?;
        let (outgoing, mut rx) = mpsc::channel::<Value>(256);
        let pending: Pending = Arc::default();
        let (shutdown, mut stop) = watch::channel(false);
        let client = Self {
            inner: Arc::new(Inner {
                outgoing,
                pending: pending.clone(),
                next_id: AtomicU64::new(1),
                dead: AtomicBool::new(false),
                shutdown,
            }),
        };
        let mut writer = tokio::spawn(async move {
            while let Some(value) = rx.recv().await {
                let mut bytes = serde_json::to_vec(&value)?;
                bytes.push(b'\n');
                stdin.write_all(&bytes).await?;
                stdin.flush().await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        let event_sender = events.clone();
        let reader = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Some(line) = read_line(&mut reader).await? {
                let value: Value =
                    serde_json::from_str(&line).context("Mensaje JSON inválido desde Codex")?;
                if let Some(method) = value.get("method").and_then(Value::as_str) {
                    let params = value.get("params").cloned().unwrap_or(Value::Null);
                    let event = match value.get("id") {
                        Some(id) => Event::Request {
                            id: id.clone(),
                            method: method.into(),
                            params,
                        },
                        None => Event::Notification {
                            method: method.into(),
                            params,
                        },
                    };
                    if event_sender.send(event).await.is_err() {
                        break;
                    }
                } else if let Some(id) = value.get("id").and_then(Value::as_u64)
                    && let Some(reply) = pending.lock().await.remove(&id)
                {
                    let result = if let Some(error) = value.get("error") {
                        Err(error.to_string())
                    } else {
                        Ok(value.get("result").cloned().unwrap_or(Value::Null))
                    };
                    let _ = reply.send(result);
                }
            }
            Ok::<_, anyhow::Error>(())
        });
        let stderr_task =
            tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
        let inner = client.inner.clone();
        tokio::spawn(async move {
            let mut reader = reader;
            let reason = tokio::select! {
                _ = stop.changed() => "Codex detenido".to_owned(),
                result = &mut reader => match result { Ok(Err(e)) => format!("Error leyendo Codex: {e}"), _ => "Codex cerró el canal".into() },
                result = &mut writer => format!("Se cerró la escritura hacia Codex: {result:?}"),
                result = child.wait() => format!("Codex terminó: {result:?}"),
            };
            inner.dead.store(true, Ordering::Release);
            for (_, reply) in inner.pending.lock().await.drain() {
                let _ = reply.send(Err(reason.clone()));
            }
            let _ = child.start_kill();
            let _ = child.wait().await;
            writer.abort();
            reader.abort();
            stderr_task.abort();
            let _ = events.send(Event::Disconnected(reason)).await;
        });
        let initialized = client.call("initialize", json!({
            "clientInfo":{"name":"karajan","title":"Karajan","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true,"requiredHumanApproval":true}
        })).await;
        if let Err(error) = initialized {
            client.shutdown();
            return Err(error);
        }
        client.send(json!({"method":"initialized"})).await?;
        Ok(client)
    }

    pub fn alive(&self) -> bool {
        !self.inner.dead.load(Ordering::Acquire)
    }
    pub fn shutdown(&self) {
        let _ = self.inner.shutdown.send(true);
    }

    async fn send(&self, value: Value) -> Result<()> {
        anyhow::ensure!(self.alive(), "Codex no está conectado");
        self.inner
            .outgoing
            .send(value)
            .await
            .map_err(|_| anyhow!("Canal de Codex cerrado"))
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.inner.pending.lock().await.insert(id, sender);
        if let Err(error) = self
            .send(json!({"id":id,"method":method,"params":params}))
            .await
        {
            self.inner.pending.lock().await.remove(&id);
            return Err(error);
        }
        let result = timeout(Duration::from_secs(60), receiver).await;
        self.inner.pending.lock().await.remove(&id);
        match result {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => bail!("{method}: {error}"),
            Ok(Err(_)) => bail!("Codex cerró la solicitud {method}"),
            Err(_) => {
                bail!("Codex no confirmó {method} en 60 s; su resultado puede ser desconocido")
            }
        }
    }

    pub async fn reply(&self, id: Value, result: Value) -> Result<()> {
        self.send(json!({"id":id,"result":result})).await
    }
    pub async fn reject(&self, id: Value, message: &str) -> Result<()> {
        self.send(json!({"id":id,"error":{"code":-32601,"message":message}}))
            .await
    }
}
