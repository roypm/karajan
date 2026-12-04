use anyhow::{Context, Result};
use karajan::{
    domain::*,
    ipc::{self, Command, Paths},
};
use std::{
    path::PathBuf,
    process::{Child, Stdio},
    time::Duration,
};

struct Service {
    child: Child,
    paths: Paths,
    temp: tempfile::TempDir,
    fixture: PathBuf,
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Service {
    fn cli(
        &self,
        args: &[&str],
        input: Option<&serde_json::Value>,
    ) -> Result<(i32, karajan::automation::ApiResponse)> {
        use std::io::Write;
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
            .arg("--json")
            .arg("--data-dir")
            .arg(&self.paths.data)
            .arg("--codex-bin")
            .arg(&self.fixture)
            .args(args)
            .env("KRJ_FIXTURE_HOME", self.temp.path().join("fixture"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(value) = input {
            child
                .stdin
                .take()
                .context("stdin")?
                .write_all(&serde_json::to_vec(value)?)?;
        } else {
            drop(child.stdin.take());
        }
        let output = child.wait_with_output()?;
        anyhow::ensure!(
            output.stderr.is_empty(),
            "Unexpected stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let response = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "Non-JSON stdout: {}",
                String::from_utf8_lossy(&output.stdout)
            )
        })?;
        Ok((output.status.code().unwrap_or(-1), response))
    }

    async fn start(mode: &str) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let fixture = temp.path().join("fake-codex");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/codex.py"),
            &fixture,
        )?;
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700))?;
        let paths = Paths::new(temp.path().join("data"), fixture.clone());
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
            .args([
                "--data-dir".as_ref(),
                paths.data.as_os_str(),
                "--codex-bin".as_ref(),
                fixture.as_os_str(),
                "__daemon".as_ref(),
            ])
            .env("KRJ_FIXTURE_HOME", temp.path().join("fixture"))
            .env("KRJ_FIXTURE_MODE", mode)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let service = Self {
            child,
            paths,
            temp,
            fixture,
        };
        service.wait(|v| !v.models.is_empty()).await?;
        Ok(service)
    }
    async fn send(&self, command: Command) -> Result<ipc::Response> {
        ipc::request(&self.paths.socket, &command).await?.checked()
    }
    async fn view(&self) -> Result<View> {
        self.send(Command::Snapshot {
            project: None,
            agent: None,
        })
        .await?
        .view
        .context("No view")
    }
    async fn wait(&self, condition: impl Fn(&View) -> bool) -> Result<View> {
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Ok(v) = self.view().await
                    && condition(&v)
                {
                    return Ok(v);
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .context("Service did not reach expected state")?
    }
    async fn project(&self) -> Result<(Id, Id)> {
        let path = self.temp.path().join("project");
        std::fs::create_dir(&path)?;
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "Baseline",
            ],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .output()?;
            anyhow::ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let response = self.send(Command::AddProject { path, name: None }).await?;
        let project: Id = serde_json::from_value(response.value.context("Project ID")?)?;
        let team = Team::standard(Some("fixture-model".into()));
        let orchestrator = team.orchestrator.context("Orchestrator")?;
        self.send(Command::SetTeam { project, team }).await?;
        Ok((project, orchestrator))
    }
    async fn stop(&mut self) -> Result<()> {
        self.send(Command::Stop).await?;
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if self.child.try_wait()?.is_some() {
                    break Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        Ok(())
    }
}

