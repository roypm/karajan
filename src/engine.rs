use crate::{
    codex::{self, Client},
    domain::*,
    git,
    ipc::{Command, Paths, Response},
    store::Store,
};

const MAX_RUNS: usize = 4;

fn require(condition: bool, code: &str, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(crate::automation::ApiError {
            code: code.into(),
            message: message.into(),
        }
        .into())
    }
}
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time,
};

pub struct Request {
    pub command: Command,
    pub reply: oneshot::Sender<Response>,
}

#[derive(Clone)]
struct Job {
    run: Run,
    agent: Agent,
    project_path: PathBuf,
    orchestrator: bool,
    task: Option<Task>,
    input: String,
    session: Option<Session>,
}

enum Effect {
    Connected {
        generation: u64,
        result: Result<Client, String>,
        version: String,
    },
    Catalog {
        generation: u64,
        models: Vec<Model>,
        quotas: Vec<Quota>,
        warning: Option<String>,
    },
    Quotas {
        generation: u64,
        quotas: Vec<Quota>,
    },
    Ready {
        job: Box<Job>,
        thread: String,
        cwd: PathBuf,
        base: Option<String>,
        new_session: bool,
        effective_model: Option<String>,
        effective_sandbox: Option<Value>,
    },
    TurnAck {
        run: Id,
        result: Result<String, String>,
    },
    Failed {
        run: Id,
        error: String,
    },
    Notice {
        run: Id,
        message: String,
    },
}

struct PendingApproval {
    view: Approval,
    rpc_id: Value,
    thread: String,
}

pub struct Engine {
    paths: Paths,
    state: State,
    store: Store,
    codex: Option<Client>,
    codex_events: mpsc::Receiver<(u64, codex::Event)>,
    codex_sender: mpsc::Sender<(u64, codex::Event)>,
    effects: mpsc::Receiver<Effect>,
    sender: mpsc::Sender<Effect>,
    models: Vec<Model>,
    quotas: Vec<Quota>,
    status: String,
    version: String,
    pending: Vec<PendingApproval>,
    streaming: HashMap<String, Message>,
    output: HashMap<Id, String>,
    generation: u64,
    connecting: bool,
    catalog_ready: bool,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(client) = &self.codex {
            client.shutdown();
        }
    }
}

impl Engine {
    pub fn open(paths: Paths) -> Result<Self> {
        let mut store = Store::open(&paths.data.join("karajan.db"))?;
        let mut state = store.load()?;
        let recovered:Vec<_>=state.runs.iter().cloned().map(|run|RunReport{run,status:RunStatus::Interrupted,finished_at:Some(now()),error:Some("El motor se reinició durante la ejecución; inspecciona el trabajo antes de reintentar".into()),output:None}).collect();
        state.recover();
        store.save_runs(&state, &recovered)?;
        let (sender, effects) = mpsc::channel(256);
        let (codex_sender, codex_events) = mpsc::channel(1024);
        Ok(Self {
            paths,
            state,
            store,
            codex: None,
            codex_events,
            codex_sender,
            effects,
            sender,
            models: vec![],
            quotas: vec![],
            status: "Conectando con Codex…".into(),
            version: String::new(),
            pending: vec![],
            streaming: HashMap::new(),
            output: HashMap::new(),
            generation: 0,
            connecting: false,
            catalog_ready: false,
        })
    }

