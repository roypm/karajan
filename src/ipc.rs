use crate::automation::{AgentSpec, ProjectSpec, TeamSpec};
use crate::domain::{Agent, Id, Team, View};
use anyhow::{Context, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{sleep, timeout},
};

pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Bump when the serialized `Command` contract changes.
pub const PROTOCOL_VERSION: u32 = 2;

#[derive(Debug, Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub socket: PathBuf,
    pub codex: PathBuf,
}

impl Paths {
    pub fn new(data: PathBuf, codex: PathBuf) -> Self {
        Self {
            socket: data.join("runtime/krj.sock"),
            data,
            codex,
        }
    }
    pub fn prepare(&self) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.data.join("runtime"))?;
        anyhow::ensure!(
            self.socket.as_os_str().len() < 104,
            "La ruta de datos es demasiado larga para el socket local; usa --data-dir con una ruta más corta"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// List projects without loading conversations or all task payloads.
    ListProjects,
    ListTemplates,
    /// Order every non-principal agent once; preserve reviewer destinations.
    ReorderAgents {
        project: Id,
        agents: Vec<Id>,
    },
    SaveTemplate {
        project: Id,
        name: String,
    },
    ApplyTemplate {
        project: Id,
        template: Id,
    },
    /// Record that the user or an automation selected this project.
    SelectProject {
        project: Id,
    },
    /// Read one project's complete configuration.
    GetProject {
        project: Id,
    },
    GetConfiguration {
        project: Id,
    },
    /// Register a project with an optional complete orchestration, atomically.
    Provision {
        specification: ProjectSpec,
        dry_run: bool,
    },
    /// Configure agents and routes by name. Validate without writing with dry_run.
    Configure {
        project: Id,
        specification: TeamSpec,
        dry_run: bool,
    },
    SetupStandard {
        project: Id,
        model: Option<String>,
    },
    UpsertAgent {
        project: Id,
        specification: AgentSpec,
        orchestrator: Option<bool>,
    },
    RemoveAgent {
        project: Id,
        agent: Id,
    },
    ListTasks {
        project: Option<Id>,
        status: Option<crate::domain::TaskStatus>,
    },
    GetTask {
        task: Id,
    },
    Conversation {
        project: Id,
        agent: Id,
        before: Option<String>,
        limit: u32,
    },
    GetRun {
        run: Id,
    },
    ListModels,
    ListApprovals {
        project: Option<Id>,
    },
    EngineStatus,
    /// Retry this command with the same key without starting a second turn.
    SendReliable {
        project: Id,
        agent: Id,
        text: String,
        key: String,
    },
    Snapshot {
        project: Option<Id>,
        agent: Option<Id>,
    },
    AddProject {
        path: PathBuf,
        name: Option<String>,
    },
    SetTeam {
        project: Id,
        team: Team,
    },
    SaveAgent {
        project: Id,
        agent: Agent,
        orchestrator: bool,
    },
    Send {
        project: Id,
        agent: Id,
        text: String,
    },
    Retry {
        task: Id,
    },
    Cancel {
        task: Id,
    },
    Interrupt {
        project: Id,
        agent: Id,
    },
    Approve {
        id: String,
        accept: bool,
    },
    /// Programmatic approval; never impersonates a mandatory human checkpoint.
    ApproveAutomated {
        id: String,
        accept: bool,
    },
    Pause {
        paused: bool,
    },
    Reconnect,
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub message: String,
    pub view: Option<View>,
    pub value: Option<Value>,
    #[serde(default)]
    pub error_code: Option<String>,
}

impl Response {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            view: None,
            value: None,
            error_code: None,
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            view: None,
            value: None,
            error_code: Some("operation_failed".into()),
        }
    }
    pub fn value(value: Value) -> Self {
        let mut response = Self::ok("");
        response.value = Some(value);
        response
    }
    pub fn checked(self) -> Result<Self> {
        if self.ok {
            Ok(self)
        } else {
            bail!("{}", self.message)
        }
    }
}

pub async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<String>> {
    let mut line = String::new();
    let count = reader
        .take((MAX_FRAME + 1) as u64)
        .read_line(&mut line)
        .await?;
    if count == 0 {
        return Ok(None);
    }
    anyhow::ensure!(
        count <= MAX_FRAME && line.ends_with('\n'),
        "Mensaje demasiado largo o incompleto"
    );
    Ok(Some(line))
}

pub async fn request(socket: &Path, command: &Command) -> Result<Response> {
    timeout(Duration::from_secs(8), async {
        let mut connection = UnixStream::connect(socket)
            .await
            .context("No se pudo conectar al motor de Karajan")?;
        let mut bytes = serde_json::to_vec(command)?;
        anyhow::ensure!(bytes.len() < MAX_FRAME, "Solicitud demasiado larga");
        bytes.push(b'\n');
        connection.write_all(&bytes).await?;
        let line = read_line(&mut BufReader::new(connection))
            .await?
            .context("El motor cerró la conexión")?;
        Ok(serde_json::from_str(&line)?)
    })
    .await
    .context("El motor de Karajan no respondió a tiempo")?
}

pub async fn ensure_daemon(paths: &Paths) -> Result<()> {
    use std::os::unix::process::CommandExt;
    paths.prepare()?;
    if UnixStream::connect(&paths.socket).await.is_ok() {
        let response = request(&paths.socket, &Command::EngineStatus)
            .await
            .context("No se pudo comprobar la versión del motor de Karajan")?;
        anyhow::ensure!(
            response.ok,
            "El motor de Karajan no admite la consulta de versión; detenlo y vuelve a ejecutar krj"
        );
        let status = response.value.context("El motor no devolvió su estado")?;
        if status["ipc_protocol_version"].as_u64() == Some(u64::from(PROTOCOL_VERSION)) {
            return Ok(());
        }

        let active_runs = status["active_runs"]
            .as_array()
            .context("El motor antiguo no informa de sus tareas activas; detenlo manualmente")?;
        let approvals = status["approvals"]
            .as_u64()
            .context("El motor antiguo no informa de sus aprobaciones; detenlo manualmente")?;
        anyhow::ensure!(
            active_runs.is_empty() && approvals == 0,
            "El motor usa otro protocolo y tiene trabajo activo o aprobaciones pendientes. Espera a que termine y vuelve a ejecutar krj"
        );

        let _ = request(&paths.socket, &Command::Stop).await;
        for _ in 0..60 {
            if UnixStream::connect(&paths.socket).await.is_err() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::ensure!(
            UnixStream::connect(&paths.socket).await.is_err(),
            "El motor antiguo no se detuvo; ejecuta krj stop y vuelve a intentarlo"
        );
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.data.join("daemon.log"))?;
    let child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--data-dir".as_ref(),
            paths.data.as_os_str(),
            "--codex-bin".as_ref(),
            paths.codex.as_os_str(),
            "__daemon".as_ref(),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
    // Reap the detached process if this UI stays open until the service stops.
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    for _ in 0..60 {
        if UnixStream::connect(&paths.socket).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    bail!(
        "No se inició el motor; consulta {}",
        paths.data.join("daemon.log").display()
    )
}