#[tokio::test]
async fn agent_reasoning_effort_uses_catalog_and_reaches_turn_start() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, _) = service.project().await?;
    let view = service.view().await?;
    let catalog_model = view
        .models
        .iter()
        .find(|model| model.id == "fixture-model")
        .context("Fixture model")?;
    assert_eq!(
        catalog_model.default_reasoning_effort.as_deref(),
        Some("medium")
    );
    assert_eq!(catalog_model.supported_reasoning_efforts.len(), 5);

    let mut agent = view.state.project(project).context("Project")?.team.agents[1].clone();
    agent.reasoning_effort = Some("xhigh".into());
    service
        .send(Command::SaveAgent {
            project,
            agent: agent.clone(),
            orchestrator: false,
        })
        .await?;
    let configuration = service
        .send(Command::GetConfiguration { project })
        .await?
        .value
        .context("Configuration")?;
    assert_eq!(configuration["agents"][1]["reasoning_effort"], "xhigh");
    service
        .send(Command::Send {
            project,
            agent: agent.id,
            text: "Test effort".into(),
        })
        .await?;

    let threads_file = service.temp.path().join("fixture/threads.json");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(contents) = std::fs::read_to_string(&threads_file)
                && let Ok(threads) = serde_json::from_str::<serde_json::Value>(&contents)
                && threads
                    .as_object()
                    .is_some_and(|rows| rows.values().any(|thread| thread["lastEffort"] == "xhigh"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("No se envió el nivel de razonamiento al turno")?;
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn full_loop_is_durable_and_duplicate_tool_calls_create_only_one_task() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, agent) = service.project().await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "create 1 duplicate".into(),
        })
        .await?;
    let view = service
        .wait(|v| {
            v.state.tasks.len() == 1
                && v.state.tasks[0].status == TaskStatus::Completed
                && v.state.runs.is_empty()
        })
        .await?;
    let task = &view.state.tasks[0];
    assert_eq!(task.deliveries.len(), 4);
    assert_eq!(task.visits["implementar"], 2);
    assert!(task.worktree.as_ref().is_some_and(|p| p.exists()));
    assert_eq!(task.deliveries[1].handoff.result, "changes_requested");
    assert_eq!(task.deliveries[1].handoff.findings[0].id, "H1");
    service.stop().await?;
    let store = karajan::store::Store::open(&service.paths.data.join("karajan.db"))?;
    let saved = store.load()?;
    assert_eq!(saved.tasks.len(), 1);
    assert_eq!(saved.tasks[0].status, TaskStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn selecting_project_persists_last_used_time_and_exposes_it_to_api() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, _) = service.project().await?;
    let reference = project.to_string();
    let (code, response) = service.cli(&["use", &reference], None)?;
    assert_eq!(code, 0);
    assert!(response.ok);
    let view = service.view().await?;
    let selected = view.state.project(project).context("Selected project")?;
    assert!(selected.last_used_at > 0);
    let rows = service.send(Command::ListProjects).await?;
    let rows = rows.value.context("Project list")?;
    assert_eq!(rows[0]["id"], project.to_string());
    assert!(rows[0]["last_used_at"].as_u64().unwrap_or_default() > 0);
    let status = service
        .send(Command::EngineStatus)
        .await?
        .value
        .context("Engine status")?;
    assert_eq!(
        status["ipc_protocol_version"].as_u64(),
        Some(u64::from(karajan::ipc::PROTOCOL_VERSION))
    );
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn registers_existing_project_folders_and_reuses_saved_team_templates() -> Result<()> {
    use serde_json::Value;
    let mut service = Service::start("").await?;
    let (source, _) = service.project().await?;
    let saved = service
        .send(Command::SaveTemplate {
            project: source,
            name: "Backend team".into(),
        })
        .await?;
    assert!(saved.ok);
    let source_arg = source.to_string();
    let (code, saved_cli) = service.cli(&["template-save", &source_arg, "CLI team"], None)?;
    assert_eq!(code, 0);
    assert!(saved_cli.ok);
    let (code, listed_cli) = service.cli(&["templates"], None)?;
    assert_eq!(code, 0);
    assert!(listed_cli.ok);
    let templates = service.send(Command::ListTemplates).await?;
    let templates: Value = templates.value.context("Templates")?;
    let template = templates
        .as_array()
        .context("Template list")?
        .iter()
        .find(|template| template["name"] == "Backend team")
        .and_then(|template| template["id"].as_str())
        .context("Template ID")?;
    let missing_folder = service.temp.path().join("folder-karajan-must-not-create");
    assert!(
        service
            .send(Command::AddProject {
                path: missing_folder.clone(),
                name: Some("Must not be created".into()),
            })
            .await
            .is_err()
    );
    assert!(!missing_folder.exists());
    let destination = service.temp.path().join("existing-folder-cli");
    std::fs::create_dir(&destination)?;
    let destination_arg = destination.to_string_lossy().to_string();
    let (code, created) = service.cli(
        &["add", &destination_arg, "--name", "Visible CLI project"],
        None,
    )?;
    assert_eq!(code, 0);
    assert!(created.ok);
    assert!(destination.is_dir());
    let projects = service.send(Command::ListProjects).await?;
    let projects: Value = projects.value.context("Project list")?;
    let project: Id = serde_json::from_value(
        projects
            .as_array()
            .context("Project array")?
            .iter()
            .find(|row| row["path"].as_str() == Some(destination_arg.as_str()))
            .context("Registered CLI project")?["id"]
            .clone(),
    )?;
    let api_folder = service.temp.path().join("existing-folder-api");
    std::fs::create_dir(&api_folder)?;
    let second_project = service
        .send(Command::AddProject {
            path: api_folder,
            name: Some("Visible API project".into()),
        })
        .await?;
    let second_project_id: Id =
        serde_json::from_value(second_project.value.context("API project")?)?;
    let project_arg = project.to_string();
    let (code, applied) = service.cli(&["template-apply", &project_arg, template], None)?;
    assert_eq!(code, 0);
    assert!(applied.ok);
    service
        .send(Command::ApplyTemplate {
            project: second_project_id,
            template: template.parse()?,
        })
        .await?;
    let new_project = service.send(Command::GetProject { project }).await?;
    let new_project: Project = serde_json::from_value(new_project.value.context("Project")?)?;
    let source_team = service
        .send(Command::GetProject { project: source })
        .await?;
    let source_team: Project = serde_json::from_value(source_team.value.context("Source")?)?;
    assert!(new_project.team.validate().is_ok());
    assert!(new_project.team.agents.iter().all(|agent| {
        !source_team
            .team
            .agents
            .iter()
            .any(|source| source.id == agent.id)
    }));
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn completed_work_waits_without_reserving_the_previous_agent() -> Result<()> {
    let mut service = Service::start("hold-reviewer").await?;
    let (project, agent) = service.project().await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "create 3".into(),
        })
        .await?;
    let view = service
        .wait(|v| {
            v.state.tasks.len() == 3
                && v.state.tasks.iter().all(|t| !t.deliveries.is_empty())
                && v.state
                    .tasks
                    .iter()
                    .filter(|t| t.status == TaskStatus::Waiting)
                    .count()
                    == 2
        })
        .await?;
    let team = &view.state.project(project).context("Project")?.team;
    let implementer = team.agents[1].id;
    let reviewer = team.agents[2].id;
    assert!(!view.state.busy(project, implementer));
    assert!(view.state.busy(project, reviewer));
    assert_eq!(
        view.state
            .runs
            .iter()
            .filter(|r| r.agent == reviewer)
            .count(),
        1
    );
    std::fs::write(service.temp.path().join("fixture/release"), "")?;
    let view = service
        .wait(|v| {
            v.state
                .tasks
                .iter()
                .all(|t| t.status == TaskStatus::Completed)
        })
        .await?;
    let worktrees: std::collections::BTreeSet<_> = view
        .state
        .tasks
        .iter()
        .filter_map(|t| t.worktree.clone())
        .collect();
    assert_eq!(worktrees.len(), 3);
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn approvals_remain_pending_without_a_ui_and_interrupts_release_agent() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, agent) = service.project().await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "approval".into(),
        })
        .await?;
    let view = service.wait(|v| v.approvals.len() == 1).await?;
    assert!(view.state.busy(project, agent));
    service
        .send(Command::Approve {
            id: view.approvals[0].id.clone(),
            accept: false,
        })
        .await?;
    service
        .wait(|v| v.state.runs.is_empty() && v.approvals.is_empty())
        .await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "file-approval".into(),
        })
        .await?;
    let view = service.wait(|v| v.approvals.len() == 1).await?;
    assert!(view.approvals[0].description.contains("sample.txt"));
    assert!(
        view.approvals[0]
            .description
            .contains("+diagnostic-content")
    );
    service
        .send(Command::Approve {
            id: view.approvals[0].id.clone(),
            accept: false,
        })
        .await?;
    service
        .wait(|v| v.state.runs.is_empty() && v.approvals.is_empty())
        .await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "hold".into(),
        })
        .await?;
    service
        .wait(|v| v.state.runs.iter().any(|r| r.turn.is_some()))
        .await?;
    service.send(Command::Interrupt { project, agent }).await?;
    service.wait(|v| v.state.runs.is_empty()).await?;
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn graceful_shutdown_preserves_projects_and_allows_resume() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, agent) = service.project().await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "hello".into(),
        })
        .await?;
    service.wait(|v| v.state.runs.is_empty()).await?;
    service.stop().await?;
    service.child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args([
            "--data-dir".as_ref(),
            service.paths.data.as_os_str(),
            "--codex-bin".as_ref(),
            service.fixture.as_os_str(),
            "__daemon".as_ref(),
        ])
        .env("KRJ_FIXTURE_HOME", service.temp.path().join("fixture"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    service.wait(|v| !v.models.is_empty()).await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "hello again".into(),
        })
        .await?;
    let view = service.wait(|v| v.state.runs.is_empty()).await?;
    assert_eq!(view.state.projects.len(), 1);
    assert_eq!(view.state.sessions.len(), 1);
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn restart_blocks_an_active_task_without_replaying_it() -> Result<()> {
    let mut service = Service::start("hold-reviewer").await?;
    let (project, agent) = service.project().await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "create 1".into(),
        })
        .await?;
    service
        .wait(|v| {
            v.state
                .tasks
                .iter()
                .any(|t| t.stage == "revisar" && t.status == TaskStatus::Running)
        })
        .await?;
    service.child.kill()?;
    service.child.wait()?;
    service.child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args([
            "--data-dir".as_ref(),
            service.paths.data.as_os_str(),
            "--codex-bin".as_ref(),
            service.fixture.as_os_str(),
            "__daemon".as_ref(),
        ])
        .env("KRJ_FIXTURE_HOME", service.temp.path().join("fixture"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let view = service
        .wait(|v| !v.models.is_empty() && v.state.tasks[0].status == TaskStatus::Blocked)
        .await?;
    assert!(view.state.runs.is_empty());
    assert_eq!(view.state.tasks[0].deliveries.len(), 1);
    assert!(
        view.state.tasks[0]
            .worktree
            .as_ref()
            .is_some_and(|p| p.exists())
    );
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn importing_another_projects_team_does_not_share_agent_identity() -> Result<()> {
    let mut service = Service::start("").await?;
    let (first, _) = service.project().await?;
    let first_team = service
        .view()
        .await?
        .state
        .project(first)
        .context("Project")?
        .team
        .clone();
    let path = service.temp.path().join("second");
    std::fs::create_dir(&path)?;
    let response = service
        .send(Command::AddProject { path, name: None })
        .await?;
    let second: Id = serde_json::from_value(response.value.context("ID")?)?;
    service
        .send(Command::SetTeam {
            project: second,
            team: first_team.clone(),
        })
        .await?;
    let view = service.view().await?;
    let second_team = &view.state.project(second).context("Second project")?.team;
    second_team.validate()?;
    for agent in &second_team.agents {
        assert!(!first_team.agents.iter().any(|a| a.id == agent.id));
    }
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn cli_can_provision_configure_orchestrate_and_follow_without_a_tui() -> Result<()> {
    use karajan::automation::TeamSpec;
    use serde_json::json;
    let mut service = Service::start("").await?;
    let path = service.temp.path().join("automated");
    std::fs::create_dir(&path)?;
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Baseline",
        ],
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(args)
            .output()?;
        assert!(output.status.success());
    }
    let mut spec = TeamSpec::from_team(&Team::standard(Some("fixture-model".into())));
    for agent in &mut spec.agents {
        agent.id = None;
        agent.access = Access::FullAccess;
        agent.approval = ApprovalPolicy::Never;
    }
    let provision = json!({"path":path,"name":"AI workspace","team":spec});
    let (code, dry) = service.cli(&["create", "--dry-run"], Some(&provision))?;
    assert_eq!(code, 0);
    assert!(dry.ok);
    assert!(service.view().await?.state.projects.is_empty());
    let (code, created) = service.cli(&["create"], Some(&provision))?;
    assert_eq!(code, 0);
    assert!(created.ok);
    let project: Id =
        serde_json::from_value(created.data.context("Created")?["project"]["id"].clone())?;
    let (code, configuration) = service.cli(&["configuration", "AI workspace"], None)?;
    assert_eq!(code, 0);
    let mut edited = configuration.data.context("Configuration")?;
    edited["agents"][1]["instructions"] = json!("Updated by an external agent");
    let (code, validated) =
        service.cli(&["configure", "AI workspace", "--dry-run"], Some(&edited))?;
    assert_eq!(code, 0);
    assert!(validated.ok);
    assert_ne!(
        service
            .view()
            .await?
            .state
            .project(project)
            .context("Project")?
            .team
            .agents[1]
            .instructions,
        "Updated by an external agent"
    );
    let (code, applied) = service.cli(&["configure", "AI workspace"], Some(&edited))?;
    assert_eq!(code, 0);
    assert!(applied.ok);
    assert_eq!(
        service
            .view()
            .await?
            .state
            .project(project)
            .context("Project")?
            .team
            .agents[1]
            .instructions,
        "Updated by an external agent"
    );
    let (code, sent) = service.cli(
        &[
            "orchestrate",
            "AI workspace",
            "--message",
            "create 1",
            "--request-id",
            "external-1",
        ],
        None,
    )?;
    assert_eq!(code, 0);
    let run = sent.data.context("Run")?["run_id"]
        .as_str()
        .context("Run id")?
        .to_owned();
    let (code, finished) = service.cli(&["wait", &run, "--timeout", "5"], None)?;
    assert_eq!(code, 0);
    assert_eq!(finished.data.context("Run report")?["status"], "completed");
    let v = service
        .wait(|v| v.state.tasks.len() == 1 && v.state.tasks[0].status == TaskStatus::Completed)
        .await?;
    assert_eq!(v.state.tasks[0].deliveries.len(), 4);
    let task = v.state.tasks[0].id.to_string();
    let (code, finished_task) = service.cli(&["wait", &task, "--task", "--timeout", "1"], None)?;
    assert_eq!(code, 0);
    assert!(finished_task.ok);
    let (code, replayed) = service.cli(
        &[
            "orchestrate",
            "AI workspace",
            "--message",
            "create 1",
            "--request-id",
            "external-1",
        ],
        None,
    )?;
    assert_eq!(code, 0);
    let replayed = replayed.data.context("Replay")?;
    assert_eq!(replayed["run_id"], run);
    assert_eq!(replayed["replayed"], true);
    let (code, conflict) = service.cli(
        &[
            "orchestrate",
            "AI workspace",
            "--message",
            "create 2",
            "--request-id",
            "external-1",
        ],
        None,
    )?;
    assert_eq!(code, 1);
    assert!(!conflict.ok);
    assert_eq!(
        conflict.error.context("Conflict")?.code,
        "idempotency_conflict"
    );
    assert_eq!(service.view().await?.state.tasks.len(), 1);
    let (code, history) = service.cli(
        &["conversation", "AI workspace", "Director", "--limit", "1"],
        None,
    )?;
    assert_eq!(code, 0);
    let history = history.data.context("History")?;
    assert_eq!(history["messages"].as_array().context("Messages")?.len(), 1);
    let cursor = history["next_cursor"].as_str().context("Cursor")?;
    let (code, older) = service.cli(
        &[
            "conversation",
            "AI workspace",
            "Director",
            "--limit",
            "1",
            "--before",
            cursor,
        ],
        None,
    )?;
    assert_eq!(code, 0);
    assert_ne!(
        older.data.context("Older")?["messages"][0]["id"],
        history["messages"][0]["id"]
    );
    let (code, read) = service.cli(
        &["api"],
        Some(&json!({"api_version":1,"operation":{"command":"get_run","run":run}})),
    )?;
    assert_eq!(code, 0);
    let report = read.data.context("Read")?;
    assert_eq!(report["status"], "completed");
    assert_eq!(
        report["tasks"].as_array().context("Tasks from run")?.len(),
        1
    );
    service.stop().await?;
    let store = karajan::store::Store::open(&service.paths.data.join("karajan.db"))?;
    let id = run.parse()?;
    assert!(store.run_result(id)?.is_some());
    drop(store);
    service.child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args([
            "--data-dir".as_ref(),
            service.paths.data.as_os_str(),
            "--codex-bin".as_ref(),
            service.fixture.as_os_str(),
            "__daemon".as_ref(),
        ])
        .env("KRJ_FIXTURE_HOME", service.temp.path().join("fixture"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    service.wait(|v| !v.models.is_empty()).await?;
    let (code, replayed) = service.cli(
        &[
            "orchestrate",
            "AI workspace",
            "--message",
            "create 1",
            "--request-id",
            "external-1",
        ],
        None,
    )?;
    assert_eq!(code, 0);
    let replayed = replayed.data.context("Durable receipt")?;
    assert_eq!(replayed["run_id"], run);
    assert_eq!(replayed["replayed"], true);
    assert!(service.view().await?.state.runs.is_empty());
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn cli_wait_reports_timeout_and_interrupted_run_explicitly() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, agent) = service.project().await?;
    let response = service
        .send(Command::SendReliable {
            project,
            agent,
            text: "hold".into(),
            key: "hold-1".into(),
        })
        .await?;
    let run = response.value.context("Run")?["run_id"]
        .as_str()
        .context("ID")?
        .to_owned();
    service
        .wait(|v| v.state.runs.iter().any(|r| r.turn.is_some()))
        .await?;
    let (code, pending) = service.cli(&["wait", &run, "--timeout", "1"], None)?;
    assert_eq!(code, 3);
    assert_eq!(pending.error.context("Timeout")?.code, "wait_timeout");
    service.send(Command::Interrupt { project, agent }).await?;
    service.wait(|v| v.state.runs.is_empty()).await?;
    let (code, stopped) = service.cli(&["wait", &run, "--timeout", "1"], None)?;
    assert_eq!(code, 1);
    assert_eq!(stopped.data.context("Stopped")?["status"], "interrupted");
    service.stop().await?;
    Ok(())
}

#[test]
fn discovery_and_invalid_api_input_never_need_a_running_daemon() -> Result<()> {
    use serde_json::{Value, json};
    use std::io::Write;
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("no-daemon");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .arg("--data-dir")
        .arg(&data)
        .args(["--codex-bin", "/does/not/exist", "capabilities"])
        .output()?;
    assert!(output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout)?;
    let ops = response["data"]["operations"]
        .as_array()
        .context("Operations")?;
    assert!(ops.contains(&json!("configure")));
    assert!(ops.contains(&json!("send_reliable")));
    assert!(ops.contains(&json!("select_project")));
    assert!(ops.contains(&json!("list_templates")));
    assert!(ops.contains(&json!("save_template")));
    assert!(ops.contains(&json!("apply_template")));
    assert!(ops.contains(&json!("reorder_agents")));
    assert!(!ops.contains(&json!("create_project_directory")));
    assert!(
        !response["data"]["not_implemented"]
            .as_array()
            .context("Pending capabilities")?
            .contains(&json!("saved_templates"))
    );
    assert!(!data.exists());
    let schema = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["--codex-bin", "/does/not/exist", "schema", "project"])
        .output()?;
    assert!(schema.status.success());
    let schema: Value = serde_json::from_slice(&schema.stdout)?;
    assert_eq!(schema["data"]["properties"]["path"]["type"], "string");
    let agent_schema = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["--codex-bin", "/does/not/exist", "schema", "agent"])
        .output()?;
    assert!(agent_schema.status.success());
    let agent_schema: Value = serde_json::from_slice(&agent_schema.stdout)?;
    assert!(
        agent_schema["data"]["properties"]
            .as_object()
            .is_some_and(|properties| properties.contains_key("reasoning_effort"))
    );
    for (input, expected) in [
        (
            json!({"api_version":999,"operation":{"command":"list_projects"}}),
            "unsupported_api_version",
        ),
        (
            json!({"api_version":1,"operation":{"command":"invented_operation"}}),
            "invalid_request",
        ),
    ] {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
            .arg("--data-dir")
            .arg(&data)
            .arg("api")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("stdin")?
            .write_all(&serde_json::to_vec(&input)?)?;
        let output = child.wait_with_output()?;
        assert!(!output.status.success());
        assert!(output.stderr.is_empty());
        let response: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(response["error"]["code"], expected);
        assert!(!data.exists());
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_krj"))
        .args(["--json", "--unknown-option"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
    Ok(())
}

#[tokio::test]
async fn automation_can_edit_the_director_and_decide_normal_approvals() -> Result<()> {
    use serde_json::json;
    let mut service = Service::start("").await?;
    let (project, agent) = service.project().await?;
    let spec = json!({"name":"Director","role":"Orquestación","instructions":"Configured without the TUI","model":"fixture-model","reasoning_effort":"high","access":"full_access","approval":"never"});
    let (code, saved) = service.cli(&["agent-save", "project"], Some(&spec))?;
    assert_eq!(code, 0);
    assert!(saved.ok);
    let v = service.view().await?;
    let p = v.state.project(project).context("Project")?;
    assert_eq!(p.team.orchestrator, Some(agent));
    assert_eq!(p.team.agents[0].access, Access::FullAccess);
    assert_eq!(p.team.agents[0].reasoning_effort.as_deref(), Some("high"));
    service
        .send(Command::Send {
            project,
            agent,
            text: "approval".into(),
        })
        .await?;
    let v = service.wait(|v| v.approvals.len() == 1).await?;
    let (code, pending) = service.cli(
        &["wait", &v.state.runs[0].id.to_string(), "--timeout", "5"],
        None,
    )?;
    assert_eq!(code, 4);
    assert_eq!(pending.error.context("Approval")?.code, "approval_required");
    let (code, approved) = service.cli(&["approve", &v.approvals[0].id], None)?;
    assert_eq!(code, 0);
    assert!(approved.ok);
    service.wait(|v| v.state.runs.is_empty()).await?;
    service
        .send(Command::Send {
            project,
            agent,
            text: "human-approval".into(),
        })
        .await?;
    let v = service.wait(|v| v.approvals.len() == 1).await?;
    let(code,denied)=service.cli(&["api"],Some(&json!({"api_version":1,"operation":{"command":"approve","id":v.approvals[0].id,"accept":true}})))?;
    assert_eq!(code, 1);
    assert_eq!(
        denied.error.context("Human checkpoint")?.code,
        "human_approval_required"
    );
    assert_eq!(service.view().await?.approvals.len(), 1);
    service
        .send(Command::Approve {
            id: v.approvals[0].id.clone(),
            accept: false,
        })
        .await?;
    service.wait(|v| v.state.runs.is_empty()).await?;
    service.stop().await?;
    Ok(())
}

#[tokio::test]
async fn reorder_api_persists_routes_and_rejects_partial_orders() -> Result<()> {
    let mut service = Service::start("").await?;
    let (project, _) = service.project().await?;
    let before = service
        .view()
        .await?
        .state
        .project(project)
        .context("Project")?
        .team
        .clone();
    let mut order = before.column_order();
    order.reverse();
    service
        .send(Command::ReorderAgents {
            project,
            agents: order.clone(),
        })
        .await?;
    let view = service.view().await?;
    let team = &view.state.project(project).context("Project")?.team;
    assert_eq!(team.column_order(), order);
    let (code, response) = service.cli(
        &["reorder", &project.to_string(), "Reviewer", "Implementador"],
        None,
    )?;
    assert_eq!(code, 0);
    assert!(response.ok);
    assert_eq!(
        team.agents[2].review_rules[0].target,
        ReviewTarget::Agent {
            agent: before.agents[1].id
        }
    );
    assert!(
        service
            .send(Command::ReorderAgents {
                project,
                agents: vec![order[0]]
            })
            .await
            .is_err()
    );
    assert_eq!(
        service
            .view()
            .await?
            .state
            .project(project)
            .context("Project")?
            .team
            .column_order(),
        order
    );
    service.stop().await?;
    Ok(())
}