    fn connect(&mut self) {
        let binary = self.paths.codex.clone();
        let events = self.codex_sender.clone();
        let sender = self.sender.clone();
        self.status = "Conectando con Codex…".into();
        self.generation += 1;
        self.connecting = true;
        self.catalog_ready = false;
        let generation = self.generation;
        tokio::spawn(async move {
            let (raw_sender, mut raw_receiver) = mpsc::channel(1024);
            tokio::spawn(async move {
                while let Some(event) = raw_receiver.recv().await {
                    if events.send((generation, event)).await.is_err() {
                        break;
                    }
                }
            });
            let version = match time::timeout(
                Duration::from_secs(5),
                tokio::process::Command::new(&binary)
                    .arg("--version")
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            {
                Ok(Ok(output)) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
                _ => "Versión no disponible".into(),
            };
            let result = Client::spawn(&binary, raw_sender)
                .await
                .map_err(|e| format!("{e:#}"));
            let client = result.as_ref().ok().cloned();
            if sender
                .send(Effect::Connected {
                    generation,
                    result,
                    version,
                })
                .await
                .is_err()
            {
                if let Some(c) = client {
                    c.shutdown();
                }
                return;
            }
            if let Some(client) = client {
                let mut models = vec![];
                let mut warning = None;
                let mut cursor: Option<String> = None;
                loop {
                    match client
                        .call("model/list", json!({"limit":100,"cursor":cursor}))
                        .await
                    {
                        Ok(v) => {
                            if let Some(rows) = v["data"].as_array() {
                                models.extend(rows.iter().filter_map(|m| {
                                    Some(Model {
                                        id: m["model"].as_str()?.into(),
                                        label: m["displayName"]
                                            .as_str()
                                            .unwrap_or(m["model"].as_str()?)
                                            .into(),
                                        is_default: m["isDefault"].as_bool().unwrap_or(false),
                                        default_reasoning_effort: m["defaultReasoningEffort"]
                                            .as_str()
                                            .map(str::to_owned),
                                        supported_reasoning_efforts: m["supportedReasoningEfforts"]
                                            .as_array()
                                            .into_iter()
                                            .flatten()
                                            .filter_map(|effort| {
                                                let value =
                                                    effort["reasoningEffort"].as_str()?.to_owned();
                                                let label = effort["description"]
                                                    .as_str()
                                                    .unwrap_or(&value)
                                                    .to_owned();
                                                Some(ReasoningEffort { value, label })
                                            })
                                            .collect(),
                                    })
                                }));
                            }
                            cursor = v["nextCursor"].as_str().map(str::to_owned);
                            if cursor.is_none() {
                                break;
                            }
                        }
                        Err(e) => {
                            warning = Some(format!("Catálogo no disponible: {e}"));
                            break;
                        }
                    }
                }
                let quotas = client
                    .call("account/rateLimits/read", json!({}))
                    .await
                    .map(|v| parse_quotas(&v))
                    .unwrap_or_default();
                let _ = sender
                    .send(Effect::Catalog {
                        generation,
                        models,
                        quotas,
                        warning,
                    })
                    .await;
            }
        });
    }

    pub async fn run(mut self, mut requests: mpsc::Receiver<Request>) -> Result<()> {
        self.connect();
        let mut maintenance = time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                Some(request) = requests.recv() => {
                    let stop = matches!(request.command, Command::Stop);
                    let response = match self.command(request.command) { Ok(r) => r, Err(e) => { self.state=self.store.load()?; let mut response=Response::error(format!("{e:#}"));if e.downcast_ref::<Invalid>().is_some(){response.error_code=Some("validation_failed".into());}else if let Some(error)=e.downcast_ref::<crate::automation::ApiError>(){response.error_code=Some(error.code.clone());}response } };
                    let success = response.ok;
                    let _ = request.reply.send(response);
                    if stop && success { break; }
                }
                Some(effect) = self.effects.recv() => { self.effect(effect)?; }
                Some((generation,event)) = self.codex_events.recv() => { if generation==self.generation{self.event(event)?;} }
                _ = maintenance.tick() => {
                    if let Some(client) = self.codex.clone().filter(Client::alive) {
                        let sender = self.sender.clone();
                        let generation=self.generation;
                        tokio::spawn(async move {
                            if let Ok(value) = client.call("account/rateLimits/read", json!({})).await {
                                let _ = sender.send(Effect::Quotas { generation, quotas:parse_quotas(&value) }).await;
                            }
                        });
                    }
                }
                else => break,
            }
            self.schedule()?;
        }
        let stopped: Vec<_> = self
            .state
            .runs
            .iter()
            .cloned()
            .map(|run| RunReport {
                run,
                status: RunStatus::Interrupted,
                finished_at: Some(now()),
                error: Some("Motor detenido; inspecciona el trabajo antes de reintentar".into()),
                output: None,
            })
            .collect();
        for (_, mut message) in self.streaming.drain() {
            message.role = "agente (interrumpido)".into();
            self.store.message(&message)?;
        }
        self.state.recover();
        self.store.save_runs(&self.state, &stopped)?;
        if let Some(client) = &self.codex {
            client.shutdown();
        }
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        self.store.save(&self.state)
    }

    fn project(&self, id: Id) -> Result<&Project> {
        self.state.project(id).ok_or_else(|| {
            crate::automation::ApiError {
                code: "not_found".into(),
                message: "Proyecto desconocido".into(),
            }
            .into()
        })
    }

    fn command(&mut self, command: Command) -> Result<Response> {
        match command {
            Command::ReorderAgents { project, agents } => {
                self.ensure_config_idle(project)?;
                let mut team = self.project(project)?.team.clone();
                team.rebuild_flow(&agents)?;
                team.validate()?;
                self.command(Command::SetTeam { project, team })
            },
            Command::ListProjects=>{
                let mut projects=self.state.projects.iter().collect::<Vec<_>>();
                projects.sort_by(|a,b| b.recent_order().cmp(&a.recent_order()).then_with(|| a.name.cmp(&b.name)));
                Ok(Response::value(json!(projects.into_iter().map(|p|json!({"id":p.id,"name":p.name,"path":p.path,"configured":p.team.validate().is_ok(),"agents":p.team.agents.len(),"last_used_at":p.last_used_at})).collect::<Vec<_>>())))
            },
            Command::ListTemplates=>{
                let mut templates=self.state.templates.iter().collect::<Vec<_>>();
                templates.sort_by_key(|template| template.name.to_lowercase());
                Ok(Response::value(json!(templates.into_iter().map(|t|json!({"id":t.id,"name":t.name,"created_at":t.created_at,"team":t.team})).collect::<Vec<_>>())))
            },
            Command::SaveTemplate{project,name}=>{
                let name=name.trim().to_owned();
                anyhow::ensure!(!name.is_empty()&&name.len()<=120,"El nombre de la plantilla debe tener entre 1 y 120 caracteres");
                anyhow::ensure!(!self.state.templates.iter().any(|t|t.name.eq_ignore_ascii_case(&name)),"Ya existe una plantilla con ese nombre");
                let team=self.project(project)?.team.clone();
                team.validate()?;
                self.state.templates.push(TeamTemplate{id:Id::new_v4(),name:name.clone(),team,created_at:now()});
                self.save()?;
                Ok(Response::value(json!({"name":name,"message":"Plantilla guardada"})))
            },
            Command::ApplyTemplate{project,template}=>{
                self.ensure_config_idle(project)?;
                let mut team=self.state.templates.iter().find(|t|t.id==template).context("Plantilla desconocida")?.team.clone();
                team.validate()?;
                let replacements:HashMap<_,_>=team.agents.iter().map(|a|(a.id,Id::new_v4())).collect();
                for agent in &mut team.agents{agent.id=replacements[&agent.id]; for rule in &mut agent.review_rules { if let ReviewTarget::Agent { agent } = &mut rule.target { *agent = replacements[agent]; } }}
                team.orchestrator=team.orchestrator.map(|id|replacements[&id]);
                for stage in &mut team.workflow.stages{stage.agent=replacements[&stage.agent];}
                self.command(Command::SetTeam{project,team})?;
                Ok(Response::ok("Plantilla aplicada con identidades nuevas para sus agentes"))
            },
            Command::SelectProject{project}=>{
                let p=self.state.projects.iter_mut().find(|p|p.id==project).context("Proyecto desconocido")?;
                p.last_used_at=now_millis();
                self.save()?;
                Ok(Response::ok("Proyecto seleccionado"))
            },
            Command::GetProject{project}=>Ok(Response::value(serde_json::to_value(self.project(project)?)?)),
            Command::GetConfiguration{project}=>Ok(Response::value(serde_json::to_value(crate::automation::TeamSpec::from_team(&self.project(project)?.team))?)),
            Command::EngineStatus=>Ok(Response::value(json!({"karajan_version":env!("CARGO_PKG_VERSION"),"ipc_protocol_version":crate::ipc::PROTOCOL_VERSION,"codex_version":self.version,"codex_status":self.status,"connected":self.codex.as_ref().is_some_and(Client::alive),"connecting":self.connecting,"catalog_ready":self.catalog_ready,"paused":self.state.paused,"active_runs":self.state.runs,"quotas":self.quotas,"approvals":self.pending.len(),"max_concurrent_runs":MAX_RUNS}))),
            Command::ListModels=>{
                if !self.catalog_ready{return Err(crate::automation::ApiError{code:"catalog_not_ready".into(),message:"El catálogo todavía se está cargando; consulta doctor".into()}.into());}
                Ok(Response::value(serde_json::to_value(&self.models)?))
            }
            Command::ListApprovals{project}=>Ok(Response::value(json!(self.pending.iter().filter(|p|project.is_none_or(|id|p.view.project==id)).map(|p|&p.view).collect::<Vec<_>>()))),
            Command::ListTasks{project,status}=>Ok(Response::value(json!(self.state.tasks.iter().filter(|t|project.is_none_or(|id|t.project==id)&&status.is_none_or(|s|t.status==s)).map(|t|json!({"id":t.id,"number":t.number,"project":t.project,"title":t.brief.title,"status":t.status,"stage":t.stage,"agent":t.agent(),"deliveries":t.deliveries.len(),"error":t.error})).collect::<Vec<_>>()))),
            Command::GetTask{task}=>Ok(Response::value(serde_json::to_value(self.state.tasks.iter().find(|t|t.id==task).context("Tarea desconocida")?)?)),
            Command::GetRun{run}=>{
                let report=if let Some(active)=self.state.runs.iter().find(|r|r.id==run){
                    RunReport{run:active.clone(),status:if self.pending.iter().any(|p|p.view.agent==active.agent){RunStatus::WaitingApproval}else if active.turn.is_some(){RunStatus::Running}else{RunStatus::Starting},finished_at:None,error:None,output:None}
                }else{self.store.run_result(run)?.context("Ejecución desconocida")?};
                let mut value=serde_json::to_value(report)?;
                value["tasks"]=json!(self.state.tasks.iter().filter(|t|t.origin_run==Some(run)).map(|t|json!({"id":t.id,"number":t.number,"title":t.brief.title,"status":t.status,"stage":t.stage})).collect::<Vec<_>>());
                Ok(Response::value(value))
            }
            Command::Conversation{project,agent,before,limit}=>{
                anyhow::ensure!(self.project(project)?.team.agents.iter().any(|a|a.id==agent),"El agente no pertenece al proyecto");
                let(messages,next_cursor)=self.store.conversation(agent,before.as_deref(),limit)?;
                let live:Vec<_>=if before.is_none(){self.streaming.values().filter(|m|m.agent==agent).collect()}else{vec![]};
                Ok(Response::value(json!({"messages":messages,"next_cursor":next_cursor,"live":live,"busy":self.state.busy(project,agent)})))
            }
            Command::Provision{specification,dry_run}=>{
                let path=specification.path.canonicalize().context("El directorio no existe")?;
                anyhow::ensure!(path.is_dir(),"El proyecto debe ser un directorio");
                anyhow::ensure!(!self.state.projects.iter().any(|p|p.path==path),"El proyecto ya existe; usa configure para cambiarlo");
                let team=specification.team.map(|s|s.resolve(&Team::default())).transpose()?.unwrap_or_default();
                let name=specification.name.unwrap_or_else(||path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                anyhow::ensure!(!name.trim().is_empty(),"El proyecto necesita un nombre");
                let project=Project{id:Id::new_v4(),name,path,team,created_at:now(),last_used_at:0};
                let value=json!({"project":project,"dry_run":dry_run});
                if !dry_run{self.state.projects.push(project);self.save()?;}
                Ok(Response::value(value))
            }
            Command::Configure{project,specification,dry_run}=>{
                let team=specification.resolve(&self.project(project)?.team)?;
                if !dry_run{self.ensure_config_idle(project)?;self.state.projects.iter_mut().find(|p|p.id==project).context("Proyecto desconocido")?.team=team.clone();self.save()?;}
                Ok(Response::value(json!({"project":project,"team":team,"dry_run":dry_run})))
            }
            Command::SetupStandard{project,model}=>{
                anyhow::ensure!(self.project(project)?.team.agents.is_empty(),"El proyecto ya tiene agentes; configura el equipo existente");
                self.command(Command::SetTeam{project,team:Team::standard(model)})?;
                self.command(Command::GetProject{project})
            }
            Command::UpsertAgent{project,specification,orchestrator}=>{
                let agent=specification.resolve(&self.project(project)?.team)?;let id=agent.id;
                let orchestrator=orchestrator.unwrap_or(agent.kind == AgentKind::Principal);
                self.command(Command::SaveAgent{project,agent,orchestrator})?;
                Ok(Response::value(json!({"project":project,"agent":id})))
            }
            Command::RemoveAgent{project,agent}=>{
                self.ensure_config_idle(project)?;
                let p=self.state.projects.iter_mut().find(|p|p.id==project).context("Proyecto desconocido")?;
                anyhow::ensure!(!p.team.workflow.stages.iter().any(|s|s.agent==agent),"El agente todavía participa en el flujo; reconfigura las etapas primero");
                anyhow::ensure!(p.team.agents.iter().any(|a|a.id==agent),"Agente desconocido");
                p.team.agents.retain(|a|a.id!=agent);if p.team.orchestrator==Some(agent){p.team.orchestrator=None;}
                self.save()?;Ok(Response::ok("Agente eliminado de la configuración; se conserva su historial"))
            }
            Command::SendReliable{project,agent,text,key}=>self.send_message(project,agent,text,Some(key)),
            Command::Snapshot { project: _, agent } => {
                let mut messages = agent
                    .map(|id| self.store.messages(id))
                    .transpose()?
                    .unwrap_or_default();
                if let Some(agent) = agent {
                    let mut live: Vec<_> = self
                        .streaming
                        .values()
                        .filter(|m| m.agent == agent)
                        .cloned()
                        .collect();
                    live.sort_by_key(|m| m.at);
                    messages.extend(live);
                }
                // Bound the UI payload, retaining the complete transcript in SQLite.
                let mut remaining = 512_000;
                for message in messages.iter_mut().rev() {
                    if message.text.len() > remaining {
                        let mut start = message.text.len().saturating_sub(remaining);
                        while !message.text.is_char_boundary(start) {
                            start += 1;
                        }
                        message.text = format!(
                            "[…historial anterior guardado…]\n{}",
                            &message.text[start..]
                        );
                    }
                    remaining = remaining.saturating_sub(message.text.len());
                }
                messages.retain(|m| !m.text.is_empty());
                let view = View {
                    state: self.state.clone(),
                    models: self.models.clone(),
                    quotas: self.quotas.clone(),
                    approvals: self.pending.iter().map(|p| p.view.clone()).collect(),
                    messages,
                    codex_status: self.status.clone(),
                    codex_version: self.version.clone(),
                };
                let mut response = Response::ok("");
                response.view = Some(view);
                Ok(response)
            }
            Command::AddProject { path, name } => {
                let path = path.canonicalize().context("El directorio no existe")?;
                anyhow::ensure!(path.is_dir(), "El proyecto debe ser un directorio");
                if let Some(project) = self.state.projects.iter().find(|p| p.path == path) {
                    let mut response = Response::ok("El proyecto ya estaba registrado");
                    response.value = Some(json!(project.id));
                    return Ok(response);
                }
                let name = name.unwrap_or_else(|| {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
                anyhow::ensure!(!name.trim().is_empty(), "El proyecto necesita un nombre");
                let id = Id::new_v4();
                self.state.projects.push(Project {
                    id,
                    name,
                    path,
                    team: Team::default(),
                    created_at: now(),
                    last_used_at: 0,
                });
                self.save()?;
                let mut response = Response::ok("Proyecto añadido; configura su equipo y flujo");
                response.value = Some(json!(id));
                Ok(response)
            }
            Command::SetTeam { project, mut team } => {
                team.validate()?;
                self.ensure_config_idle(project)?;
                // Importing another project's team creates independent identities.
                let mut replacements = HashMap::new();
                for agent in &mut team.agents {
                    let owned=self.project(project)?.team.agents.iter().any(|a|a.id==agent.id);
                    if !owned&&(self.store.has_history(agent.id)?||self
                        .state
                        .projects
                        .iter()
                        .filter(|p| p.id != project)
                        .any(|p| p.team.agents.iter().any(|a| a.id == agent.id)))
                    {
                        let new = Id::new_v4();
                        replacements.insert(agent.id, new);
                        agent.id = new;
                    }
                }
                if let Some(id) = team.orchestrator.and_then(|id| replacements.get(&id)) {
                    team.orchestrator = Some(*id);
                }
                for agent in &mut team.agents {
                    for rule in &mut agent.review_rules {
                        if let ReviewTarget::Agent { agent } = &mut rule.target
                            && let Some(id) = replacements.get(agent) { *agent = *id; }
                    }
                }
                for stage in &mut team.workflow.stages {
                    if let Some(id) = replacements.get(&stage.agent) {
                        stage.agent = *id;
                    }
                }
                let target = self
                    .state
                    .projects
                    .iter_mut()
                    .find(|p| p.id == project)
                    .context("Proyecto desconocido")?;
                team.workflow.version = target.team.workflow.version + 1;
                target.team = team;
                self.save()?;
                Ok(Response::ok("Equipo y flujo guardados"))
            }
            Command::SaveAgent {
                project,
                agent,
                orchestrator,
            } => {
                self.ensure_config_idle(project)?;
                anyhow::ensure!(self.project(project)?.team.agents.iter().any(|a|a.id==agent.id)||!self.store.has_history(agent.id)?,"Ese ID conserva un historial anterior; crea el agente con un identificador nuevo");
                anyhow::ensure!(
                    !self
                        .state
                        .projects
                        .iter()
                        .filter(|p| p.id != project)
                        .any(|p| p.team.agents.iter().any(|a| a.id == agent.id)),
                    "El identificador del agente pertenece a otro proyecto"
                );
                anyhow::ensure!(
                    !agent.name.trim().is_empty(),
                    "El agente necesita un nombre"
                );
                let mut updated = self.project(project)?.clone();
                let target = &mut updated;
                let mut agent = agent;
                if orchestrator { agent.kind = AgentKind::Principal; }
                anyhow::ensure!(agent.kind != AgentKind::Principal || orchestrator, "El principal debe ser el orquestador");
                anyhow::ensure!(
                    !target
                        .team
                        .agents
                        .iter()
                        .any(|a| a.id != agent.id
                            && a.name.to_lowercase() == agent.name.to_lowercase()),
                    "Nombre de agente duplicado"
                );
                if orchestrator {
                    for old in &mut target.team.agents {
                        if old.id != agent.id && old.kind == AgentKind::Principal { old.kind = AgentKind::General; }
                    }
                    target.team.orchestrator = Some(agent.id);
                } else if target.team.orchestrator == Some(agent.id) {
                    target.team.orchestrator = None;
                }
                if let Some(old) = target.team.agents.iter_mut().find(|a| a.id == agent.id) {
                    *old = agent;
                } else {
                    target.team.agents.push(agent);
                }
                anyhow::ensure!(target.team.agents.iter().filter(|a| a.kind == AgentKind::Principal).count() <= 1, "Solo puede haber un principal");
                let order = target.team.column_order();
                target.team.rebuild_flow(&order)?;
                if !order.is_empty() && target.team.orchestrator.is_some() { target.team.validate()?; }
                *self.state.projects.iter_mut().find(|p| p.id == project).context("Proyecto desconocido")? = updated;
                self.save()?;
                Ok(Response::ok("Agente guardado"))
            }
            Command::Send {
                project,
                agent,
                text,
            } => self.send_message(project,agent,text,None),
            Command::Retry { task } => {
                let t = self
                    .state
                    .tasks
                    .iter_mut()
                    .find(|t| t.id == task)
                    .context("Tarea desconocida")?;
                anyhow::ensure!(
                    t.status == TaskStatus::Blocked,
                    "Solo se pueden reintentar tareas bloqueadas"
                );
                // Explicit retry grants another stage visit after the user inspected the work.
                if let Some(n) = t.visits.get_mut(&t.stage) {
                    *n = n.saturating_sub(1);
                }
                t.status = TaskStatus::Waiting;
                t.error = None;
                t.run = None;
                self.save()?;
                Ok(Response::ok("Tarea de nuevo en cola"))
            }
            Command::Cancel { task } => {
                let t = self
                    .state
                    .tasks
                    .iter_mut()
                    .find(|t| t.id == task)
                    .context("Tarea desconocida")?;
                anyhow::ensure!(
                    !t.status.active(),
                    "Interrumpe al agente antes de cancelar una tarea activa"
                );
                anyhow::ensure!(
                    t.status != TaskStatus::Completed,
                    "La tarea ya está completada"
                );
                t.status = TaskStatus::Cancelled;
                t.run = None;
                self.save()?;
                Ok(Response::ok("Tarea cancelada; se conserva su worktree"))
            }
            Command::Interrupt { project, agent } => {
                let run = self
                    .state
                    .runs
                    .iter()
                    .find(|r| r.project == project && r.agent == agent)
                    .context("El agente no tiene una ejecución activa")?;
                let (thread, turn) = run
                    .thread
                    .clone()
                    .zip(run.turn.clone())
                    .context("Aún se está preparando; espera a que empiece el turno")?;
                let client = self.client()?;
                let sender = self.sender.clone();
                let id = run.id;
                tokio::spawn(async move {
                    if let Err(e) = client
                        .call("turn/interrupt", json!({"threadId":thread,"turnId":turn}))
                        .await
                    {
                        let _ = sender
                            .send(Effect::Notice {
                                run: id,
                                message: format!(
                                    "No se confirmó la interrupción; el agente sigue reservado: {e}"
                                ),
                            })
                            .await;
                    }
                });
                Ok(Response::ok("Interrupción solicitada"))
            }
            Command::ApproveAutomated{id,accept}=>{
                let pending=self.pending.iter().find(|p|p.view.id==id).context("La solicitud ya no está pendiente")?;
                if pending.view.human_only{return Err(crate::automation::ApiError{code:"human_approval_required".into(),message:"Codex exige una decisión humana para este checkpoint; el modo de acceso efectivo no permite automatizarla".into()}.into());}
                self.command(Command::Approve{id,accept})
            }
            Command::Approve { id, accept } => {
                let index = self
                    .pending
                    .iter()
                    .position(|p| p.view.id == id)
                    .context("La solicitud ya no está pendiente")?;
                let client = self.client()?;
                let approval = self.pending.remove(index);
                let sender = self.sender.clone();
                let run = self
                    .state
                    .runs
                    .iter()
                    .find(|r| r.thread.as_deref() == Some(&approval.thread))
                    .map(|r| r.id);
                tokio::spawn(async move {
                    if let Err(e) = client
                        .reply(
                            approval.rpc_id,
                            json!({"decision":if accept {"accept"} else {"decline"}}),
                        )
                        .await
                        && let Some(run) = run
                    {
                        let _ = sender
                            .send(Effect::Notice {
                                run,
                                message: format!("No se entregó la decisión: {e}"),
                            })
                            .await;
                    }
                });
                Ok(Response::ok(if accept {
                    "Aprobación enviada para esta solicitud"
                } else {
                    "Rechazo enviado"
                }))
            }
            Command::Pause { paused } => {
                self.state.paused = paused;
                self.save()?;
                Ok(Response::ok(if paused {
                    "Nuevas asignaciones pausadas"
                } else {
                    "Colas reanudadas"
                }))
            }
            Command::Reconnect => {
                anyhow::ensure!(
                    self.state.runs.is_empty(),
                    "Hay ejecuciones activas; no se puede reiniciar la conexión"
                );
                anyhow::ensure!(
                    self.codex.as_ref().is_none_or(|c| !c.alive()),
                    "Codex ya está conectado"
                );
                anyhow::ensure!(!self.connecting, "Ya hay una conexión en preparación");
                self.connect();
                Ok(Response::ok("Reconectando con Codex"))
            }
            Command::Stop => Ok(Response::ok(
                "Motor detenido; las ejecuciones interrumpidas requieren revisión antes de reintentarse",
            )),
        }
    }

    fn client(&self) -> Result<Client> {
        self.codex.clone().filter(Client::alive).ok_or_else(|| {
            crate::automation::ApiError {
                code: "codex_not_ready".into(),
                message: "Codex no está conectado; usa reconnect o consulta doctor".into(),
            }
            .into()
        })
    }

    fn send_message(
        &mut self,
        project: Id,
        agent: Id,
        text: String,
        key: Option<String>,
    ) -> Result<Response> {
        anyhow::ensure!(
            !text.trim().is_empty() && text.len() <= 32_000,
            "El mensaje debe tener entre 1 y 32000 bytes"
        );
        let payload = json!({"project":project,"agent":agent,"text":text});
        let key = key
            .map(|key| {
                anyhow::ensure!(
                    !key.trim().is_empty() && key.len() <= 240,
                    "Clave de idempotencia vacía o demasiado larga"
                );
                Ok::<_, anyhow::Error>(format!("send:{project}:{key}"))
            })
            .transpose()?;
        if let Some(key) = &key
            && let Some(cached) = self.store.tool_result(key)?
        {
            require(
                cached["request"] == payload,
                "idempotency_conflict",
                "La clave de idempotencia ya se usó con otro mensaje",
            )?;
            return Ok(Response::value(
                json!({"run_id":cached["run_id"],"project":project,"agent":agent,"replayed":true}),
            ));
        }
        require(!self.state.paused, "engine_paused", "El motor está pausado")?;
        let p = self.project(project)?.clone();
        p.team.validate()?;
        let a = p
            .team
            .agents
            .iter()
            .find(|a| a.id == agent)
            .context("Agente desconocido")?
            .clone();
        require(
            !self.state.busy(project, agent),
            "agent_busy",
            "El agente está ocupado; espera a que termine o interrúmpelo",
        )?;
        let run = self.start(p, a, None, text, key.map(|key| (key, payload)))?;
        let mut response = Response::ok("Mensaje enviado");
        response.value =
            Some(json!({"run_id":run,"project":project,"agent":agent,"replayed":false}));
        Ok(response)
    }

    fn ensure_config_idle(&self, project: Id) -> Result<()> {
        self.project(project)?;
        require(
            !self.state.runs.iter().any(|r| r.project == project),
            "configuration_busy",
            "Espera a que terminen los agentes para editar el equipo",
        )?;
        require(
            !self.state.tasks.iter().any(|t| {
                t.project == project
                    && !matches!(t.status, TaskStatus::Completed | TaskStatus::Cancelled)
            }),
            "configuration_busy",
            "Termina o cancela las tareas pendientes antes de cambiar el equipo",
        )?;
        Ok(())
    }

    fn start(
        &mut self,
        project: Project,
        agent: Agent,
        task: Option<Task>,
        input: String,
        confirmation: Option<(String, Value)>,
    ) -> Result<Id> {
        require(
            self.state.runs.len() < MAX_RUNS,
            "capacity_reached",
            "Se alcanzó el límite de cuatro ejecuciones simultáneas; espera a que termine alguna",
        )?;
        let client = self.client()?;
        let run = Run {
            id: Id::new_v4(),
            project: project.id,
            agent: agent.id,
            task: task.as_ref().map(|t| t.id),
            thread: None,
            turn: None,
            started_at: now(),
            effective_model: None,
            effective_sandbox: None,
        };
        let mut next = self.state.clone();
        let mut task = task;
        if let Some(t) = &mut task {
            t.start(run.id)?;
            let target = next
                .tasks
                .iter_mut()
                .find(|x| x.id == t.id)
                .context("Tarea desconocida")?;
            *target = t.clone();
        }
        let session = self
            .state
            .sessions
            .iter()
            .find(|s| s.agent == agent.id)
            .cloned();
        let orchestrator = project.team.orchestrator == Some(agent.id);
        next.runs.push(run.clone());
        self.store.message(&Message {
            id: format!("{}:input", run.id),
            agent: agent.id,
            role: if task.is_some() { "tarea" } else { "usuario" }.into(),
            text: input.clone(),
            at: now(),
        })?;
        if let Some((key, payload)) = confirmation {
            self.store.save_tool_result(
                &next,
                &key,
                &json!({"request":payload,"run_id":run.id}),
            )?;
        } else {
            self.store.save(&next)?;
        }
        self.state = next;
        let run_id = run.id;
        let job = Job {
            run,
            agent,
            project_path: project.path,
            orchestrator,
            task,
            input,
            session,
        };
        let paths = self.paths.clone();
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let id = job.run.id;
            match boot(&client, job, &paths).await {
                Ok(effect) => {
                    let _ = sender.send(effect).await;
                }
                Err(e) => {
                    let _ = sender
                        .send(Effect::Failed {
                            run: id,
                            error: format!("{e:#}"),
                        })
                        .await;
                }
            }
        });
        Ok(run_id)
    }

    fn schedule(&mut self) -> Result<()> {
        if self.state.paused || self.codex.as_ref().is_none_or(|c| !c.alive()) {
            return Ok(());
        }
        let waiting: Vec<_> = self
            .state
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Waiting)
            .map(|t| t.id)
            .collect();
        for id in waiting {
            if self.state.runs.len() >= MAX_RUNS {
                break;
            }
            let task = self
                .state
                .tasks
                .iter()
                .find(|t| t.id == id)
                .context("Tarea desconocida")?
                .clone();
            let Some(agent_id) = task.agent() else {
                self.block_task(id, "La etapa no existe".into())?;
                continue;
            };
            if self.state.busy(task.project, agent_id) {
                continue;
            }
            let p = self.project(task.project)?.clone();
            let Some(agent) = p.team.agents.iter().find(|a| a.id == agent_id).cloned() else {
                self.block_task(id, "El agente no existe".into())?;
                continue;
            };
            let input = task_input(&task, &agent)?;
            if let Err(error) = self.start(p, agent, Some(task), input, None) {
                self.block_task(id, format!("{error:#}"))?;
            }
        }
        Ok(())
    }

    fn block_task(&mut self, id: Id, error: String) -> Result<()> {
        if let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == id) {
            t.status = TaskStatus::Blocked;
            t.error = Some(error);
            t.run = None;
        }
        self.save()
    }

    fn fail(&mut self, id: Id, error: String) -> Result<()> {
        self.fail_with_status(id, error, RunStatus::Failed)
    }

    fn fail_with_status(&mut self, id: Id, error: String, status: RunStatus) -> Result<()> {
        if let Some(index) = self.state.runs.iter().position(|r| r.id == id) {
            let run = self.state.runs.remove(index);
            if let Some(turn) = &run.turn {
                self.state.finished_turns.insert(turn.clone());
            }
            let output = self.output.remove(&run.id);
            let partial: Vec<_> = self
                .streaming
                .iter()
                .filter(|(_, m)| m.agent == run.agent)
                .map(|(id, _)| id.clone())
                .collect();
            for id in partial {
                if let Some(mut message) = self.streaming.remove(&id) {
                    message.role = "agente (interrumpido)".into();
                    self.store.message(&message)?;
                }
            }
            if let Some(task) = run.task
                && let Some(task) = self.state.tasks.iter_mut().find(|t| t.id == task)
            {
                task.status = TaskStatus::Blocked;
                task.error = Some(error.clone());
                task.run = None;
            }
            self.store.message(&Message {
                id: Id::new_v4().to_string(),
                agent: run.agent,
                role: "error".into(),
                text: error.clone(),
                at: now(),
            })?;
            if let Some(thread) = &run.thread {
                self.pending.retain(|p| p.thread != *thread);
            }
            self.store.save_runs(
                &self.state,
                &[RunReport {
                    run,
                    status,
                    finished_at: Some(now()),
                    error: Some(error),
                    output,
                }],
            )?;
        }
        Ok(())
    }

    fn effect(&mut self, effect: Effect) -> Result<()> {
        match effect {
            Effect::Connected {
                generation,
                result,
                version,
            } => {
                if generation != self.generation {
                    if let Ok(client) = result {
                        client.shutdown();
                    }
                    return Ok(());
                }
                self.connecting = false;
                self.version = version;
                match result {
                    Ok(client) => {
                        self.codex = Some(client);
                        self.status = "Codex conectado".into();
                    }
                    Err(error) => self.status = format!("Sin conexión: {error}"),
                }
            }
            Effect::Catalog {
                generation,
                models,
                quotas,
                warning,
            } => {
                if generation == self.generation {
                    self.catalog_ready = true;
                    self.models = models;
                    self.quotas = quotas;
                    if let Some(w) = warning {
                        self.status = w;
                    }
                }
            }
            Effect::Quotas { generation, quotas } => {
                if generation == self.generation {
                    self.quotas = quotas;
                }
            }
            Effect::Failed { run, error } => self.fail(run, error)?,
            Effect::Notice { run, message } => {
                if let Some(run) = self.state.runs.iter().find(|r| r.id == run) {
                    self.store.message(&Message {
                        id: Id::new_v4().to_string(),
                        agent: run.agent,
                        role: "error".into(),
                        text: message,
                        at: now(),
                    })?;
                }
            }
            Effect::Ready {
                job,
                thread,
                cwd,
                base,
                new_session,
                effective_model,
                effective_sandbox,
            } => {
                let Some(run) = self.state.runs.iter_mut().find(|r| r.id == job.run.id) else {
                    return Ok(());
                };
                run.thread = Some(thread.clone());
                run.effective_model = effective_model;
                run.effective_sandbox = effective_sandbox;
                let usage = if new_session {
                    Usage::default()
                } else {
                    job.session
                        .as_ref()
                        .map(|s| s.usage.clone())
                        .unwrap_or_default()
                };
                self.state.sessions.retain(|s| s.agent != job.agent.id);
                self.state.sessions.push(Session {
                    agent: job.agent.id,
                    thread: thread.clone(),
                    fingerprint: fingerprint(&job.agent, job.orchestrator)?,
                    usage,
                    task: job.run.task,
                });
                if let Some(task) = &job.task
                    && let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == task.id)
                {
                    t.worktree = Some(cwd.clone());
                    if base.is_some() {
                        t.base = base;
                    }
                }
                self.save()?;
                let client = match self.client() {
                    Ok(client) => client,
                    Err(error) => {
                        self.fail(job.run.id, error.to_string())?;
                        return Ok(());
                    }
                };
                let sender = self.sender.clone();
                let id = job.run.id;
                tokio::spawn(async move {
                    let mut params = json!({"threadId":thread,"cwd":cwd,"input":[{"type":"text","text":job.input}],"approvalPolicy":job.agent.approval,"approvalsReviewer":"user"});
                    if let Some(task) = &job.task
                        && let Some(stage) = task.workflow.stage(&task.stage)
                    {
                        params["outputSchema"] = handoff_schema(stage);
                    }
                    if let Some(model) = &job.agent.model {
                        params["model"] = json!(model);
                    }
                    if let Some(effort) = &job.agent.reasoning_effort {
                        params["effort"] = json!(effort);
                    }
                    let result = client
                        .call("turn/start", params)
                        .await
                        .and_then(|v| {
                            v["turn"]["id"]
                                .as_str()
                                .map(str::to_owned)
                                .context("Codex no devolvió el identificador de turno")
                        })
                        .map_err(|e| format!("{e:#}"));
                    let _ = sender.send(Effect::TurnAck { run: id, result }).await;
                });
            }
            Effect::TurnAck { run, result } => match result {
                Ok(turn) => {
                    if let Some(r) = self.state.runs.iter_mut().find(|r| r.id == run) {
                        r.turn = Some(turn);
                        if let Some(id) = r.task
                            && let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == id)
                        {
                            t.status = TaskStatus::Running;
                        }
                        self.save()?;
                    }
                }
                Err(error) => {
                    // A timed-out start may still be executing upstream. Stop this
                    // connection before any more work can be assigned to that agent.
                    if let Some(client) = self.codex.take() {
                        client.shutdown();
                    }
                    self.fail(run, error)?;
                }
            },
        }
        Ok(())
    }

    fn event(&mut self, event: codex::Event) -> Result<()> {
        match event {
            codex::Event::Disconnected(error) => {
                self.status = error.clone();
                let runs: Vec<_> = self.state.runs.iter().map(|r| r.id).collect();
                for id in runs {
                    self.fail(
                        id,
                        format!(
                            "Conexión perdida: {error}. Inspecciona el trabajo antes de reintentar."
                        ),
                    )?;
                }
                self.pending.clear();
            }
            codex::Event::Request { id, method, params } => {
                self.server_request(id, method, params)?
            }
            codex::Event::Notification { method, params } => self.notification(&method, params)?,
        }
        Ok(())
    }

    fn notification(&mut self, method: &str, params: Value) -> Result<()> {
        if method == "account/rateLimits/updated" {
            self.quotas = parse_quotas(&params);
            return Ok(());
        }
        if method == "serverRequest/resolved" {
            if let Some(id) = params.get("requestId") {
                self.pending.retain(|p| p.rpc_id != *id);
            }
            return Ok(());
        }
        let Some(thread) = params["threadId"].as_str() else {
            return Ok(());
        };
        let incoming_turn = params["turnId"]
            .as_str()
            .or_else(|| params["turn"]["id"].as_str());
        if incoming_turn.is_some_and(|id| self.state.finished_turns.contains(id)) {
            return Ok(());
        }
        let Some(run) = self
            .state
            .runs
            .iter()
            .find(|r| r.thread.as_deref() == Some(thread))
            .cloned()
        else {
            return Ok(());
        };
        if let (Some(expected), Some(incoming)) = (run.turn.as_deref(), incoming_turn)
            && expected != incoming
        {
            return Ok(());
        }
        match method {
            "item/started" => {
                let item = &params["item"];
                if item["type"] == "fileChange" {
                    let key = format!("{thread}:{}", item["id"].as_str().unwrap_or("file-change"));
                    let text = format!(
                        "Cambios propuestos:\n{}",
                        serde_json::to_string_pretty(&item["changes"])?
                    );
                    self.streaming.insert(
                        key.clone(),
                        Message {
                            id: key,
                            agent: run.agent,
                            role: "archivos".into(),
                            text,
                            at: now(),
                        },
                    );
                }
            }
            "turn/started" => {
                if let Some(turn) = params["turn"]["id"].as_str() {
                    if let Some(r) = self.state.runs.iter_mut().find(|r| r.id == run.id) {
                        r.turn = Some(turn.into());
                    }
                    if let Some(task) = run.task
                        && let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == task)
                    {
                        t.status = TaskStatus::Running;
                    }
                    self.save()?;
                }
            }
            "thread/tokenUsage/updated" => {
                if let Some(s) = self
                    .state
                    .sessions
                    .iter_mut()
                    .find(|s| s.agent == run.agent)
                {
                    let usage = &params["tokenUsage"];
                    s.usage = Usage {
                        last: usage["last"]["totalTokens"].as_i64().unwrap_or(0),
                        total: usage["total"]["totalTokens"].as_i64().unwrap_or(0),
                        cached: usage["last"]["cachedInputTokens"].as_i64().unwrap_or(0),
                        window: usage["modelContextWindow"].as_i64(),
                    };
                    self.save()?;
                }
            }
            "item/agentMessage/delta" => {
                if let (Some(item), Some(delta)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    let key = format!("{thread}:{item}");
                    let msg = self
                        .streaming
                        .entry(key.clone())
                        .or_insert_with(|| Message {
                            id: key,
                            agent: run.agent,
                            role: "agente".into(),
                            text: String::new(),
                            at: now(),
                        });
                    if msg.text.len() + delta.len() <= 1_000_000 {
                        msg.text.push_str(delta);
                    }
                }
            }
            "item/completed" => {
                let item = &params["item"];
                if item["type"] == "agentMessage" {
                    let key = format!("{thread}:{}", item["id"].as_str().unwrap_or("unknown"));
                    self.streaming.remove(&key);
                    if let Some(text) = item["text"].as_str() {
                        self.store.message(&Message {
                            id: key,
                            agent: run.agent,
                            role: "agente".into(),
                            text: text.into(),
                            at: now(),
                        })?;
                        self.output.insert(run.id, text.into());
                    }
                } else if item["type"] == "commandExecution" {
                    let text = format!(
                        "{}\nEstado: {}",
                        item["command"].as_str().unwrap_or("Comando"),
                        item["status"].as_str().unwrap_or("desconocido")
                    );
                    self.store.message(&Message {
                        id: format!("{thread}:{}", item["id"].as_str().unwrap_or("command")),
                        agent: run.agent,
                        role: "herramienta".into(),
                        text,
                        at: now(),
                    })?;
                } else if item["type"] == "fileChange" {
                    let key = format!("{thread}:{}", item["id"].as_str().unwrap_or("file-change"));
                    self.streaming.remove(&key);
                    self.store.message(&Message {
                        id: key,
                        agent: run.agent,
                        role: "archivos".into(),
                        text: format!(
                            "{}\n{}",
                            item["status"],
                            serde_json::to_string_pretty(&item["changes"])?
                        ),
                        at: now(),
                    })?;
                }
            }
            "turn/completed" => {
                if run.turn.is_none() {
                    return Ok(());
                }
                let status = params["turn"]["status"].as_str().unwrap_or("unknown");
                if status != "completed" {
                    self.fail_with_status(
                        run.id,
                        format!("Turno {status}: {}", params["turn"]["error"]),
                        if status == "interrupted" {
                            RunStatus::Interrupted
                        } else {
                            RunStatus::Failed
                        },
                    )?;
                } else {
                    let final_output = self.output.get(&run.id).cloned();
                    if let Some(id) = run.task {
                        let text = self.output.remove(&run.id).unwrap_or_default();
                        let parsed = serde_json::from_str::<Handoff>(&text)
                            .context("El agente no devolvió un traspaso válido");
                        let result = parsed.and_then(|handoff| {
                            self.state
                                .tasks
                                .iter_mut()
                                .find(|t| t.id == id)
                                .context("Tarea desconocida")?
                                .finish(run.id, run.agent, handoff)?;
                            Ok(())
                        });
                        if let Err(error) = result {
                            self.fail(run.id, format!("{error:#}"))?;
                            return Ok(());
                        }
                    }
                    self.state.runs.retain(|r| r.id != run.id);
                    if let Some(turn) = &run.turn {
                        self.state.finished_turns.insert(turn.clone());
                    }
                    self.pending.retain(|p| p.thread != thread);
                    self.output.remove(&run.id);
                    self.store.save_runs(
                        &self.state,
                        &[RunReport {
                            run,
                            status: RunStatus::Completed,
                            finished_at: Some(now()),
                            error: None,
                            output: final_output,
                        }],
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn server_request(&mut self, id: Value, method: String, params: Value) -> Result<()> {
        let client = self.client()?;
        let run = params["threadId"]
            .as_str()
            .and_then(|thread| {
                self.state
                    .runs
                    .iter()
                    .find(|r| r.thread.as_deref() == Some(thread))
            })
            .cloned();
        if method == "item/tool/call" {
            let result = (|| -> Result<Value> {
                let run = run.as_ref().context("La ejecución ya no está activa")?;
                let p = self.project(run.project)?.clone();
                anyhow::ensure!(
                    p.team.orchestrator == Some(run.agent),
                    "Solo el orquestador puede crear tareas"
                );
                anyhow::ensure!(
                    params["tool"] == "krj_create_task",
                    "Herramienta desconocida"
                );
                let brief: TaskBrief = serde_json::from_value(params["arguments"].clone())?;
                brief.validate()?;
                p.team.validate()?;
                let call_id = params["callId"]
                    .as_str()
                    .context("Falta el identificador de llamada")?;
                let key = format!("{}:{call_id}", run.thread.as_deref().unwrap_or_default());
                if let Some(result) = self.store.tool_result(&key)? {
                    return Ok(result);
                }
                let mut next = self.state.clone();
                next.next_task += 1;
                let task_id = Id::new_v4();
                let task = Task {
                    id: task_id,
                    number: next.next_task,
                    project: p.id,
                    origin_run: Some(run.id),
                    brief,
                    stage: p.team.workflow.entry.clone(),
                    workflow: p.team.workflow,
                    status: TaskStatus::Waiting,
                    visits: BTreeMap::new(),
                    deliveries: vec![],
                    run: None,
                    worktree: None,
                    branch: format!("krj/task/{task_id}"),
                    base: None,
                    error: None,
                    created_at: now(),
                };
                next.tasks.push(task);
                // Acknowledge only after the new task is durable.
                let result = json!({"task_id":task_id,"number":next.next_task,"status":"queued"});
                self.store.save_tool_result(&next, &key, &result)?;
                self.state = next;
                Ok(result)
            })();
            let result = match result {
                Ok(value) => {
                    json!({"success":true,"contentItems":[{"type":"inputText","text":value.to_string()}]})
                }
                Err(error) => {
                    json!({"success":false,"contentItems":[{"type":"inputText","text":format!("{error:#}")} ]})
                }
            };
            tokio::spawn(async move {
                let _ = client.reply(id, result).await;
            });
        } else if matches!(
            method.as_str(),
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
        ) {
            if let Some(run) = run {
                let mut description = if let Some(command) = params["command"].as_str() {
                    format!("{command}\n{}", params["reason"].as_str().unwrap_or(""))
                } else {
                    format!(
                        "Cambios en archivos: {}",
                        params["reason"]
                            .as_str()
                            .unwrap_or("Codex solicita permiso")
                    )
                };
                if let Some(cwd) = params["cwd"].as_str() {
                    description.push_str(&format!("\nDirectorio: {cwd}"));
                }
                if let Some(root) = params["grantRoot"].as_str() {
                    description.push_str(&format!("\nAcceso solicitado a: {root}"));
                }
                if let Some(network) = params
                    .get("networkApprovalContext")
                    .filter(|v| !v.is_null())
                {
                    description.push_str(&format!("\nRed: {network}"));
                }
                if method == "item/fileChange/requestApproval" {
                    let key = format!(
                        "{}:{}",
                        run.thread.as_deref().unwrap_or_default(),
                        params["itemId"].as_str().unwrap_or("")
                    );
                    if let Some(message) = self.streaming.get(&key) {
                        description.push_str(&format!("\n{}", message.text));
                    } else {
                        description.push_str("\nCodex no aportó el diff en los eventos recibidos.");
                    }
                }
                self.pending.push(PendingApproval {
                    view: Approval {
                        id: Id::new_v4().to_string(),
                        project: run.project,
                        agent: run.agent,
                        method,
                        description,
                        human_only: params["kind"] == "humanCommand",
                    },
                    rpc_id: id,
                    thread: run.thread.unwrap_or_default(),
                });
            } else {
                tokio::spawn(async move {
                    let _ = client.reply(id, json!({"decision":"decline"})).await;
                });
            }
        } else {
            if let Some(run) = run {
                self.store.message(&Message {
                    id: Id::new_v4().to_string(),
                    agent: run.agent,
                    role: "sistema".into(),
                    text: format!(
                        "Solicitud aún no compatible: {method}. Formula la pregunta en el chat."
                    ),
                    at: now(),
                })?;
            }
            tokio::spawn(async move {
                let _=client.reject(id,"Solicitud no compatible con esta versión de Karajan; pregunta al usuario en la conversación").await;
            });
        }
        Ok(())
    }
}

use std::collections::BTreeMap;

fn fingerprint(agent: &Agent, orchestrator: bool) -> Result<String> {
    Ok(serde_json::to_string(&(agent, orchestrator))?)
}

async fn boot(client: &Client, job: Job, paths: &Paths) -> Result<Effect> {
    let (cwd, base) = if let Some(task) = &job.task {
        if let Some(path) = &task.worktree {
            git::verify(path, &task.branch).await?;
            (path.clone(), None)
        } else {
            let path = paths
                .data
                .join("worktrees")
                .join(job.run.project.to_string())
                .join(task.id.to_string());
            let (path, base) = git::prepare(&job.project_path, &path, &task.branch).await?;
            (path, Some(base))
        }
    } else {
        (job.project_path.clone(), None)
    };
    let fingerprint = fingerprint(&job.agent, job.orchestrator)?;
    let reuse = job.session.as_ref().filter(|s| {
        s.fingerprint == fingerprint
            && !(s.task != job.run.task && job.run.task.is_some() && s.usage.renew())
    });
    let instructions = format!(
        "Eres {}. Función: {}.\n{}\n\nCoordinación de Karajan: no lances subagentes ni delegues mediante herramientas nativas. Cada tarea tiene su worktree. No cambies ramas ni integres cambios sin una etapa explícita. Si necesitas una decisión del usuario, pregunta en la conversación y termina el turno; no uses request_user_input. {}",
        job.agent.name,
        job.agent.role,
        job.agent.instructions,
        if job.orchestrator {
            "Crea tareas solo mediante krj_create_task y evita duplicarlas. No implementes código durante esta conversación."
        } else {
            "En una tarea devuelve el traspaso estructurado solicitado. En conversación manual responde al usuario sin modificar código; los cambios se realizan mediante tareas del orquestador."
        }
    );
    let mut params = json!({"cwd":cwd,"sandbox":job.agent.access.sandbox(),"approvalPolicy":job.agent.approval,"approvalsReviewer":"user","developerInstructions":instructions});
    if let Some(model) = &job.agent.model {
        params["model"] = json!(model);
    }
    let response = if let Some(session) = reuse {
        params["threadId"] = json!(session.thread);
        params["excludeTurns"] = json!(true);
        client.call("thread/resume", params).await?
    } else {
        if job.orchestrator {
            params["dynamicTools"] = json!([{"type":"function","name":"krj_create_task","description":"Create one task in this project's configured workflow. The host queues and routes it. Return task id as acknowledgment; never create the same task twice.","inputSchema":task_schema()}]);
        }
        client.call("thread/start", params).await?
    };
    let thread = response["thread"]["id"]
        .as_str()
        .context("Codex no devolvió una conversación")?
        .to_owned();
    let new_session = reuse.is_none();
    Ok(Effect::Ready {
        job: Box::new(job),
        thread,
        cwd,
        base,
        new_session,
        effective_model: response["model"].as_str().map(str::to_owned),
        effective_sandbox: response.get("sandbox").cloned(),
    })
}

fn task_input(task: &Task, agent: &Agent) -> Result<String> {
    let last = task.deliveries.last();
    let findings = task
        .deliveries
        .iter()
        .rev()
        .find(|d| !d.handoff.findings.is_empty())
        .map(|d| &d.handoff.findings);
    Ok(format!(
        "Ejecuta esta etapa en el directorio de trabajo indicado. Conserva los cambios para el siguiente agente. No declares comprobaciones que no has realizado. Si hay un impedimento, rellena blockers. Si eres revisor, evalúa los criterios en orden y devuelve el resultado del primer criterio que se cumpla. Si ninguno se cumple o no hay criterios, devuelve done. Un agente general devuelve done al terminar. Devuelve únicamente el JSON del traspaso, con uno de los resultados permitidos.\n{}",
        serde_json::to_string(
            &json!({"task":task.id,"number":task.number,"brief":task.brief,"stage":task.stage,"attempt":task.visits.get(&task.stage).copied().unwrap_or(0)+1,"review_rules":agent.review_rules,"default_result":"done","allowed_results":task.workflow.stage(&task.stage).map(|s|s.outcomes.keys().collect::<Vec<_>>()),"last_delivery":last,"previous_findings":findings})
        )?
    ))
}

fn parse_quotas(value: &Value) -> Vec<Quota> {
    let snapshot = value.get("rateLimits").unwrap_or(value);
    ["primary", "secondary"]
        .iter()
        .filter_map(|key| {
            let v = &snapshot[*key];
            Some(Quota {
                minutes: v["windowDurationMins"].as_u64()?,
                used: v["usedPercent"].as_f64()?,
                resets_at: v["resetsAt"].as_u64(),
            })
        })
        .collect()
}
