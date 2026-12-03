//! Opt-in end-to-end check against the user's authenticated Codex installation.
use anyhow::{Context, Result};
use karajan::{
    codex,
    domain::*,
    ipc::{self, Command, Paths},
};
use std::{
    process::{Child, Stdio},
    time::Duration,
};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn view(paths: &Paths) -> Result<View> {
    ipc::request(
        &paths.socket,
        &Command::Snapshot {
            project: None,
            agent: None,
        },
    )
    .await?
    .checked()?
    .view
    .context("No view")
}

async fn exercise(write: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project_path = temp.path().join("project");
    std::fs::create_dir(&project_path)?;
    std::fs::write(
        project_path.join("sample.txt"),
        "Karajan diagnostic baseline\n",
    )?;
    for args in [
        vec!["init", "-q"],
        vec!["add", "sample.txt"],
        vec![
            "-c",
            "user.name=Karajan diagnostic",
            "-c",
            "user.email=diagnostic@example.invalid",
            "commit",
            "-qm",
            "Baseline",
        ],
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&project_path)
            .args(args)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let binary = std::env::var_os("KRJ_CODEX_BIN")
        .map(Into::into)
        .unwrap_or_else(|| "codex".into());
    let paths = Paths::new(temp.path().join("data"), binary);
    let mut child = ChildGuard(
        std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
            .args([
                "--data-dir".as_ref(),
                paths.data.as_os_str(),
                "--codex-bin".as_ref(),
                paths.codex.as_os_str(),
                "__daemon".as_ref(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(v) = view(&paths).await
                && !v.models.is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("Codex did not connect")?;
    let added = ipc::request(
        &paths.socket,
        &Command::AddProject {
            path: project_path.clone(),
            name: Some("Diagnóstico temporal".into()),
        },
    )
    .await?
    .checked()?;
    let project: Id = serde_json::from_value(added.value.context("Project ID")?)?;
    let mut team = Team::standard(None);
    for agent in &mut team.agents {
        agent.access = Access::ReadOnly;
        agent.approval = ApprovalPolicy::Never;
    }
    team.agents[0].instructions="Prueba de integración. Cuando el usuario pida el diagnóstico, crea exactamente una tarea usando krj_create_task. El encargo debe indicar que es sintético, que no requiere modificar ni leer archivos, y que no se deben invocar herramientas. No hagas tú la tarea. Responde brevemente tras crearla.".into();
    team.agents[1].instructions="Prueba sintética del transporte. No leas ni cambies archivos y no uses herramientas. Devuelve result done, un resumen breve que indique diagnóstico sin cambios, y arrays vacíos. Si recibes el hallazgo sintético H1, indica en el resumen que queda atendido por ser la segunda pasada del diagnóstico; no inventes comprobaciones de código.".into();
    team.agents[2].instructions="Prueba sintética de devoluciones, sin revisión de código. No uses herramientas ni leas ni cambies archivos. Si attempt es 1, devuelve changes_requested con un único finding H1: 'Devolución sintética de diagnóstico', referencia 'diagnóstico', cambio solicitado 'Repetir la etapa para comprobar el retorno', criterio 'Segunda pasada registrada'. En attempt 2 devuelve done, findings vacío. Explica siempre que no hay un defecto real de código y deja checks vacío.".into();
    if write {
        team.agents[0].instructions="Crea exactamente una tarea con krj_create_task para cambiar únicamente sample.txt a la línea exacta 'Karajan updated by task' seguida de salto de línea. Criterio: contenido exacto y ningún otro archivo modificado. No implementes tú el cambio.".into();
        team.agents[1].access = Access::Workspace;
        team.agents[1].instructions="Implementa el encargo en tu worktree. Cambia únicamente sample.txt al contenido solicitado. Comprueba su contenido y el diff; devuelve un traspaso done con las comprobaciones reales. No hagas commits ni cambies ramas.".into();
        team.agents[2].instructions="Revisa sample.txt y el diff en el worktree de la tarea. Si contiene exactamente 'Karajan updated by task' seguido de salto de línea y no hay más archivos modificados, devuelve done con las comprobaciones realizadas; si no, changes_requested con los hallazgos. No modifiques archivos.".into();
    }
    let orchestrator = team.orchestrator.context("Orchestrator")?;
    ipc::request(&paths.socket, &Command::SetTeam { project, team })
        .await?
        .checked()?;
    let input = if write {
        "Crea exactamente una tarea para actualizar sample.txt a 'Karajan updated by task' seguido de salto de línea, sin otros cambios. Usa krj_create_task."
    } else {
        "Crea exactamente una tarea de diagnóstico sintético para comprobar el recorrido del flujo y una devolución. No requiere tocar código. Usa krj_create_task y no crees ninguna otra tarea."
    };
    ipc::request(
        &paths.socket,
        &Command::Send {
            project,
            agent: orchestrator,
            text: input.into(),
        },
    )
    .await?
    .checked()?;
    let outcome = tokio::time::timeout(Duration::from_secs(180), async {
        let mut previous = String::new();
        loop {
            let v = view(&paths).await?;
            let progress = v
                .state
                .tasks
                .iter()
                .map(|t| {
                    format!(
                        "#{} {} {:?} ({} entregas)",
                        t.number,
                        t.stage,
                        t.status,
                        t.deliveries.len()
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            if progress != previous {
                println!("{progress}");
                previous = progress;
            }
            if let Some(task) = v
                .state
                .tasks
                .iter()
                .find(|t| t.status == TaskStatus::Blocked)
            {
                anyhow::bail!("Task blocked: {:?}", task.error);
            }
            if !v.state.tasks.is_empty()
                && v.state
                    .tasks
                    .iter()
                    .all(|t| t.status == TaskStatus::Completed)
                && v.state.runs.is_empty()
            {
                return Ok::<_, anyhow::Error>(v);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .context("Live pipeline timed out")?;
    let snapshot = view(&paths).await?;
    let _ = ipc::request(&paths.socket, &Command::Stop).await;
    for _ in 0..30 {
        if child.0.try_wait()?.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Archive only the conversations created in this temporary diagnostic project.
    let (events, mut receiver) = tokio::sync::mpsc::channel(128);
    let drain = tokio::spawn(async move { while receiver.recv().await.is_some() {} });
    if let Ok(client) = codex::Client::spawn(&paths.codex, events).await {
        for session in &snapshot.state.sessions {
            let _ = client
                .call(
                    "thread/archive",
                    serde_json::json!({"threadId":session.thread}),
                )
                .await;
        }
        client.shutdown();
    }
    drain.abort();
    let completed = outcome?;
    assert_eq!(completed.state.tasks.len(), 1);
    let task = &completed.state.tasks[0];
    if write {
        assert_eq!(task.deliveries.len(), 2);
        assert_eq!(task.deliveries[1].handoff.result, "done");
    } else {
        assert_eq!(task.deliveries.len(), 4);
        assert_eq!(task.deliveries[1].handoff.result, "changes_requested");
        assert_eq!(task.deliveries[3].handoff.result, "done");
    }
    assert_eq!(
        std::fs::read_to_string(
            task.worktree
                .as_ref()
                .context("Worktree")?
                .join("sample.txt")
        )?,
        if write {
            "Karajan updated by task\n"
        } else {
            "Karajan diagnostic baseline\n"
        }
    );
    assert_eq!(
        std::fs::read_to_string(project_path.join("sample.txt"))?,
        "Karajan diagnostic baseline\n"
    );
    println!(
        "Live Codex pipeline passed: 1 task, {} handoffs, root project unchanged.",
        task.deliveries.len()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "Consumes Codex usage; run explicitly with an authenticated local Codex."]
async fn real_codex_orchestrator_implementation_review_and_return() -> Result<()> {
    exercise(false).await
}

#[tokio::test]
#[ignore = "Consumes Codex usage and writes only in a temporary Git worktree; run explicitly."]
async fn real_codex_can_modify_task_worktree() -> Result<()> {
    exercise(true).await
}
