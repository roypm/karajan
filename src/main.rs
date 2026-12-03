use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use karajan::{
    automation::{self, AgentSpec, ApiError, ApiRequest, ApiResponse, ProjectSpec, TeamSpec},
    daemon,
    domain::{Id, Project, Team},
    ipc::{self, Command, Paths, Response},
    tui,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(name="krj",version,about="Karajan — TUI y automatización de agentes Codex",color=clap::ColorChoice::Never)]
struct Args {
    #[arg(long, global = true, env = "KRJ_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[arg(long, global = true, env = "KRJ_CODEX_BIN", default_value = "codex")]
    codex_bin: PathBuf,
    /// Una respuesta JSON versionada, también en caso de error. Nunca abre la TUI.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Descubre todas las operaciones sin iniciar el motor.
    Capabilities,
    /// JSON Schema: all, request, response, configuration, project o agent.
    Schema {
        #[arg(default_value = "all")]
        topic: String,
    },
    /// Ejecuta cualquier operación por JSON versionado; '-' lee stdin. Siempre responde JSON.
    Api {
        #[arg(long, default_value = "-")]
        file: PathBuf,
    },
    /// Lista proyectos, IDs y rutas sin cargar historiales.
    Projects,
    /// Cambia el orden del kanban; incluye cada agente de trabajo una vez.
    Reorder {
        project: String,
        agents: Vec<String>,
    },
    /// Lista plantillas de equipo y flujo.
    Templates,
    /// Inspecciona un proyecto por nombre, ruta o UUID.
    Project {
        project: String,
    },
    /// Marca un proyecto como usado recientemente.
    Use {
        project: String,
    },
    /// Guarda el equipo y flujo válidos de un proyecto como plantilla.
    TemplateSave {
        project: String,
        name: String,
    },
    /// Aplica una plantilla por UUID; los agentes reciben identidades nuevas.
    TemplateApply {
        project: String,
        template: Id,
    },
    /// Registra un proyecto con equipo opcional desde JSON.
    Create {
        #[arg(long, default_value = "-")]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Devuelve la configuración editable con referencias por nombre.
    Configuration {
        project: String,
    },
    /// Aplica una configuración completa; --dry-run valida sin escribir.
    Configure {
        project: String,
        #[arg(long, default_value = "-")]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Crea el equipo estándar en un proyecto sin agentes.
    Setup {
        project: String,
        #[arg(long)]
        model: Option<String>,
    },
    /// Añade o actualiza un agente con AgentSpec JSON.
    AgentSave {
        project: String,
        #[arg(long, default_value = "-")]
        file: PathBuf,
        #[arg(long,num_args=0..=1,default_missing_value="true")]
        orchestrator: Option<bool>,
    },
    AgentRemove {
        project: String,
        agent: String,
    },
    /// Envía un encargo al orquestador y devuelve run_id.
    Orchestrate {
        project: String,
        #[arg(
            long,
            conflicts_with = "message_file",
            required_unless_present = "message_file"
        )]
        message: Option<String>,
        #[arg(long, conflicts_with = "message")]
        message_file: Option<PathBuf>,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Espera una ejecución o, con --task, una tarea completa. No consume tokens.
    Wait {
        id: Id,
        #[arg(long)]
        task: bool,
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u64).range(1..=60))]
        timeout: u64,
    },
    Tasks {
        #[arg(long)]
        project: Option<String>,
    },
    Conversation {
        project: String,
        agent: String,
        #[arg(long)]
        before: Option<String>,
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=200))]
        limit: u32,
    },
    Models,
    Approvals {
        #[arg(long)]
        project: Option<String>,
    },
    Status,
    Doctor,
    Add {
        path: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    Export {
        project: Id,
        #[arg(long)]
        out: PathBuf,
    },
    Import {
        project: Id,
        file: PathBuf,
    },
    Send {
        project: Id,
        agent: Id,
        text: String,
        #[arg(long)]
        request_id: Option<String>,
    },
    Task {
        task: Id,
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
    },
    Decline {
        id: String,
    },
    Pause,
    Resume,
    Reconnect,
    Stop,
    #[command(name = "__daemon", hide = true)]
    Daemon,
}

