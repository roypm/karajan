use anyhow::Result;
use karajan::{domain::*, store::Store};
use serde_json::json;
use std::collections::BTreeMap;

fn task(team: &Team) -> Task {
    let id = Id::new_v4();
    Task {
        id,
        number: 1,
        project: Id::new_v4(),
        origin_run: None,
        brief: TaskBrief {
            title: "Cambio".into(),
            objective: "Objetivo".into(),
            criteria: vec!["Criterio".into()],
            restrictions: vec![],
            references: vec![],
        },
        workflow: team.workflow.clone(),
        stage: team.workflow.entry.clone(),
        status: TaskStatus::Waiting,
        visits: BTreeMap::new(),
        deliveries: vec![],
        run: None,
        worktree: None,
        branch: format!("krj/task/{id}"),
        base: None,
        error: None,
        created_at: now(),
    }
}
fn handoff(result: &str) -> Handoff {
    Handoff {
        result: result.into(),
        summary: "Resultado verificable".into(),
        findings: vec![],
        artifacts: vec![],
        checks: vec![],
        blockers: vec![],
    }
}

#[test]
fn review_returns_same_task_and_rejects_duplicate_delivery() -> Result<()> {
    let team = Team::standard(None);
    team.validate()?;
    let mut t = task(&team);
    let id = t.id;
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    t.finish(run, agent, handoff("done"))?;
    assert_eq!(t.stage, "revisar");
    assert_eq!(t.status, TaskStatus::Waiting);
    assert!(t.finish(run, agent, handoff("done")).is_err());
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    t.finish(run, agent, handoff("changes_requested"))?;
    assert_eq!(t.id, id);
    assert_eq!(t.stage, "implementar");
    assert_eq!(t.deliveries.len(), 2);
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    assert_eq!(t.visits["implementar"], 2);
    t.finish(run, agent, handoff("done"))?;
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    t.finish(run, agent, handoff("done"))?;
    assert_eq!(t.status, TaskStatus::Completed);
    Ok(())
}

#[test]
fn invalid_outcomes_and_wrong_agent_cannot_advance() -> Result<()> {
    let mut t = task(&Team::standard(None));
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    assert!(t.finish(run, agent, handoff("made_up")).is_err());
    assert!(t.finish(run, Id::new_v4(), handoff("done")).is_err());
    assert_eq!(t.stage, "implementar");
    assert!(t.deliveries.is_empty());
    Ok(())
}

#[test]
fn blocking_handoff_does_not_finish_the_task() -> Result<()> {
    let mut t = task(&Team::standard(None));
    let run = Id::new_v4();
    let agent = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
    t.start(run)?;
    let mut h = handoff("done");
    h.blockers.push("Falta una decisión".into());
    t.finish(run, agent, h)?;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert_eq!(t.stage, "implementar");
    assert!(t.run.is_none());
    Ok(())
}

#[test]
fn visit_limit_stops_unbounded_loops() -> Result<()> {
    let mut team = Team::standard(None);
    team.workflow.max_visits_per_stage = 1;
    let mut t = task(&team);
    for outcome in ["done", "changes_requested"] {
        let r = Id::new_v4();
        let a = t.agent().ok_or_else(|| anyhow::anyhow!("Agente"))?;
        t.start(r)?;
        t.finish(r, a, handoff(outcome))?;
    }
    assert!(t.start(Id::new_v4()).is_err());
    assert!(t.run.is_none());
    Ok(())
}

#[test]
fn workflow_rejects_unknown_unreachable_and_nonterminating_routes() {
    let mut team = Team::standard(None);
    team.workflow.stages[0]
        .outcomes
        .insert("oops".into(), Some("missing".into()));
    assert!(team.validate().is_err());
    let mut team = Team::standard(None);
    team.workflow.stages[0].outcomes.insert("done".into(), None);
    assert!(team.validate().is_err());
    let mut team = Team::standard(None);
    team.workflow.stages[1]
        .outcomes
        .insert("done".into(), Some("implementar".into()));
    assert!(team.validate().is_err());
}

#[test]
fn context_uses_last_request_not_accumulated_tokens() {
    let usage = Usage {
        last: 400,
        total: 9_000,
        cached: 300,
        window: Some(1_000),
    };
    assert_eq!(usage.context_percent(), Some(40.0));
    assert!(!usage.renew());
    assert!(
        Usage {
            last: 501,
            ..usage.clone()
        }
        .renew()
    );
    assert!(
        !Usage {
            last: 500,
            ..usage.clone()
        }
        .renew()
    );
    assert_eq!(
        Usage {
            window: None,
            ..usage
        }
        .context_percent(),
        None
    );
}

#[test]
fn persistence_and_tool_acknowledgment_are_atomic() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("state.db");
    let mut store = Store::open(&path)?;
    let state = State {
        next_task: 1,
        ..State::default()
    };
    store.save_tool_result(&state, "call-1", &json!({"task":1}))?;
    assert_eq!(store.tool_result("call-1")?, Some(json!({"task":1})));
    let changed = State {
        next_task: 2,
        ..state
    };
    assert!(
        store
            .save_tool_result(&changed, "call-1", &json!({"task":2}))
            .is_err()
    );
    drop(store);
    let store = Store::open(&path)?;
    assert_eq!(store.load()?.next_task, 1);
    Ok(())
}

