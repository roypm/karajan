//! Public automation contracts. They describe the same operations used by the TUI.
use crate::{
    domain::*,
    ipc::{Command, Response},
};
use anyhow::{Context, Result};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

pub const API_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewTargetSpec {
    Next,
    Agent { agent: String },
    Finish,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRuleSpec {
    pub result: String,
    pub criterion: String,
    pub target: ReviewTargetSpec,
}

impl ReviewRuleSpec {
    fn resolve(self, team: &Team) -> Result<ReviewRule> {
        Ok(ReviewRule {
            result: self.result,
            criterion: self.criterion,
            target: match self.target {
                ReviewTargetSpec::Next => ReviewTarget::Next,
                ReviewTargetSpec::Finish => ReviewTarget::Finish,
                ReviewTargetSpec::Agent { agent } => ReviewTarget::Agent {
                    agent: team
                        .agents
                        .iter()
                        .find(|a| a.name.eq_ignore_ascii_case(&agent))
                        .context("Agente de destino desconocido")?
                        .id,
                },
            },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSpec {
    /// Omit for a new agent; use its current name to preserve its identity.
    pub id: Option<Id>,
    pub name: String,
    #[serde(default)]
    pub kind: Option<AgentKind>,
    #[serde(default)]
    pub review_rules: Vec<ReviewRuleSpec>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub instructions: String,
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub approval: ApprovalPolicy,
}

impl AgentSpec {
    pub fn resolve(self, existing: &Team) -> Result<Agent> {
        let previous = match self.id {
            Some(id) => Some(
                existing
                    .agents
                    .iter()
                    .find(|a| a.id == id)
                    .context("El ID del agente no pertenece a este proyecto")?,
            ),
            None => existing
                .agents
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&self.name)),
        };
        anyhow::ensure!(
            !self.name.trim().is_empty() && self.name.len() <= 240,
            "Nombre de agente vacío o demasiado largo"
        );
        anyhow::ensure!(
            self.instructions.len() <= 32_000,
            "Instrucciones demasiado largas"
        );
        Ok(Agent {
            kind: self.kind.or(previous.map(|a| a.kind)).unwrap_or_default(),
            review_rules: self
                .review_rules
                .into_iter()
                .map(|r| r.resolve(existing))
                .collect::<Result<_>>()?,
            id: previous.map(|a| a.id).unwrap_or_else(Id::new_v4),
            name: self.name,
            role: self.role,
            instructions: self.instructions,
            model: self.model,
            reasoning_effort: self.reasoning_effort,
            access: self.access,
            approval: self.approval,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StageSpec {
    pub id: String,
    /// Agent name in this configuration, not a generated UUID.
    pub agent: String,
    /// Map an outcome to a stage ID; null means finish.
    pub outcomes: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSpec {
    pub entry: String,
    pub stages: Vec<StageSpec>,
    #[serde(default = "default_visits")]
    pub max_visits_per_stage: u32,
}
fn default_visits() -> u32 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamSpec {
    pub agents: Vec<AgentSpec>,
    pub orchestrator: String,
    #[serde(default)]
    pub workflow: Option<WorkflowSpec>,
}

impl TeamSpec {
    pub fn from_team(team: &Team) -> Self {
        Self {
            agents: team
                .agents
                .iter()
                .map(|a| AgentSpec {
                    id: Some(a.id),
                    name: a.name.clone(),
                    kind: Some(a.kind),
                    review_rules: a
                        .review_rules
                        .iter()
                        .map(|r| ReviewRuleSpec {
                            result: r.result.clone(),
                            criterion: r.criterion.clone(),
                            target: match r.target {
                                ReviewTarget::Next => ReviewTargetSpec::Next,
                                ReviewTarget::Finish => ReviewTargetSpec::Finish,
                                ReviewTarget::Agent { agent } => ReviewTargetSpec::Agent {
                                    agent: team
                                        .agents
                                        .iter()
                                        .find(|a| a.id == agent)
                                        .map(|a| a.name.clone())
                                        .unwrap_or_else(|| agent.to_string()),
                                },
                            },
                        })
                        .collect(),
                    role: a.role.clone(),
                    instructions: a.instructions.clone(),
                    model: a.model.clone(),
                    reasoning_effort: a.reasoning_effort.clone(),
                    access: a.access,
                    approval: a.approval,
                })
                .collect(),
            orchestrator: team
                .orchestrator
                .and_then(|id| team.agents.iter().find(|a| a.id == id))
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            workflow: Some(WorkflowSpec {
                entry: team.workflow.entry.clone(),
                max_visits_per_stage: team.workflow.max_visits_per_stage,
                stages: team
                    .workflow
                    .stages
                    .iter()
                    .map(|s| StageSpec {
                        id: s.id.clone(),
                        agent: team
                            .agents
                            .iter()
                            .find(|a| a.id == s.agent)
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| s.agent.to_string()),
                        outcomes: s.outcomes.clone(),
                    })
                    .collect(),
            }),
        }
    }
    pub fn resolve(self, existing: &Team) -> Result<Team> {
        let legacy_names: Vec<_> = self
            .agents
            .iter()
            .filter(|a| a.kind.is_none())
            .map(|a| a.name.to_lowercase())
            .collect();
        let rules: Vec<_> = self
            .agents
            .iter()
            .map(|a| (a.name.clone(), a.review_rules.clone()))
            .collect();
        let agents: Vec<_> = self
            .agents
            .into_iter()
            .map(|mut a| {
                a.review_rules.clear();
                a.resolve(existing)
            })
            .collect::<Result<_>>()?;
        let names: HashMap<_, _> = agents
            .iter()
            .map(|a| (a.name.to_lowercase(), a.id))
            .collect();
        let orchestrator = names
            .get(&self.orchestrator.to_lowercase())
            .copied()
            .context("No existe el orquestador indicado")?;
        let has_workflow = self.workflow.is_some();
        let workflow = self.workflow.unwrap_or(WorkflowSpec {
            entry: String::new(),
            stages: vec![],
            max_visits_per_stage: 5,
        });
        let stages = workflow
            .stages
            .into_iter()
            .map(|s| {
                Ok(Stage {
                    id: s.id,
                    agent: *names
                        .get(&s.agent.to_lowercase())
                        .context("Una etapa referencia un agente desconocido")?,
                    outcomes: s.outcomes,
                })
            })
            .collect::<Result<_>>()?;
        let mut team = Team {
            agents,
            orchestrator: Some(orchestrator),
            workflow: Workflow {
                version: existing.workflow.version + 1,
                entry: workflow.entry,
                stages,
                max_visits_per_stage: workflow.max_visits_per_stage,
            },
        };
        for (name, rules) in rules {
            let resolved = rules
                .into_iter()
                .map(|r| r.resolve(&team))
                .collect::<Result<Vec<_>>>()?;
            team.agents
                .iter_mut()
                .find(|a| a.name == name)
                .context("Agente de configuración desconocido")?
                .review_rules = resolved;
        }
        let legacy = team
            .agents
            .iter()
            .filter(|a| legacy_names.contains(&a.name.to_lowercase()))
            .map(|a| a.id)
            .collect();
        team.infer_legacy_agents(&legacy);
        team.validate_kinds()?;
        if has_workflow {
            team.workflow.validate(&team.agents)?;
        }
        let order = team.column_order();
        team.rebuild_flow(&order)?;
        team.validate()?;
        Ok(team)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSpec {
    pub path: PathBuf,
    pub name: Option<String>,
    /// Omit to register a project without an orchestration yet.
    pub team: Option<TeamSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    pub api_version: u32,
    pub operation: Command,
}

impl ApiRequest {
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.api_version == API_VERSION,
            "Versión de API no compatible: {}; se admite {}",
            self.api_version,
            API_VERSION
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ApiResponse {
    pub api_version: u32,
    pub ok: bool,
    pub data: Option<Value>,
    pub error: Option<ApiError>,
}

impl ApiResponse {
    pub fn success(value: Value) -> Self {
        Self {
            api_version: API_VERSION,
            ok: true,
            data: Some(value),
            error: None,
        }
    }
    pub fn error(code: &str, message: impl Into<String>) -> Self {
        Self {
            api_version: API_VERSION,
            ok: false,
            data: None,
            error: Some(ApiError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
    pub fn from_response(response: Response) -> Self {
        if !response.ok {
            return Self::error(
                response.error_code.as_deref().unwrap_or("operation_failed"),
                response.message,
            );
        }
        Self::success(
            response
                .value
                .or_else(|| response.view.and_then(|v| serde_json::to_value(v).ok()))
                .unwrap_or_else(|| json!({"message":response.message})),
        )
    }
}

pub fn schemas() -> Value {
    json!({"api_version":API_VERSION,"request":schema_for!(ApiRequest),"response":schema_for!(ApiResponse),"configuration":schema_for!(TeamSpec),"project":schema_for!(ProjectSpec),"agent":schema_for!(AgentSpec)})
}

pub fn capabilities() -> Value {
    let schema = serde_json::to_value(schema_for!(Command)).unwrap_or(Value::Null);
    let commands = schema["oneOf"]
        .as_array()
        .or_else(|| schema["anyOf"].as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item["properties"]["command"]["const"]
                        .as_str()
                        .or_else(|| item["properties"]["command"]["enum"][0].as_str())
                })
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({"api_version":API_VERSION,"karajan_version":env!("CARGO_PKG_VERSION"),"operations":commands,"entry_points":{"discovery":"krj capabilities","schemas":"krj schema","execute":"krj api --file -","configure":"krj configure <project> --file -","orchestrate":"krj orchestrate <project> --message-file - --request-id <unique-key>","follow":"krj wait <run-id> --timeout 30"},"non_interactive":true,"tui_required":false,"not_implemented":["isolated_agent_skills","codex_update","automatic_branch_integration","agent_to_agent_queries"],"approval_scope":"Only approvals exposed by the effective Codex policy can be decided; mandatory human checkpoints remain human-only."})
}