fn failure(code: &str, message: impl Into<String>) -> anyhow::Error {
    ApiError {
        code: code.into(),
        message: message.into(),
    }
    .into()
}
fn read_text(file: &Path) -> Result<String> {
    let mut buffer = String::new();
    if file == Path::new("-") {
        anyhow::ensure!(
            !io::stdin().is_terminal(),
            "Se requiere entrada por stdin; usa --file <ruta> o una tubería"
        );
        io::stdin()
            .take(ipc::MAX_FRAME as u64 + 1)
            .read_to_string(&mut buffer)?;
    } else {
        std::fs::File::open(file)?
            .take(ipc::MAX_FRAME as u64 + 1)
            .read_to_string(&mut buffer)?;
    }
    anyhow::ensure!(
        buffer.len() <= ipc::MAX_FRAME,
        "La entrada supera el límite de tamaño"
    );
    Ok(buffer)
}
fn read_json<T: DeserializeOwned>(file: &Path) -> Result<T> {
    serde_json::from_str(&read_text(file)?).map_err(|e| failure("invalid_request", e.to_string()))
}
async fn call(paths: &Paths, command: Command) -> Result<Response> {
    ipc::request(&paths.socket, &command)
        .await
        .map_err(|e| failure("transport_error", format!("{e:#}")))
}
async fn value(paths: &Paths, command: Command) -> Result<Value> {
    let response = call(paths, command).await?;
    if !response.ok {
        return Err(failure(
            response.error_code.as_deref().unwrap_or("operation_failed"),
            response.message,
        ));
    }
    response.value.context("El motor no devolvió datos")
}
async fn resolve_project(paths: &Paths, reference: &str) -> Result<Id> {
    if let Ok(id) = reference.parse::<Id>() {
        let _ = value(paths, Command::GetProject { project: id }).await?;
        return Ok(id);
    }
    let rows = value(paths, Command::ListProjects).await?;
    let path = Path::new(reference).canonicalize().ok();
    let candidates: Vec<_> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            p["name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(reference))
                || path
                    .as_ref()
                    .is_some_and(|path| p["path"].as_str().is_some_and(|s| Path::new(s) == path))
        })
        .collect();
    match candidates.as_slice() {
        [p] => Ok(serde_json::from_value(p["id"].clone())?),
        [] => Err(failure(
            "not_found",
            format!("Proyecto desconocido: {reference}; usa krj projects --json"),
        )),
        _ => Err(failure(
            "ambiguous_project",
            "Varios proyectos coinciden; utiliza UUID o ruta",
        )),
    }
}
async fn project(paths: &Paths, reference: &str) -> Result<Project> {
    let id = resolve_project(paths, reference).await?;
    Ok(serde_json::from_value(
        value(paths, Command::GetProject { project: id }).await?,
    )?)
}
fn resolve_agent(project: &Project, reference: &str) -> Result<Id> {
    project
        .team
        .agents
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(reference) || a.id.to_string() == reference)
        .map(|a| a.id)
        .ok_or_else(|| {
            failure(
                "not_found",
                format!("Agente desconocido en {}: {reference}", project.name),
            )
        })
}
async fn ready(paths: &Paths, catalog: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = value(paths, Command::EngineStatus).await?;
        if status["connected"] == true && (!catalog || status["catalog_ready"] == true) {
            return Ok(());
        }
        if (status["connected"] != true && status["connecting"] != true)
            || Instant::now() >= deadline
        {
            return Err(failure(
                "codex_not_ready",
                status["codex_status"]
                    .as_str()
                    .unwrap_or("Codex no está conectado"),
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
async fn wait(paths: &Paths, id: Id, task: bool, seconds: u64) -> Result<ApiResponse> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let data = value(
            paths,
            if task {
                Command::GetTask { task: id }
            } else {
                Command::GetRun { run: id }
            },
        )
        .await?;
        match data["status"].as_str() {
            Some("completed") => return Ok(ApiResponse::success(data)),
            Some("waiting_approval") => {
                let mut result = ApiResponse::error(
                    "approval_required",
                    "Consulta approvals y decide la solicitud antes de continuar",
                );
                result.data = Some(data);
                return Ok(result);
            }
            Some("failed" | "interrupted" | "blocked" | "cancelled") => {
                let mut result = ApiResponse::error(
                    "execution_stopped",
                    format!("Estado final: {}", data["status"]),
                );
                result.data = Some(data);
                return Ok(result);
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            let mut result = ApiResponse::error(
                "wait_timeout",
                "Sigue pendiente; conserva el identificador y consulta otra vez",
            );
            result.data = Some(data);
            return Ok(result);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
async fn execute(args: &Args) -> Result<Option<ApiResponse>> {
    if let Some(Action::Capabilities) = &args.command {
        return Ok(Some(ApiResponse::success(automation::capabilities())));
    }
    if let Some(Action::Schema { topic }) = &args.command {
        let mut schemas = automation::schemas();
        let data = if topic == "all" {
            schemas
        } else {
            schemas.get_mut(topic).map(Value::take).ok_or_else(|| {
                failure(
                    "invalid_schema",
                    "Elige all, request, response, configuration, project o agent",
                )
            })?
        };
        return Ok(Some(ApiResponse::success(data)));
    }
    let api = if let Some(Action::Api { file }) = &args.command {
        let r: ApiRequest = read_json(file)?;
        r.validate()
            .map_err(|e| failure("unsupported_api_version", e.to_string()))?;
        Some(r)
    } else {
        None
    };
    let data = args
        .data_dir
        .clone()
        .or_else(|| {
            directories::ProjectDirs::from("io", "karajan", "karajan")
                .map(|d| d.data_local_dir().to_owned())
        })
        .context("No se pudo determinar el directorio de datos; usa --data-dir")?;
    let data = if data.is_absolute() {
        data
    } else {
        std::env::current_dir()?.join(data)
    };
    let binary = if args.codex_bin.components().count() > 1 {
        std::fs::canonicalize(&args.codex_bin)?
    } else {
        args.codex_bin.clone()
    };
    let paths = Paths::new(data, binary);
    if matches!(args.command, Some(Action::Daemon)) {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "karajan=info".into()),
            )
            .with_ansi(false)
            .init();
        daemon::serve(paths).await?;
        return Ok(None);
    }
    if args.command.is_none() && args.json {
        return Err(failure(
            "command_required",
            "Usa krj capabilities, krj api o un comando explícito con --json",
        ));
    }
    if (matches!(args.command, Some(Action::Stop))
        || api
            .as_ref()
            .is_some_and(|request| matches!(request.operation, Command::Stop)))
        && !paths.socket.exists()
    {
        return Ok(Some(ApiResponse::success(
            json!({"message":"El motor ya está detenido"}),
        )));
    }
    ipc::ensure_daemon(&paths).await?;
    let Some(action) = &args.command else {
        tui::run(paths).await?;
        return Ok(None);
    };
    if let Some(api) = api {
        let operation = match api.operation {
            Command::Approve { id, accept } => Command::ApproveAutomated { id, accept },
            operation => operation,
        };
        return Ok(Some(ApiResponse::from_response(
            call(&paths, operation).await?,
        )));
    }
    if let Action::Wait { id, task, timeout } = action {
        return Ok(Some(wait(&paths, *id, *task, *timeout).await?));
    }
    let command = match action {
        Action::Reorder {
            project: reference,
            agents,
        } => {
            let p = project(&paths, reference).await?;
            Command::ReorderAgents {
                project: p.id,
                agents: agents
                    .iter()
                    .map(|name| resolve_agent(&p, name))
                    .collect::<Result<Vec<_>>>()?,
            }
        }
        Action::Projects => Command::ListProjects,
        Action::Templates => Command::ListTemplates,
        Action::TemplateSave { project, name } => Command::SaveTemplate {
            project: resolve_project(&paths, project).await?,
            name: name.clone(),
        },
        Action::TemplateApply { project, template } => Command::ApplyTemplate {
            project: resolve_project(&paths, project).await?,
            template: *template,
        },
        Action::Project { project: reference } => Command::GetProject {
            project: resolve_project(&paths, reference).await?,
        },
        Action::Use { project: reference } => Command::SelectProject {
            project: resolve_project(&paths, reference).await?,
        },
        Action::Create { file, dry_run } => Command::Provision {
            specification: read_json::<ProjectSpec>(file)?,
            dry_run: *dry_run,
        },
        Action::Configuration { project: reference } => Command::GetConfiguration {
            project: resolve_project(&paths, reference).await?,
        },
        Action::Configure {
            project: reference,
            file,
            dry_run,
        } => Command::Configure {
            project: resolve_project(&paths, reference).await?,
            specification: read_json::<TeamSpec>(file)?,
            dry_run: *dry_run,
        },
        Action::Setup {
            project: reference,
            model,
        } => Command::SetupStandard {
            project: resolve_project(&paths, reference).await?,
            model: model.clone(),
        },
        Action::AgentSave {
            project: reference,
            file,
            orchestrator,
        } => Command::UpsertAgent {
            project: resolve_project(&paths, reference).await?,
            specification: read_json::<AgentSpec>(file)?,
            orchestrator: *orchestrator,
        },
        Action::AgentRemove {
            project: reference,
            agent,
        } => {
            let p = project(&paths, reference).await?;
            Command::RemoveAgent {
                project: p.id,
                agent: resolve_agent(&p, agent)?,
            }
        }
        Action::Orchestrate {
            project: reference,
            message,
            message_file,
            request_id,
        } => {
            let p = project(&paths, reference).await?;
            let agent = p
                .team
                .orchestrator
                .context("El proyecto todavía no tiene orquestador; usa configure o setup")?;
            let text = match message_file {
                Some(path) => read_text(path)?,
                None => message.clone().context("Falta el mensaje")?,
            };
            Command::SendReliable {
                project: p.id,
                agent,
                text,
                key: request_id
                    .clone()
                    .unwrap_or_else(|| Id::new_v4().to_string()),
            }
        }
        Action::Tasks { project } => Command::ListTasks {
            project: match project {
                Some(p) => Some(resolve_project(&paths, p).await?),
                None => None,
            },
            status: None,
        },
        Action::Conversation {
            project: reference,
            agent,
            before,
            limit,
        } => {
            let p = project(&paths, reference).await?;
            Command::Conversation {
                project: p.id,
                agent: resolve_agent(&p, agent)?,
                before: before.clone(),
                limit: *limit,
            }
        }
        Action::Models => {
            ready(&paths, true).await?;
            Command::ListModels
        }
        Action::Approvals { project } => Command::ListApprovals {
            project: match project {
                Some(p) => Some(resolve_project(&paths, p).await?),
                None => None,
            },
        },
        Action::Status => Command::Snapshot {
            project: None,
            agent: None,
        },
        Action::Doctor => Command::EngineStatus,
        Action::Add { path, name } => Command::AddProject {
            path: path.clone(),
            name: name.clone(),
        },
        Action::Export { project, .. } => Command::GetProject { project: *project },
        Action::Import { project, file } => Command::SetTeam {
            project: *project,
            team: read_json::<Team>(file)?,
        },
        Action::Send {
            project,
            agent,
            text,
            request_id,
        } => {
            if request_id.is_none() {
                ready(&paths, false).await?;
            }
            match request_id {
                Some(key) => Command::SendReliable {
                    project: *project,
                    agent: *agent,
                    text: text.clone(),
                    key: key.clone(),
                },
                None => Command::Send {
                    project: *project,
                    agent: *agent,
                    text: text.clone(),
                },
            }
        }
        Action::Task { task } => Command::GetTask { task: *task },
        Action::Retry { task } => Command::Retry { task: *task },
        Action::Cancel { task } => Command::Cancel { task: *task },
        Action::Interrupt { project, agent } => Command::Interrupt {
            project: *project,
            agent: *agent,
        },
        Action::Approve { id } => Command::ApproveAutomated {
            id: id.clone(),
            accept: true,
        },
        Action::Decline { id } => Command::ApproveAutomated {
            id: id.clone(),
            accept: false,
        },
        Action::Pause => Command::Pause { paused: true },
        Action::Resume => Command::Pause { paused: false },
        Action::Reconnect => Command::Reconnect,
        Action::Stop => Command::Stop,
        Action::Wait { .. }
        | Action::Capabilities
        | Action::Schema { .. }
        | Action::Api { .. }
        | Action::Daemon => unreachable!(),
    };
    let reliable = matches!(&command, Command::SendReliable { .. });
    let mut response = call(&paths, command.clone()).await?;
    if reliable && !response.ok && response.error_code.as_deref() == Some("codex_not_ready") {
        ready(&paths, false).await?;
        response = call(&paths, command).await?;
    }
    if let Action::Export { out, .. } = action {
        let result = ApiResponse::from_response(response);
        if !result.ok {
            return Ok(Some(result));
        }
        let team = &result.data.as_ref().context("No data")?["team"];
        std::fs::write(out, serde_json::to_string_pretty(team)? + "\n")?;
        return Ok(Some(ApiResponse::success(json!({"file":out,"team":team}))));
    }
    Ok(Some(ApiResponse::from_response(response)))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let machine = std::env::args_os().any(|a| a == "--json" || a == "api");
            if machine && error.exit_code() != 0 {
                println!(
                    "{}",
                    serde_json::to_string(&ApiResponse::error(
                        "invalid_arguments",
                        error.to_string()
                    ))
                    .unwrap_or_default()
                );
                return ExitCode::from(2);
            }
            error.exit();
        }
    };
    let machine = args.json
        || matches!(
            args.command,
            Some(Action::Api { .. } | Action::Capabilities | Action::Schema { .. })
        );
    match execute(&args).await {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(response)) => {
            let code = if response.ok {
                0
            } else if response
                .error
                .as_ref()
                .is_some_and(|e| e.code == "approval_required")
            {
                4
            } else if response
                .error
                .as_ref()
                .is_some_and(|e| e.code == "wait_timeout")
            {
                3
            } else {
                1
            };
            if machine {
                println!("{}", serde_json::to_string(&response).unwrap_or_default());
            } else if response.ok {
                if let Some(data) = response.data {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&data).unwrap_or_default()
                    );
                }
            } else {
                eprintln!(
                    "{}",
                    response
                        .error
                        .as_ref()
                        .map(|e| e.message.as_str())
                        .unwrap_or("Error")
                );
            }
            ExitCode::from(code)
        }
        Err(error) => {
            if machine {
                let response = if let Some(e) = error.downcast_ref::<ApiError>() {
                    ApiResponse::error(&e.code, &e.message)
                } else {
                    ApiResponse::error("client_error", format!("{error:#}"))
                };
                println!("{}", serde_json::to_string(&response).unwrap_or_default());
            } else {
                eprintln!("Error: {error:#}");
            }
            ExitCode::from(1)
        }
    }
}