#[test]
fn restart_blocks_interrupted_work_instead_of_running_it_twice() -> Result<()> {
    let mut t = task(&Team::standard(None));
    t.start(Id::new_v4())?;
    let mut state = State {
        tasks: vec![t],
        ..State::default()
    };
    state.recover();
    assert_eq!(state.tasks[0].status, TaskStatus::Blocked);
    assert!(state.tasks[0].run.is_none());
    assert!(state.runs.is_empty());
    Ok(())
}

#[test]
fn automation_example_is_valid_and_roundtrips_agent_identities() -> Result<()> {
    use karajan::automation::TeamSpec;
    let mut spec: TeamSpec = serde_json::from_str(include_str!("../examples/team.json"))?;
    spec.agents[1].reasoning_effort = Some("xhigh".into());
    let team = spec.resolve(&Team::default())?;
    team.validate()?;
    assert_eq!(team.agents[1].reasoning_effort.as_deref(), Some("xhigh"));
    let editable = TeamSpec::from_team(&team);
    let updated = editable.resolve(&team)?;
    assert_eq!(team.orchestrator, updated.orchestrator);
    assert_eq!(
        team.agents.iter().map(|a| a.id).collect::<Vec<_>>(),
        updated.agents.iter().map(|a| a.id).collect::<Vec<_>>()
    );
    assert_eq!(updated.agents[1].reasoning_effort.as_deref(), Some("xhigh"));
    Ok(())
}

#[test]
fn kanban_order_preserves_direct_routes_and_resolves_next() -> Result<()> {
    let mut team = Team::standard(None);
    let implementer = team.agents[1].id;
    let reviewer = team.agents[2].id;
    let mut audit = Agent::new("Auditor", "Auditoría");
    audit.kind = AgentKind::Reviewer;
    let auditor = audit.id;
    team.agents.push(audit);
    team.agents[2].review_rules.push(ReviewRule {
        result: "approved".into(),
        criterion: "Cumple el encargo".into(),
        target: ReviewTarget::Next,
    });
    team.rebuild_flow(&[implementer, reviewer, auditor])?;
    team.validate()?;
    assert_eq!(
        team.workflow.stages[1].outcomes["approved"],
        Some(team.workflow.stages[2].id.clone())
    );
    team.rebuild_flow(&[reviewer, auditor, implementer])?;
    team.validate()?;
    assert_eq!(
        team.workflow.stages[0].outcomes["changes_requested"],
        Some(team.workflow.stages[2].id.clone())
    );
    assert_eq!(
        team.workflow.stages[0].outcomes["approved"],
        Some(team.workflow.stages[1].id.clone())
    );
    assert_eq!(team.workflow.stages[2].outcomes["done"], None);
    assert!(
        team.rebuild_flow(&[reviewer, reviewer, implementer])
            .is_err()
    );
    team.agents[1].review_rules = team.agents[2].review_rules.clone();
    assert!(
        team.rebuild_flow(&[reviewer, auditor, implementer])
            .is_err()
    );
    Ok(())
}

#[test]
fn legacy_teams_keep_identities_and_review_destinations() -> Result<()> {
    let original = Team::standard(None);
    let mut legacy = serde_json::to_value(&original)?;
    for agent in legacy["agents"]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("Agents"))?
    {
        let fields = agent
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("Agent"))?;
        fields.remove("kind");
        fields.remove("review_rules");
    }
    let restored: Team = serde_json::from_value(legacy)?;
    restored.validate()?;
    assert_eq!(restored.orchestrator, original.orchestrator);
    assert_eq!(restored.agents[0].kind, AgentKind::Principal);
    assert_eq!(restored.agents[1].kind, AgentKind::General);
    assert_eq!(restored.agents[2].kind, AgentKind::Reviewer);
    assert_eq!(
        restored.agents[2].review_rules[0].target,
        ReviewTarget::Agent {
            agent: original.agents[1].id
        }
    );
    Ok(())
}

#[test]
fn named_review_rules_configure_without_a_manual_workflow() -> Result<()> {
    use karajan::automation::TeamSpec;
    let mut value = serde_json::to_value(TeamSpec::from_team(&Team::standard(None)))?;
    value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("Team"))?
        .remove("workflow");
    for agent in value["agents"]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("Agents"))?
    {
        agent["id"] = serde_json::Value::Null;
    }
    let spec: TeamSpec = serde_json::from_value(value.clone())?;
    let team = spec.resolve(&Team::default())?;
    team.validate()?;
    assert_eq!(
        team.agents[2].review_rules[0].target,
        ReviewTarget::Agent {
            agent: team.agents[1].id
        }
    );
    value["agents"][1]["kind"] = json!("principal");
    assert!(
        serde_json::from_value::<TeamSpec>(value)?
            .resolve(&Team::default())
            .is_err()
    );
    Ok(())
}
