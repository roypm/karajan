use crate::{
    engine::{Engine, Request},
    ipc::{self, Paths, Response},
};
use anyhow::{Context, Result};
use fs2::FileExt;
use std::{fs::OpenOptions, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::UnixListener,
    sync::{mpsc, oneshot},
    time::timeout,
};

pub async fn serve(paths: Paths) -> Result<()> {
    paths.prepare()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.data.join("runtime/daemon.lock"))?;
    if lock.try_lock_exclusive().is_err() {
        return Ok(());
    }
    if paths.socket.exists() {
        std::fs::remove_file(&paths.socket)?;
    }
    let listener =
        UnixListener::bind(&paths.socket).context("No se pudo crear el socket del motor")?;
    let (sender, receiver) = mpsc::channel::<Request>(128);
    let engine = Engine::open(paths.clone())?;
    let service = tokio::spawn(engine.run(receiver));
    tokio::pin!(service);
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut handlers = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            result=&mut service=>{result??;break;}
            result=listener.accept()=>{
                let (connection,_)=result?;let sender=sender.clone();
                if handlers.len()>=128 {drop(connection);continue;}
                handlers.spawn(async move {
                    let mut reader=BufReader::new(connection);
                    let result=timeout(Duration::from_secs(8),async {
                        let line=ipc::read_line(&mut reader).await?.context("Solicitud vacía")?;
                        let command=serde_json::from_str(&line)?;
                        let (reply,response)=oneshot::channel();
                        sender.send(Request {command,reply}).await.context("Motor cerrado")?;
                        response.await.context("El motor no pudo responder")
                    }).await;
                    let response=match result {Ok(Ok(value))=>value,Ok(Err(e))=>Response::error(format!("{e:#}")),Err(_)=>Response::error("Tiempo de espera agotado")};
                    if let Ok(mut bytes)=serde_json::to_vec(&response) {
                        if bytes.len()>ipc::MAX_FRAME {bytes=serde_json::to_vec(&Response::error("La vista supera el tamaño máximo; consulta los datos locales")).unwrap_or_default();}
                        bytes.push(b'\n');let _=reader.get_mut().write_all(&bytes).await;
                    }
                });
            }
            Some(_)=handlers.join_next()=>{},
            _=async {tokio::select!{_=&mut signal=>{},_=terminate.recv()=>{}}}=>{
                let (reply,response)=oneshot::channel();
                let _=sender.send(Request {command:ipc::Command::Stop,reply}).await;
                let _=response.await;
                service.as_mut().await??;
                break;
            }
        }
    }
    // Let Stop's response reach its client before the process exits.
    let _ = timeout(Duration::from_secs(2), async {
        while handlers.join_next().await.is_some() {}
    })
    .await;
    handlers.abort_all();
    let _ = std::fs::remove_file(&paths.socket);
    drop(lock);
    Ok(())
}
