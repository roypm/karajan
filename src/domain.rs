use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;

pub type Id = Uuid;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct Invalid(pub String);

fn require(condition: bool, message: impl Into<String>) -> Result<(), Invalid> {
    if condition {
        Ok(())
    } else {
        Err(Invalid(message.into()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    #[default]
    Workspace,
    FullAccess,
}

impl Access {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Solo lectura",
            Self::Workspace => "Proyecto",
            Self::FullAccess => "Total",
        }
    }
    pub fn sandbox(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Workspace => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::ReadOnly => Self::Workspace,
            Self::Workspace => Self::FullAccess,
            Self::FullAccess => Self::ReadOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    #[default]
    OnRequest,
    Untrusted,
    Never,
}

impl ApprovalPolicy {
    pub fn next(self) -> Self {
        match self {
            Self::OnRequest => Self::Untrusted,
            Self::Untrusted => Self::Never,
            Self::Never => Self::OnRequest,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::OnRequest => "A petición",
            Self::Untrusted => "Estricto (legado)",
            Self::Never => "Nunca",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Principal,
    #[default]
    General,
    Reviewer,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Principal => "Principal",
            Self::General => "General",
            Self::Reviewer => "Revisor",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Principal => Self::General,
            Self::General => Self::Reviewer,
            Self::Reviewer => Self::Principal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewTarget {
    Next,
    Agent { agent: Id },
    Finish,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRule {
    pub result: String,
    pub criterion: String,
    pub target: ReviewTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    #[serde(default)]
    pub kind: AgentKind,
    #[serde(default)]
    pub review_rules: Vec<ReviewRule>,
    pub id: Id,
    pub name: String,
    pub role: String,
    pub instructions: String,
    /// None deliberately inherits the user's Codex model configuration.
    pub model: Option<String>,
    /// None delegates reasoning effort to Codex's model/config default.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    pub access: Access,
    pub approval: ApprovalPolicy,
}

impl Agent {
    pub fn new(name: &str, role: &str) -> Self {
        Self {
            id: Id::new_v4(),
            kind: AgentKind::General,
            review_rules: vec![],
            name: name.into(),
            role: role.into(),
            instructions: String::new(),
            model: None,
            reasoning_effort: None,
            access: Access::default(),
            approval: ApprovalPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub id: String,
    pub agent: Id,
    /// None is the explicit end of the workflow; a missing outcome is invalid.
    pub outcomes: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub version: u64,
    pub entry: String,
    pub stages: Vec<Stage>,
    pub max_visits_per_stage: u32,
}

impl Workflow {
    pub fn stage(&self, id: &str) -> Option<&Stage> {
        self.stages.iter().find(|s| s.id == id)
    }
    pub fn validate(&self, agents: &[Agent]) -> Result<(), Invalid> {
        require(!self.stages.is_empty(), "Añade al menos una etapa al flujo")?;
        require(
            self.max_visits_per_stage > 0,
            "El límite de visitas debe ser mayor que cero",
        )?;
        let names: BTreeSet<_> = self.stages.iter().map(|s| s.id.as_str()).collect();
        require(
            names.len() == self.stages.len(),
            "Las etapas deben tener identificadores únicos",
        )?;
        require(
            names.contains(self.entry.as_str()),
            "La etapa inicial no existe",
        )?;
        for stage in &self.stages {
            require(!stage.id.trim().is_empty(), "Una etapa no tiene nombre")?;
            require(
                agents.iter().any(|a| a.id == stage.agent),
                format!("Agente desconocido en {}", stage.id),
            )?;
            require(
                !stage.outcomes.is_empty(),
                format!("{} no tiene resultados", stage.id),
            )?;
            for (outcome, target) in &stage.outcomes {
                require(!outcome.trim().is_empty(), "Un resultado no tiene nombre")?;
                if let Some(target) = target {
                    require(
                        names.contains(target.as_str()),
                        format!("Destino desconocido: {target}"),
                    )?;
                }
            }
        }
        let mut reached = BTreeSet::new();
        let mut pending = vec![self.entry.as_str()];
        while let Some(id) = pending.pop() {
            if reached.insert(id)
                && let Some(stage) = self.stage(id)
            {
                pending.extend(stage.outcomes.values().flatten().map(String::as_str));
            }
        }
        require(
            reached.len() == self.stages.len(),
            "Hay etapas inaccesibles desde el inicio",
        )?;
        // Every stage must have some path to an explicit finish, even in cyclic workflows.
        let mut terminating = BTreeSet::new();
        loop {
            let old = terminating.len();
            for s in &self.stages {
                if s.outcomes
                    .values()
                    .any(|v| v.as_ref().is_none_or(|t| terminating.contains(t)))
                {
                    terminating.insert(s.id.clone());
                }
            }
            if terminating.len() == old {
                break;
            }
        }
        require(
            terminating.len() == self.stages.len(),
            "Alguna etapa no tiene un camino hasta el final",
        )
    }
}

#[derive(Debug, Clone, Serialize, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Team {
    pub agents: Vec<Agent>,
    pub orchestrator: Option<Id>,
    pub workflow: Workflow,
}

impl<'de> Deserialize<'de> for Team {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            agents: Vec<Agent>,
            orchestrator: Option<Id>,
            workflow: Workflow,
        }
        let value = Value::deserialize(deserializer)?;
        let legacy: BTreeSet<Id> = value["agents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a.get("kind").is_none())
            .filter_map(|a| serde_json::from_value(a["id"].clone()).ok())
            .collect();
        let wire: Wire = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        let mut team = Team {
            agents: wire.agents,
            orchestrator: wire.orchestrator,
            workflow: wire.workflow,
        };
        team.infer_legacy_agents(&legacy);
        Ok(team)
    }
}

impl Team {
    pub fn infer_legacy_agents(&mut self, legacy: &BTreeSet<Id>) {
        for agent in &mut self.agents {
            if !legacy.contains(&agent.id) {
                continue;
            }
            agent.kind = if self.orchestrator == Some(agent.id) {
                AgentKind::Principal
            } else if self
                .workflow
                .stages
                .iter()
                .any(|s| s.agent == agent.id && s.outcomes.keys().any(|key| key != "done"))
            {
                AgentKind::Reviewer
            } else {
                AgentKind::General
            };
            if agent.kind == AgentKind::Reviewer
                && agent.review_rules.is_empty()
                && let Some(stage) = self.workflow.stages.iter().find(|s| s.agent == agent.id)
            {
                agent.review_rules = stage
                    .outcomes
                    .iter()
                    .filter(|(result, _)| *result != "done")
                    .map(|(result, target)| ReviewRule {
                        result: result.clone(),
                        criterion: format!("Resultado de revisión: {result}"),
                        target: target
                            .as_ref()
                            .and_then(|id| self.workflow.stage(id))
                            .map(|s| ReviewTarget::Agent { agent: s.agent })
                            .unwrap_or(ReviewTarget::Finish),
                    })
                    .collect();
            }
        }
    }

    pub fn validate(&self) -> Result<(), Invalid> {
        require(!self.agents.is_empty(), "Crea al menos un agente")?;
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for agent in &self.agents {
            require(
                ids.insert(agent.id),
                "Identificadores de agentes duplicados",
            )?;
            require(
                !agent.name.trim().is_empty() && names.insert(agent.name.to_lowercase()),
                "Los nombres de agentes deben ser únicos y no vacíos",
            )?;
            require(
                agent.instructions.len() <= 32_000,
                "Instrucciones demasiado largas",
            )?;
        }
        require(
            self.orchestrator.is_some_and(|id| ids.contains(&id)),
            "Elige un orquestador",
        )?;
        self.validate_kinds()?;
        self.workflow.validate(&self.agents)?;
        let mut expected = self.clone();
        expected.rebuild_flow(&self.column_order())?;
        require(
            self.workflow.stages.len() == expected.workflow.stages.len(),
            "Cada agente de trabajo debe tener una sola columna",
        )?;
        require(
            self.workflow.entry == expected.workflow.entry,
            "La entrada debe ser la primera columna de trabajo",
        )?;
        for stage in &expected.workflow.stages {
            require(
                self.workflow
                    .stage(&stage.id)
                    .is_some_and(|s| s.outcomes == stage.outcomes),
                "Las rutas deben coincidir con el orden del kanban y los criterios del revisor",
            )?;
        }
        Ok(())
    }

    /// Rebuild normal routes from column order; direct reviewer destinations retain identity.
    pub fn rebuild_flow(&mut self, order: &[Id]) -> Result<(), Invalid> {
        require(
            self.agents
                .iter()
                .all(|a| a.kind == AgentKind::Reviewer || a.review_rules.is_empty()),
            "Solo los revisores admiten criterios",
        )?;
        let workers: BTreeSet<_> = self
            .agents
            .iter()
            .filter(|a| a.kind != AgentKind::Principal)
            .map(|a| a.id)
            .collect();
        require(
            order.iter().copied().collect::<BTreeSet<_>>() == workers
                && order.len() == workers.len(),
            "El orden debe incluir cada agente de trabajo una vez",
        )?;
        let ids: BTreeMap<_, _> = order
            .iter()
            .map(|id| {
                (
                    *id,
                    self.workflow
                        .stages
                        .iter()
                        .find(|s| s.agent == *id)
                        .map(|s| s.id.clone())
                        .unwrap_or_else(|| format!("agent-{id}")),
                )
            })
            .collect();
        let mut stages = Vec::new();
        for (index, id) in order.iter().enumerate() {
            let agent = self
                .agents
                .iter()
                .find(|a| a.id == *id)
                .ok_or_else(|| Invalid("Agente desconocido".into()))?;
            require(
                agent.kind == AgentKind::Reviewer || agent.review_rules.is_empty(),
                "Solo los revisores admiten criterios",
            )?;
            let next = order.get(index + 1).map(|id| ids[id].clone());
            let mut outcomes = BTreeMap::from([("done".into(), next.clone())]);
            for rule in &agent.review_rules {
                require(
                    !rule.result.trim().is_empty()
                        && rule.result != "done"
                        && !rule.criterion.trim().is_empty(),
                    "Cada criterio necesita un resultado único distinto de done y una descripción",
                )?;
                let target = match rule.target {
                    ReviewTarget::Next => next.clone(),
                    ReviewTarget::Finish => None,
                    ReviewTarget::Agent { agent } => Some(
                        ids.get(&agent)
                            .ok_or_else(|| {
                                Invalid("El destino debe ser un agente del flujo".into())
                            })?
                            .clone(),
                    ),
                };
                require(
                    outcomes.insert(rule.result.clone(), target).is_none(),
                    "Resultados de revisión duplicados",
                )?;
            }
            stages.push(Stage {
                id: ids[id].clone(),
                agent: *id,
                outcomes,
            });
        }
        self.workflow.entry = stages.first().map(|s| s.id.clone()).unwrap_or_default();
        self.workflow.stages = stages;
        if self.workflow.max_visits_per_stage == 0 {
            self.workflow.max_visits_per_stage = 5;
        }
        self.workflow.version += 1;
        Ok(())
    }

    pub fn column_order(&self) -> Vec<Id> {
        let mut order = Vec::new();
        for stage in &self.workflow.stages {
            if !order.contains(&stage.agent) && Some(stage.agent) != self.orchestrator {
                order.push(stage.agent);
            }
        }
        for agent in &self.agents {
            if agent.kind != AgentKind::Principal && !order.contains(&agent.id) {
                order.push(agent.id);
            }
        }
        order
    }

    pub fn validate_kinds(&self) -> Result<(), Invalid> {
        let principals: Vec<_> = self
            .agents
            .iter()
            .filter(|a| a.kind == AgentKind::Principal)
            .collect();
        require(
            principals.len() == 1 && self.orchestrator == Some(principals[0].id),
            "Debe existir un único agente principal",
        )?;
        for agent in &self.agents {
            require(
                agent.kind == AgentKind::Reviewer || agent.review_rules.is_empty(),
                "Solo los revisores admiten criterios",
            )?;
        }
        Ok(())
    }

    pub fn standard(model: Option<String>) -> Self {
        let mut orchestrator = Agent::new("Director", "Orquestador");
        orchestrator.instructions = "Concreta el objetivo con el usuario y crea tareas pequeñas con criterios verificables. Usa krj_create_task cuando el usuario pida trabajo. Coordina; no implementes cambios tú mismo.".into();
        orchestrator.kind = AgentKind::Principal;
        orchestrator.access = Access::ReadOnly;
        let mut implementer = Agent::new("Implementador", "Implementación");
        implementer.instructions = "Implementa el encargo y atiende los hallazgos pendientes. Trabaja únicamente en el worktree de la tarea. Deja un traspaso preciso con las comprobaciones realizadas.".into();
        let mut reviewer = Agent::new("Reviewer", "Revisión");
        reviewer.instructions = "Revisa el cambio y sus criterios. Devuelve done si está listo; changes_requested con hallazgos concretos si necesita correcciones. No corrijas tú el código.".into();
        reviewer.kind = AgentKind::Reviewer;
        reviewer.review_rules.push(ReviewRule {
            result: "changes_requested".into(),
            criterion: "El cambio necesita correcciones para cumplir el encargo".into(),
            target: ReviewTarget::Agent {
                agent: implementer.id,
            },
        });
        reviewer.access = Access::ReadOnly;
        let orch = orchestrator.id;
        let impl_id = implementer.id;
        let review_id = reviewer.id;
        let mut agents = vec![orchestrator, implementer, reviewer];
        for a in &mut agents {
            a.model = model.clone();
        }
        Self {
            agents,
            orchestrator: Some(orch),
            workflow: Workflow {
                version: 1,
                entry: "implementar".into(),
                max_visits_per_stage: 5,
                stages: vec![
                    Stage {
                        id: "implementar".into(),
                        agent: impl_id,
                        outcomes: BTreeMap::from([("done".into(), Some("revisar".into()))]),
                    },
                    Stage {
                        id: "revisar".into(),
                        agent: review_id,
                        outcomes: BTreeMap::from([
                            ("done".into(), None),
                            ("changes_requested".into(), Some("implementar".into())),
                        ]),
                    },
                ],
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Id,
    pub name: String,
    pub path: PathBuf,
    pub team: Team,
    pub created_at: u64,
    #[serde(default)]
    pub last_used_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamTemplate {
    pub id: Id,
    pub name: String,
    pub team: Team,
    pub created_at: u64,
}

impl Project {
    pub fn recent_order(&self) -> u64 {
        if self.last_used_at == 0 {
            self.created_at.saturating_mul(1_000)
        } else {
            self.last_used_at
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskBrief {
    pub title: String,
    pub objective: String,
    pub criteria: Vec<String>,
    pub restrictions: Vec<String>,
    pub references: Vec<String>,
}

impl TaskBrief {
    pub fn validate(&self) -> Result<(), Invalid> {
        require(
            !self.title.trim().is_empty() && self.title.len() <= 240,
            "Título vacío o demasiado largo",
        )?;
        require(
            !self.objective.trim().is_empty() && self.objective.len() <= 16_000,
            "Objetivo vacío o demasiado largo",
        )?;
        require(
            !self.criteria.is_empty() && self.criteria.iter().all(|c| !c.trim().is_empty()),
            "Define criterios de finalización",
        )?;
        require(
            serde_json::to_vec(self).map_or(usize::MAX, |v| v.len()) <= 32_000,
            "Encargo demasiado largo",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Waiting,
    Starting,
    Running,
    Blocked,
    Completed,
    Cancelled,
}

impl TaskStatus {
    pub fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "En cola",
            Self::Starting => "Preparando",
            Self::Running => "En curso",
            Self::Blocked => "Bloqueada",
            Self::Completed => "Completada",
            Self::Cancelled => "Cancelada",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub id: String,
    pub reference: String,
    pub problem: String,
    pub requested_change: String,
    pub criterion: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub description: String,
    pub result: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub result: String,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub artifacts: Vec<String>,
    pub checks: Vec<Check>,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delivery {
    pub run: Id,
    pub stage: String,
    pub attempt: u32,
    pub agent: Id,
    pub at: u64,
    pub handoff: Handoff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: Id,
    pub number: u64,
    pub project: Id,
    /// Orchestrator turn that created this task; absent in older stored tasks.
    #[serde(default)]
    pub origin_run: Option<Id>,
    pub brief: TaskBrief,
    pub workflow: Workflow,
    pub stage: String,
    pub status: TaskStatus,
    pub visits: BTreeMap<String, u32>,
    pub deliveries: Vec<Delivery>,
    pub run: Option<Id>,
    pub worktree: Option<PathBuf>,
    pub branch: String,
    pub base: Option<String>,
    pub error: Option<String>,
    pub created_at: u64,
}

impl Task {
    pub fn agent(&self) -> Option<Id> {
        self.workflow.stage(&self.stage).map(|s| s.agent)
    }
    pub fn start(&mut self, run: Id) -> Result<(), Invalid> {
        require(
            self.status == TaskStatus::Waiting,
            "La tarea no está en cola",
        )?;
        let count = self.visits.entry(self.stage.clone()).or_default();
        require(
            *count < self.workflow.max_visits_per_stage,
            "Límite de visitas alcanzado; requiere una decisión",
        )?;
        *count += 1;
        self.run = Some(run);
        self.status = TaskStatus::Starting;
        self.error = None;
        Ok(())
    }
    pub fn finish(&mut self, run: Id, agent: Id, handoff: Handoff) -> Result<(), Invalid> {
        require(
            self.run == Some(run) && self.status.active(),
            "Resultado duplicado o de una ejecución anterior",
        )?;
        require(
            self.agent() == Some(agent),
            "El resultado no pertenece al agente asignado",
        )?;
        let stage = self
            .workflow
            .stage(&self.stage)
            .ok_or_else(|| Invalid("Etapa desconocida".into()))?;
        let target = stage
            .outcomes
            .get(&handoff.result)
            .ok_or_else(|| Invalid(format!("Resultado no permitido: {}", handoff.result)))?
            .clone();
        require(
            !handoff.summary.trim().is_empty(),
            "El traspaso necesita un resumen",
        )?;
        self.deliveries.push(Delivery {
            run,
            stage: self.stage.clone(),
            attempt: *self.visits.get(&self.stage).unwrap_or(&0),
            agent,
            at: now(),
            handoff,
        });
        self.run = None;
        let has_blockers = self
            .deliveries
            .last()
            .is_some_and(|d| !d.handoff.blockers.is_empty());
        if has_blockers {
            self.status = TaskStatus::Blocked;
            self.error = Some("El agente ha comunicado bloqueos; revisa el traspaso".into());
        } else if let Some(target) = target {
            self.stage = target;
            self.status = TaskStatus::Waiting;
        } else {
            self.status = TaskStatus::Completed;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Usage {
    pub last: i64,
    pub total: i64,
    pub cached: i64,
    pub window: Option<i64>,
}
impl Usage {
    pub fn context_percent(&self) -> Option<f64> {
        self.window
            .filter(|w| *w > 0)
            .map(|w| (self.last.max(0) as f64 / w as f64 * 100.0).clamp(0.0, 100.0))
    }
    pub fn renew(&self) -> bool {
        self.context_percent().is_some_and(|p| p > 50.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub agent: Id,
    pub thread: String,
    pub fingerprint: String,
    pub usage: Usage,
    pub task: Option<Id>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: Id,
    pub project: Id,
    pub agent: Id,
    pub task: Option<Id>,
    pub thread: Option<String>,
    pub turn: Option<String>,
    pub started_at: u64,
    pub effective_model: Option<String>,
    pub effective_sandbox: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Starting,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub run: Run,
    pub status: RunStatus,
    pub finished_at: Option<u64>,
    pub error: Option<String>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct State {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub templates: Vec<TeamTemplate>,
    pub tasks: Vec<Task>,
    pub sessions: Vec<Session>,
    pub runs: Vec<Run>,
    pub paused: bool,
    pub next_task: u64,
    #[serde(default)]
    pub finished_turns: BTreeSet<String>,
}

impl State {
    pub fn project(&self, id: Id) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }
    pub fn busy(&self, project: Id, agent: Id) -> bool {
        self.runs
            .iter()
            .any(|r| r.project == project && r.agent == agent)
    }
    pub fn recover(&mut self) {
        for task in &mut self.tasks {
            if task.status.active() {
                task.status = TaskStatus::Blocked;
                task.run = None;
                task.error = Some("El motor se reinició durante la ejecución. Inspecciona el trabajo antes de reintentar.".into());
            }
        }
        self.runs.clear();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub agent: Id,
    pub role: String,
    pub text: String,
    pub at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub is_default: bool,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub supported_reasoning_efforts: Vec<ReasoningEffort>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningEffort {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Quota {
    pub minutes: u64,
    pub used: f64,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub project: Id,
    pub agent: Id,
    pub method: String,
    pub description: String,
    #[serde(default)]
    pub human_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct View {
    pub state: State,
    pub models: Vec<Model>,
    pub quotas: Vec<Quota>,
    pub approvals: Vec<Approval>,
    pub messages: Vec<Message>,
    pub codex_status: String,
    pub codex_version: String,
}

pub fn task_schema() -> Value {
    json!({"type":"object","properties":{
        "title":{"type":"string"},"objective":{"type":"string"},
        "criteria":{"type":"array","items":{"type":"string"}},
        "restrictions":{"type":"array","items":{"type":"string"}},
        "references":{"type":"array","items":{"type":"string"}}
    },"required":["title","objective","criteria","restrictions","references"],"additionalProperties":false})
}

pub fn handoff_schema(stage: &Stage) -> Value {
    json!({"type":"object","properties":{
        "result":{"type":"string","enum":stage.outcomes.keys().collect::<Vec<_>>()},
        "summary":{"type":"string"},
        "findings":{"type":"array","items":{"type":"object","properties":{
            "id":{"type":"string"},"reference":{"type":"string"},"problem":{"type":"string"},"requested_change":{"type":"string"},"criterion":{"type":"string"}
        },"required":["id","reference","problem","requested_change","criterion"],"additionalProperties":false}},
        "artifacts":{"type":"array","items":{"type":"string"}},
        "checks":{"type":"array","items":{"type":"object","properties":{"description":{"type":"string"},"result":{"type":"string"}},"required":["description","result"],"additionalProperties":false}},
        "blockers":{"type":"array","items":{"type":"string"}}
    },"required":["result","summary","findings","artifacts","checks","blockers"],"additionalProperties":false})
}
