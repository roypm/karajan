use anyhow::{Context, Result, bail};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{process::Command, time::timeout};

async fn git(path: &Path, args: &[&std::ffi::OsStr]) -> Result<String> {
    let output = timeout(
        Duration::from_secs(30),
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("Git excedió el tiempo de espera")??;
    if !output.status.success() {
        bail!("Git: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub async fn prepare(
    project: &Path,
    destination: &Path,
    branch: &str,
) -> Result<(PathBuf, String)> {
    let root = git(project, &["rev-parse".as_ref(), "--show-toplevel".as_ref()]).await?;
    anyhow::ensure!(
        Path::new(&root).canonicalize()? == project.canonicalize()?,
        "Selecciona la raíz del repositorio Git como proyecto"
    );
    let dirty = git(project, &["status".as_ref(), "--porcelain".as_ref()]).await?;
    anyhow::ensure!(
        dirty.is_empty(),
        "El proyecto tiene cambios sin commit; guárdalos antes de iniciar una tarea para que su worktree parta del código esperado"
    );
    let base = git(
        project,
        &["rev-parse".as_ref(), "--verify".as_ref(), "HEAD".as_ref()],
    )
    .await
    .context("El proyecto necesita un repositorio Git con al menos un commit")?;
    anyhow::ensure!(
        !destination.exists(),
        "El destino del worktree ya existe; inspecciónalo antes de reintentar"
    );
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    git(
        project,
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            destination.as_os_str(),
            base.as_ref(),
        ],
    )
    .await?;
    Ok((destination.to_owned(), base))
}

pub async fn verify(path: &Path, branch: &str) -> Result<()> {
    let actual = git(
        path,
        &["symbolic-ref".as_ref(), "--short".as_ref(), "HEAD".as_ref()],
    )
    .await?;
    anyhow::ensure!(
        actual == branch,
        "La rama del worktree cambió; esperaba {branch}, encontré {actual}"
    );
    Ok(())
}
