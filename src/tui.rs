use crate::{
    domain::*,
    ipc::{self, Command, Paths},
};
use anyhow::{Context, Result};
use crossterm::{
    event::{self, Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
};
use futures_util::StreamExt;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::sync::{mpsc, watch};

const ACCENT: Color = Color::Rgb(106, 211, 202);
const MUTED: Color = Color::Rgb(144, 154, 177);
const BG: Color = Color::Rgb(17, 21, 30);
const AGENT_NAME: usize = 0;
const AGENT_KIND: usize = 1;
const AGENT_MODEL: usize = 2;
const AGENT_REASONING: usize = 3;
const AGENT_ACCESS: usize = 4;
const AGENT_APPROVAL: usize = 5;
const AGENT_INSTRUCTIONS: usize = 6;
const AGENT_CRITERIA: usize = 7;

#[derive(Default, Clone)]
struct Input {
    text: String,
    cursor: usize,
}
impl Input {
    fn new(text: String) -> Self {
        let cursor = text.len();
        Self { text, cursor }
    }
    fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }
    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(&c.to_string())
            }
            KeyCode::Left => {
                if let Some((i, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.cursor = i;
                }
            }
            KeyCode::Right => {
                if let Some(c) = self.text[self.cursor..].chars().next() {
                    self.cursor += c.len_utf8();
                }
            }
            KeyCode::Backspace => {
                if let Some((i, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.text.drain(i..self.cursor);
                    self.cursor = i;
                }
            }
            KeyCode::Delete => {
                if let Some(c) = self.text[self.cursor..].chars().next() {
                    self.text.drain(self.cursor..self.cursor + c.len_utf8());
                }
            }
            KeyCode::Up | KeyCode::Down => {
                let line_start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                let column = self.text[line_start..self.cursor].chars().count();
                let target = if key.code == KeyCode::Up {
                    line_start
                        .checked_sub(1)
                        .map(|end| (self.text[..end].rfind('\n').map_or(0, |i| i + 1), end))
                } else {
                    self.text[self.cursor..].find('\n').map(|offset| {
                        let start = self.cursor + offset + 1;
                        (
                            start,
                            self.text[start..]
                                .find('\n')
                                .map_or(self.text.len(), |i| start + i),
                        )
                    })
                };
                if let Some((start, end)) = target {
                    self.cursor = start
                        + self.text[start..end]
                            .char_indices()
                            .nth(column)
                            .map_or(end - start, |(i, _)| i);
                }
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Enter => self.insert("\n"),
            _ => {}
        }
    }
    fn value(&self, focused: bool) -> String {
        if focused {
            self.display()
        } else {
            self.text.clone()
        }
    }
    fn display(&self) -> String {
        format!(
            "{}▏{}",
            &self.text[..self.cursor],
            &self.text[self.cursor..]
        )
    }
}

#[derive(PartialEq, Eq)]
enum Screen {
    Projects,
    Main,
}

#[derive(Clone)]
struct AgentForm {
    agent: Agent,
    fields: [Input; 2],
    field: usize,
    orchestrator: bool,
    role_follows_kind: bool,
}
impl AgentForm {
    fn new(mut agent: Agent, orchestrator: bool) -> Self {
        if orchestrator {
            agent.kind = AgentKind::Principal;
        }
        let role_follows_kind = agent.role.trim().is_empty() || agent.role == agent.kind.label();
        if agent.role.trim().is_empty() {
            agent.role = agent.kind.label().into();
        }
        Self {
            fields: [
                Input::new(agent.name.clone()),
                Input::new(agent.instructions.clone()),
            ],
            agent,
            field: 0,
            orchestrator,
            role_follows_kind,
        }
    }
    fn finish(mut self) -> Agent {
        self.agent.name = self.fields[AGENT_NAME].text.trim().into();
        self.agent.instructions = self.fields[1].text.clone();
        if self.role_follows_kind {
            self.agent.role = self.agent.kind.label().into();
        }
        self.agent
    }

    fn field_count(&self) -> usize {
        if self.agent.kind == AgentKind::Reviewer {
            AGENT_CRITERIA + 1
        } else {
            AGENT_CRITERIA
        }
    }
}

#[derive(Clone, Copy)]
enum BoardAction {
    Standard,
    Template,
    Scratch,
    AddAgent,
    SaveTemplate,
}
impl BoardAction {
    fn label(self) -> &'static str {
        match self {
            Self::Standard => "Equipo base",
            Self::Template => "Desde plantilla",
            Self::Scratch => "Desde cero",
            Self::AddAgent => "Añadir agente",
            Self::SaveTemplate => "Guardar plantilla",
        }
    }
}

enum Modal {
    BoardOptions(usize),
    AddProject {
        path: Input,
        project_name: Input,
        field: usize,
    },
    TemplateName(Input),
    TemplateSelect(usize),
    Agent(Box<AgentForm>),
    Rules(Box<AgentForm>, usize),
    Rule {
        form: Box<AgentForm>,
        index: usize,
        result: String,
        criterion: Input,
        target: ReviewTarget,
        field: usize,
    },
    Approvals(usize),
    Task(Id, u16),
}

struct Ui {
    view: View,
    screen: Screen,
    project: Option<Id>,
    project_index: usize,
    cwd: Option<PathBuf>,
    project_selection_initialized: bool,
    sidebar: usize,
    board_action_index: usize,
    task_index: usize,
    content_focus: bool,
    writing: bool,
    input: Input,
    input_agent: Option<Id>,
    drafts: BTreeMap<Id, Input>,
    scroll: u16,
    modal: Option<Modal>,
    notice: String,
    board_index: usize,
    pending_board_agent: Option<Id>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            view: View::default(),
            screen: Screen::Projects,
            project: None,
            project_index: 0,
            cwd: std::env::current_dir()
                .ok()
                .and_then(|path| path.canonicalize().ok()),
            project_selection_initialized: false,
            sidebar: 0,
            board_action_index: 0,
            task_index: 0,
            content_focus: false,
            writing: false,
            input: Input::default(),
            input_agent: None,
            drafts: BTreeMap::new(),
            scroll: 0,
            modal: None,
            notice: "Conectando al motor de Karajan…".into(),
            board_index: 0,
            pending_board_agent: None,
        }
    }
}

impl Ui {
    fn apply_view(&mut self, mut view: View) {
        let tool = self.tool_index();
        let task = if self.sidebar == 0 {
            self.board_agents()
                .get(self.board_index)
                .and_then(|id| self.board_tasks(*id).get(self.task_index).map(|t| t.id))
        } else if tool == Some(0) {
            self.tasks().get(self.task_index).map(|t| t.id)
        } else {
            None
        };
        let agent = self.selected_agent();
        let board_agent = self
            .pending_board_agent
            .take()
            .or_else(|| self.board_agents().get(self.board_index).copied());
        let selected = self
            .view
            .state
            .projects
            .get(self.project_index)
            .map(|p| p.id);
        let had_current_project = self.cwd.as_ref().is_some_and(|cwd| {
            self.view
                .state
                .projects
                .iter()
                .any(|p| cwd.starts_with(&p.path))
        });
        let current = self.cwd.as_ref().and_then(|cwd| {
            view.state
                .projects
                .iter()
                .filter(|p| cwd.starts_with(&p.path))
                .max_by_key(|p| p.path.components().count())
                .map(|p| p.id)
        });
        view.state.projects.sort_by(|a, b| {
            let a_current = Some(a.id) == current;
            let b_current = Some(b.id) == current;
            b_current.cmp(&a_current).then_with(|| {
                b.recent_order()
                    .cmp(&a.recent_order())
                    .then_with(|| a.name.cmp(&b.name))
            })
        });
        if !self.project_selection_initialized {
            self.project_index = current
                .and_then(|id| view.state.projects.iter().position(|p| p.id == id))
                .unwrap_or(0);
            self.project_selection_initialized = true;
        } else if !had_current_project && let Some(current) = current {
            self.project_index = view
                .state
                .projects
                .iter()
                .position(|p| p.id == current)
                .unwrap_or(0);
        } else if let Some(selected) = selected {
            self.project_index = view
                .state
                .projects
                .iter()
                .position(|p| p.id == selected)
                .unwrap_or(0);
        } else {
            self.project_index = 0;
        }
        self.view = view;
        if let Some(tool) = tool {
            self.sidebar = self.project().map_or(0, |p| p.team.agents.len()) + 1 + tool;
        } else if let Some(agent) = agent {
            self.sidebar = self
                .project()
                .and_then(|p| p.team.agents.iter().position(|a| a.id == agent))
                .map_or(0, |index| index + 1);
        }
        if let Some(agent) = board_agent {
            self.board_index = self
                .board_agents()
                .iter()
                .position(|id| *id == agent)
                .unwrap_or(0);
        }
        let tasks = if self.sidebar == 0 {
            self.board_agents()
                .get(self.board_index)
                .map(|id| self.board_tasks(*id))
                .unwrap_or_default()
        } else {
            self.tasks()
        };
        self.task_index = task
            .and_then(|id| tasks.iter().position(|t| t.id == id))
            .unwrap_or(self.task_index)
            .min(tasks.len().saturating_sub(1));
    }

    fn project(&self) -> Option<&Project> {
        self.project.and_then(|id| self.view.state.project(id))
    }
    fn selected_agent(&self) -> Option<Id> {
        self.project().and_then(|p| {
            self.sidebar
                .checked_sub(1)
                .and_then(|i| p.team.agents.get(i))
                .map(|a| a.id)
        })
    }
    /// One source for the edit shortcut and its contextual hint.
    fn editable_agent(&self) -> Option<Id> {
        if self.screen != Screen::Main || self.writing || self.modal.is_some() {
            return None;
        }
        let agent = if self.sidebar == 0 {
            if !self.content_focus {
                return None;
            }
            self.board_agents().get(self.board_index).copied()
        } else {
            self.selected_agent()
        }?;
        self.project()?
            .team
            .agents
            .iter()
            .find(|a| a.id == agent)
            .map(|a| a.id)
    }

    fn move_sidebar(&mut self, down: bool) {
        let count = self.project().map_or(0, |p| p.team.agents.len());
        let order: Vec<_> = [0, count + 1, count + 2]
            .into_iter()
            .chain(1..=count)
            .collect();
        let index = order.iter().position(|i| *i == self.sidebar).unwrap_or(0);
        let next = if down {
            (index + 1).min(order.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        self.sidebar = order[next];
        self.draft_for_selected_agent();
    }
    fn tool_index(&self) -> Option<usize> {
        self.sidebar
            .checked_sub(self.project().map_or(0, |p| p.team.agents.len()) + 1)
    }
    fn edit_agent(&mut self, id: Id) {
        if let Some(project) = self.project()
            && let Some(agent) = project.team.agents.iter().find(|a| a.id == id)
        {
            self.modal = Some(Modal::Agent(Box::new(AgentForm::new(
                agent.clone(),
                project.team.orchestrator == Some(id),
            ))));
        }
    }
    fn board_agents(&self) -> Vec<Id> {
        self.project()
            .map(|p| {
                p.team
                    .orchestrator
                    .into_iter()
                    .chain(p.team.column_order())
                    .collect()
            })
            .unwrap_or_default()
    }
    fn board_tasks(&self, agent: Id) -> Vec<&Task> {
        self.tasks()
            .into_iter()
            .filter(|task| {
                !matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled)
                    && self.card_agent(task) == Some(agent)
            })
            .collect()
    }
    fn card_agent(&self, task: &Task) -> Option<Id> {
        if task.status == TaskStatus::Waiting
            && let Some(last) = task.deliveries.last()
            && last.stage != task.stage
        {
            Some(last.agent)
        } else {
            task.agent()
        }
    }

    fn project_approvals(&self) -> Vec<&Approval> {
        self.view
            .approvals
            .iter()
            .filter(|a| Some(a.project) == self.project)
            .collect()
    }
    fn tasks(&self) -> Vec<&Task> {
        self.view
            .state
            .tasks
            .iter()
            .rev()
            .filter(|t| Some(t.project) == self.project)
            .collect()
    }
    fn draft_for_selected_agent(&mut self) {
        let agent = self.selected_agent();
        if agent != self.input_agent {
            if let Some(previous) = self.input_agent {
                self.drafts.insert(previous, self.input.clone());
            }
            self.input = agent
                .and_then(|id| self.drafts.remove(&id))
                .unwrap_or_default();
            self.input_agent = agent;
        }
    }
    fn acknowledge_message(&mut self, agent: Id, text: &str) {
        if self.input_agent == Some(agent) && self.input.text == text {
            self.input = Input::default();
        }
        if self
            .drafts
            .get(&agent)
            .is_some_and(|draft| draft.text == text)
        {
            self.drafts.remove(&agent);
        }
    }
    fn enqueue(&mut self, tx: &mpsc::Sender<Command>, command: Command) -> bool {
        if tx.try_send(command).is_err() {
            self.notice =
                "El motor tiene solicitudes pendientes; inténtalo en unos segundos".into();
            false
        } else {
            true
        }
    }
    fn send(&mut self, tx: &mpsc::Sender<Command>, command: Command) {
        self.enqueue(tx, command);
    }
    fn board_actions(&self) -> Vec<BoardAction> {
        if self.project().is_some_and(|p| p.team.agents.is_empty()) {
            vec![
                BoardAction::Standard,
                BoardAction::Template,
                BoardAction::Scratch,
            ]
        } else {
            vec![
                BoardAction::AddAgent,
                BoardAction::Template,
                BoardAction::SaveTemplate,
            ]
        }
    }
    fn run_board_action(&mut self, action: BoardAction, tx: &mpsc::Sender<Command>) {
        match action {
            BoardAction::Standard => {
                if let Some(project) = self.project {
                    self.send(
                        tx,
                        Command::SetupStandard {
                            project,
                            model: None,
                        },
                    );
                }
            }
            BoardAction::Template => {
                if self.view.state.templates.is_empty() {
                    self.notice = "No hay plantillas guardadas.".into();
                } else {
                    self.modal = Some(Modal::TemplateSelect(0));
                }
            }
            BoardAction::Scratch | BoardAction::AddAgent => {
                self.modal = Some(Modal::Agent(Box::new(AgentForm::new(
                    Agent::new("", ""),
                    self.project().is_none_or(|p| p.team.orchestrator.is_none()),
                ))));
            }
            BoardAction::SaveTemplate => {
                if self.project().is_some_and(|p| p.team.validate().is_ok()) {
                    self.modal = Some(Modal::TemplateName(Input::default()));
                } else {
                    self.notice = "Completa la orquestación antes de guardar una plantilla.".into();
                }
            }
        }
    }

    fn key(&mut self, key: KeyEvent, tx: &mpsc::Sender<Command>) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return true;
        }
        if self.modal.is_some() {
            self.modal_key(key, tx);
            return false;
        }
        if self.writing {
            match key.code {
                KeyCode::Esc => self.writing = false,
                KeyCode::Enter
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    if let (Some(project), Some(agent)) = (self.project, self.selected_agent())
                        && !self.input.text.trim().is_empty()
                        && self.enqueue(
                            tx,
                            Command::Send {
                                project,
                                agent,
                                text: self.input.text.clone(),
                            },
                        )
                    {
                        self.writing = false;
                        self.scroll = 0;
                    }
                }
                _ => self.input.key(key),
            }
            return false;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(key.code, KeyCode::Char(_))
        {
            return false;
        }
        if key.code == KeyCode::Char('q') {
            return true;
        }
        if self.screen == Screen::Main {
            match key.code {
                KeyCode::Tab | KeyCode::BackTab => {
                    self.content_focus = !self.content_focus;
                    return false;
                }
                KeyCode::Esc => {
                    if self.content_focus {
                        self.content_focus = false;
                    } else {
                        self.screen = Screen::Projects;
                    }
                    return false;
                }
                KeyCode::Enter | KeyCode::Right if !self.content_focus => {
                    self.content_focus = true;
                    return false;
                }
                KeyCode::Left if self.content_focus && self.sidebar != 0 => {
                    self.content_focus = false;
                    return false;
                }
                _ => {}
            }
        }
        match self.screen {
            Screen::Projects => match key.code {
                KeyCode::Home => self.project_index = 0,
                KeyCode::End => {
                    self.project_index = self.view.state.projects.len().saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.project_index = (self.project_index + 1)
                        .min(self.view.state.projects.len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.project_index = self.project_index.saturating_sub(1)
                }
                KeyCode::Enter => {
                    if let Some((project, has_valid_team)) = self
                        .view
                        .state
                        .projects
                        .get(self.project_index)
                        .map(|p| (p.id, p.team.validate().is_ok()))
                    {
                        if let Some(previous) = self.input_agent {
                            self.drafts.insert(previous, self.input.clone());
                        }
                        self.input_agent = None;
                        self.project = Some(project);
                        self.send(tx, Command::SelectProject { project });
                        self.sidebar = 0;
                        self.content_focus = false;
                        self.writing = false;
                        self.board_index = 0;
                        self.task_index = 0;
                        self.scroll = 0;
                        self.board_action_index = 0;
                        self.input = Input::default();
                        self.screen = Screen::Main;
                        self.content_focus = !has_valid_team;
                    }
                }
                KeyCode::Char('a') => {
                    let cwd_unregistered = self.cwd.as_ref().filter(|cwd| {
                        !self
                            .view
                            .state
                            .projects
                            .iter()
                            .any(|p| cwd.starts_with(&p.path))
                    });
                    self.modal = Some(Modal::AddProject {
                        path: cwd_unregistered.map_or_else(Input::default, |cwd| {
                            Input::new(cwd.display().to_string())
                        }),
                        project_name: Input::default(),
                        field: 0,
                    });
                }
                _ => {}
            },
            Screen::Main => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    if !self.content_focus {
                        self.move_sidebar(true);
                        self.task_index = 0;
                        self.scroll = 0;
                    } else if self.sidebar == 0
                        && self.project().is_some_and(|p| p.team.agents.is_empty())
                    {
                        self.board_action_index = (self.board_action_index + 1)
                            .min(self.board_actions().len().saturating_sub(1));
                    } else if self.sidebar == 0 {
                        let count = self
                            .board_agents()
                            .get(self.board_index)
                            .map_or(0, |id| self.board_tasks(*id).len());
                        self.task_index = (self.task_index + 1).min(count.saturating_sub(1));
                    } else if self.tool_index() == Some(0) {
                        self.task_index =
                            (self.task_index + 1).min(self.tasks().len().saturating_sub(1));
                    } else {
                        self.scroll = self.scroll.saturating_sub(3);
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !self.content_focus {
                        self.move_sidebar(false);
                        self.task_index = 0;
                        self.scroll = 0;
                    } else if self.sidebar == 0
                        && self.project().is_some_and(|p| p.team.agents.is_empty())
                    {
                        self.board_action_index = self.board_action_index.saturating_sub(1);
                    } else if self.sidebar == 0 || self.tool_index() == Some(0) {
                        self.task_index = self.task_index.saturating_sub(1);
                    } else {
                        self.scroll = self.scroll.saturating_add(3);
                    }
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l' | 'H' | 'L')
                    if self.content_focus && self.sidebar == 0 =>
                {
                    let agents = self.board_agents();
                    let next = if matches!(key.code, KeyCode::Left | KeyCode::Char('h' | 'H')) {
                        self.board_index.saturating_sub(1)
                    } else {
                        (self.board_index + 1).min(agents.len().saturating_sub(1))
                    };
                    if (key.modifiers.contains(KeyModifiers::SHIFT)
                        || matches!(key.code, KeyCode::Char('H' | 'L')))
                        && let Some(project) = self.project()
                        && self.board_index > 0
                        && next > 0
                        && next != self.board_index
                    {
                        let mut order = project.team.column_order();
                        let project_id = project.id;
                        self.pending_board_agent = agents.get(self.board_index).copied();
                        order.swap(self.board_index - 1, next - 1);
                        self.send(
                            tx,
                            Command::ReorderAgents {
                                project: project_id,
                                agents: order,
                            },
                        );
                    }
                    if !key.modifiers.contains(KeyModifiers::SHIFT)
                        && !matches!(key.code, KeyCode::Char('H' | 'L'))
                    {
                        self.board_index = next;
                    }
                    self.task_index = 0;
                }
                KeyCode::Char('o') if self.sidebar == 0 && self.content_focus => {
                    self.modal = Some(Modal::BoardOptions(0));
                }
                KeyCode::Char('e') => {
                    if let Some(agent) = self.editable_agent() {
                        self.content_focus = true;
                        self.edit_agent(agent);
                    }
                }
                KeyCode::PageUp if self.content_focus => {
                    self.scroll = self.scroll.saturating_add(10)
                }
                KeyCode::PageDown if self.content_focus => {
                    self.scroll = self.scroll.saturating_sub(10)
                }
                KeyCode::Char('i') if self.selected_agent().is_none() => {}
                KeyCode::Char('i') | KeyCode::Enter => {
                    if self.selected_agent().is_some() {
                        self.draft_for_selected_agent();
                        self.content_focus = true;
                        self.writing = true;
                    } else if self.sidebar == 0
                        && self.project().is_some_and(|p| p.team.agents.is_empty())
                    {
                        if let Some(action) =
                            self.board_actions().get(self.board_action_index).copied()
                        {
                            self.run_board_action(action, tx);
                        }
                    } else if self.sidebar == 0 {
                        if let Some(id) = self.board_agents().get(self.board_index).copied()
                            && let Some(task) = self.board_tasks(id).get(self.task_index)
                        {
                            self.modal = Some(Modal::Task(task.id, 0));
                        }
                    } else {
                        match self.tool_index() {
                            Some(0) => {
                                if let Some(task) = self.tasks().get(self.task_index) {
                                    self.modal = Some(Modal::Task(task.id, 0));
                                }
                            }
                            Some(1) => self.modal = Some(Modal::Approvals(0)),
                            _ => {}
                        }
                    }
                }
                KeyCode::Char('p') => self.send(
                    tx,
                    Command::Pause {
                        paused: !self.view.state.paused,
                    },
                ),
                KeyCode::Char('R') => self.send(tx, Command::Reconnect),
                KeyCode::Char('x') => {
                    if let (Some(project), Some(agent)) = (self.project, self.selected_agent()) {
                        self.send(tx, Command::Interrupt { project, agent });
                    }
                }
                _ => {}
            },
        }
        false
    }

    fn modal_key(&mut self, key: KeyEvent, tx: &mpsc::Sender<Command>) {
        let Some(mut modal) = self.modal.take() else {
            return;
        };
        if key.code == KeyCode::Esc {
            self.modal = match modal {
                Modal::Rules(form, _) => Some(Modal::Agent(form)),
                Modal::Rule { form, index, .. } => Some(Modal::Rules(form, index)),
                _ => None,
            };
            return;
        }
        let mut keep = true;
        match &mut modal {
            Modal::BoardOptions(index) => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    *index = (*index + 1).min(self.board_actions().len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Char('k') => *index = index.saturating_sub(1),
                KeyCode::Enter => {
                    if let Some(action) = self.board_actions().get(*index).copied() {
                        self.run_board_action(action, tx);
                    }
                    return;
                }
                _ => {}
            },
            Modal::AddProject {
                path,
                project_name,
                field,
            } => match key.code {
                KeyCode::Tab | KeyCode::Down => {
                    *field = (*field + 1) % 2;
                    if *field == 1 && project_name.text.trim().is_empty() {
                        let raw = expand_home(path.text.trim());
                        *project_name = Input::new(
                            raw.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        );
                    }
                }
                KeyCode::BackTab | KeyCode::Up => *field = (*field + 1) % 2,
                KeyCode::Enter if *field == 0 => {
                    *field = 1;
                    if project_name.text.trim().is_empty() {
                        let raw = expand_home(path.text.trim());
                        *project_name = Input::new(
                            raw.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        );
                    }
                }
                KeyCode::Enter => {
                    let raw = expand_home(path.text.trim());
                    let name = project_name.text.trim().to_owned();
                    if !raw.as_os_str().is_empty() && !name.is_empty() {
                        self.send(
                            tx,
                            Command::AddProject {
                                path: raw,
                                name: Some(name),
                            },
                        );
                        keep = false;
                    }
                }
                _ => {
                    if *field == 0 {
                        path.key(key)
                    } else {
                        project_name.key(key)
                    }
                }
            },
            Modal::TemplateName(input) => {
                if key.code == KeyCode::Enter {
                    if !input.text.trim().is_empty()
                        && let Some(project) = self.project
                    {
                        self.send(
                            tx,
                            Command::SaveTemplate {
                                project,
                                name: input.text.trim().into(),
                            },
                        );
                        keep = false;
                    }
                } else {
                    input.key(key);
                }
            }
            Modal::TemplateSelect(index) => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    *index = (*index + 1).min(self.view.state.templates.len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Char('k') => *index = index.saturating_sub(1),
                KeyCode::Enter => {
                    if let (Some(template), Some(project)) =
                        (self.view.state.templates.get(*index), self.project)
                    {
                        self.send(
                            tx,
                            Command::ApplyTemplate {
                                project,
                                template: template.id,
                            },
                        );
                        keep = false;
                    }
                }
                _ => {}
            },
            Modal::Rules(form, index) => match key.code {
                KeyCode::Down => {
                    *index = (*index + 1).min(form.agent.review_rules.len().saturating_sub(1))
                }
                KeyCode::Up => *index = index.saturating_sub(1),
                KeyCode::Char('d') => {
                    if *index < form.agent.review_rules.len() {
                        form.agent.review_rules.remove(*index);
                        *index = (*index).min(form.agent.review_rules.len().saturating_sub(1));
                    }
                }
                KeyCode::Char('a') | KeyCode::Enter => {
                    let selected = if key.code == KeyCode::Char('a') {
                        form.agent.review_rules.len()
                    } else {
                        *index
                    };
                    let rule =
                        form.agent
                            .review_rules
                            .get(selected)
                            .cloned()
                            .unwrap_or(ReviewRule {
                                result: format!("rule_{}", &Id::new_v4().simple().to_string()[..8]),
                                criterion: String::new(),
                                target: ReviewTarget::Next,
                            });
                    self.modal = Some(Modal::Rule {
                        form: form.clone(),
                        index: selected,
                        result: rule.result,
                        criterion: Input::new(rule.criterion),
                        target: rule.target,
                        field: 0,
                    });
                    return;
                }
                _ => {}
            },
            Modal::Rule {
                form,
                index,
                result,
                criterion,
                target,
                field,
            } => match key.code {
                KeyCode::Tab => *field = (*field + 1) % 2,
                KeyCode::BackTab => *field = (*field + 1) % 2,
                KeyCode::Left | KeyCode::Right if *field == 1 => {
                    let mut targets = vec![ReviewTarget::Next, ReviewTarget::Finish];
                    if let Some(project) = self.project() {
                        targets.extend(
                            project
                                .team
                                .agents
                                .iter()
                                .filter(|a| a.kind != AgentKind::Principal)
                                .map(|a| ReviewTarget::Agent { agent: a.id }),
                        );
                    }
                    let old = targets.iter().position(|t| t == target).unwrap_or(0);
                    let next = if key.code == KeyCode::Left {
                        (old + targets.len() - 1) % targets.len()
                    } else {
                        (old + 1) % targets.len()
                    };
                    *target = targets[next].clone();
                }
                KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                    if criterion.text.trim().is_empty() {
                        self.notice = "Escribe el criterio de revisión.".into();
                    } else {
                        let rule = ReviewRule {
                            result: result.clone(),
                            criterion: criterion.text.trim().into(),
                            target: target.clone(),
                        };
                        if *index < form.agent.review_rules.len() {
                            form.agent.review_rules[*index] = rule;
                        } else {
                            form.agent.review_rules.push(rule);
                        }
                        self.modal = Some(Modal::Rules(form.clone(), *index));
                        return;
                    }
                }
                _ if *field == 0 => criterion.key(key),
                _ => {}
            },
            Modal::Agent(form) => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    if let Some(project) = self.project {
                        let value = std::mem::replace(
                            form,
                            Box::new(AgentForm::new(Agent::new("", ""), false)),
                        );
                        let orchestrator = value.orchestrator;
                        self.send(
                            tx,
                            Command::SaveAgent {
                                project,
                                agent: value.finish(),
                                orchestrator,
                            },
                        );
                        keep = false;
                    }
                } else {
                    match key.code {
                        KeyCode::Tab => form.field = (form.field + 1) % form.field_count(),
                        KeyCode::BackTab => {
                            form.field = (form.field + form.field_count() - 1) % form.field_count()
                        }
                        KeyCode::Down if form.field != AGENT_INSTRUCTIONS => {
                            form.field = (form.field + 1) % form.field_count()
                        }
                        KeyCode::Up if form.field != AGENT_INSTRUCTIONS => {
                            form.field = (form.field + form.field_count() - 1) % form.field_count()
                        }
                        KeyCode::Enter
                            if form.field == AGENT_INSTRUCTIONS
                                && key.modifiers.contains(KeyModifiers::SHIFT) =>
                        {
                            form.fields[1].insert("\n")
                        }
                        KeyCode::Enter if form.field == AGENT_CRITERIA => {
                            if form.agent.kind == AgentKind::Reviewer {
                                self.modal = Some(Modal::Rules(form.clone(), 0));
                                return;
                            }
                        }
                        KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                            if (AGENT_KIND..=AGENT_APPROVAL).contains(&form.field) =>
                        {
                            match form.field {
                                AGENT_MODEL => {
                                    let mut models: Vec<Option<String>> = vec![None];
                                    models.extend(
                                        self.view.models.iter().map(|m| Some(m.id.clone())),
                                    );
                                    let old = models
                                        .iter()
                                        .position(|m| m == &form.agent.model)
                                        .unwrap_or(0);
                                    let next = if key.code == KeyCode::Left {
                                        (old + models.len() - 1) % models.len()
                                    } else {
                                        (old + 1) % models.len()
                                    };
                                    let model = models[next].clone();
                                    let supported = model.as_ref().and_then(|id| {
                                        self.view.models.iter().find(|model| &model.id == id)
                                    });
                                    if form.agent.reasoning_effort.as_ref().is_some_and(|effort| {
                                        !supported.is_some_and(|model| {
                                            model
                                                .supported_reasoning_efforts
                                                .iter()
                                                .any(|supported| &supported.value == effort)
                                        })
                                    }) {
                                        form.agent.reasoning_effort = None;
                                    }
                                    form.agent.model = model;
                                }
                                AGENT_REASONING => {
                                    let options = self.reasoning_choices(form);
                                    if options.len() <= 1 {
                                        if form.agent.reasoning_effort.take().is_some() {
                                            self.notice =
                                                "Se restauró el nivel predeterminado.".into();
                                        } else if form.agent.model.is_none() {
                                            self.notice =
                                                "Elige un modelo para ajustar su razonamiento."
                                                    .into();
                                        } else {
                                            self.notice =
                                                "Codex no publica niveles para este modelo.".into();
                                        }
                                    } else {
                                        let old = options
                                            .iter()
                                            .position(|option| {
                                                option == &form.agent.reasoning_effort
                                            })
                                            .unwrap_or(0);
                                        let next = if key.code == KeyCode::Left {
                                            (old + options.len() - 1) % options.len()
                                        } else {
                                            (old + 1) % options.len()
                                        };
                                        form.agent.reasoning_effort = options[next].clone();
                                    }
                                }
                                AGENT_ACCESS => {
                                    form.agent.access = if key.code == KeyCode::Left {
                                        form.agent.access.next().next()
                                    } else {
                                        form.agent.access.next()
                                    }
                                }
                                AGENT_APPROVAL => {
                                    form.agent.approval = if key.code == KeyCode::Left {
                                        form.agent.approval.next().next()
                                    } else {
                                        form.agent.approval.next()
                                    }
                                }
                                AGENT_KIND => {
                                    form.agent.kind = if key.code == KeyCode::Left {
                                        form.agent.kind.next().next()
                                    } else {
                                        form.agent.kind.next()
                                    };
                                    form.orchestrator = form.agent.kind == AgentKind::Principal;
                                    if form.role_follows_kind {
                                        form.agent.role = form.agent.kind.label().into();
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => {
                            let index = match form.field {
                                AGENT_NAME => Some(0),
                                AGENT_INSTRUCTIONS => Some(1),
                                _ => None,
                            };
                            if let Some(i) = index {
                                form.fields[i].key(key);
                            }
                        }
                    }
                }
            }
            Modal::Approvals(index) => match key.code {
                KeyCode::Down => {
                    *index = (*index + 1).min(self.project_approvals().len().saturating_sub(1))
                }
                KeyCode::Up => *index = index.saturating_sub(1),
                KeyCode::Char('y') | KeyCode::Char('n') => {
                    if let Some(a) = self.project_approvals().get(*index) {
                        self.send(
                            tx,
                            Command::Approve {
                                id: a.id.clone(),
                                accept: key.code == KeyCode::Char('y'),
                            },
                        );
                        keep = false;
                    }
                }
                _ => {}
            },
            Modal::Task(id, scroll) => match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(3),
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(3),
                KeyCode::Char('r') => {
                    self.send(tx, Command::Retry { task: *id });
                    keep = false;
                }
                KeyCode::Char('x') => {
                    self.send(tx, Command::Cancel { task: *id });
                    keep = false;
                }
                _ => {}
            },
        }
        if keep {
            self.modal = Some(modal);
        }
    }

    fn paste(&mut self, text: &str) {
        if self.writing {
            self.input.insert(text);
            return;
        }
        match &mut self.modal {
            Some(Modal::AddProject {
                path,
                project_name,
                field,
            }) => {
                if *field == 0 {
                    path.insert(text)
                } else {
                    project_name.insert(text)
                }
            }
            Some(Modal::TemplateName(input)) => input.insert(text),
            Some(Modal::Rule {
                criterion, field, ..
            }) if *field == 0 => criterion.insert(text),
            Some(Modal::Agent(form)) => {
                let index = match form.field {
                    AGENT_NAME => Some(0),
                    AGENT_INSTRUCTIONS => Some(1),
                    _ => None,
                };
                if let Some(i) = index {
                    form.fields[i].insert(text);
                }
            }
            _ => {}
        }
    }

    fn panel_focused(&self) -> bool {
        self.content_focus && !self.writing && self.modal.is_none()
    }

    fn menu_focused(&self) -> bool {
        !self.content_focus && !self.writing && self.modal.is_none()
    }

    fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(BG).fg(Color::White)),
            area,
        );
        if area.width < 60 || area.height < 16 {
            let body_height = area.height.saturating_sub(1);
            let body = Rect::new(area.x, area.y, area.width, body_height);
            let status = Rect::new(
                area.x,
                area.y.saturating_add(body_height),
                area.width,
                area.height.saturating_sub(body_height),
            );
            frame.render_widget(
                Paragraph::new("Amplía la terminal a 60 × 16. Pulsa q para salir.")
                    .wrap(Wrap { trim: true }),
                body,
            );
            self.draw_status(frame, status);
            return;
        }
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(6),
                Constraint::Length(1),
                Constraint::Length(2),
                Constraint::Length(1),
            ])
            .split(area);
        let name = self
            .project()
            .map(|p| p.name.as_str())
            .unwrap_or("Proyectos");
        let title = Line::from(vec![
            Span::styled(
                " KARAJAN ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" / {name}")),
            Span::styled(
                if self.view.state.paused {
                    "   ⏸ PAUSADO"
                } else {
                    ""
                },
                Style::default().fg(Color::Yellow),
            ),
        ]);
        frame.render_widget(Paragraph::new(title).block(block("krj", false)), chunks[0]);
        match self.screen {
            Screen::Projects => self.draw_projects(frame, chunks[1]),
            Screen::Main => self.draw_main(frame, chunks[1]),
        }
        frame.render_widget(
            Paragraph::new(self.notice.as_str())
                .style(Style::default().fg(MUTED))
                .wrap(Wrap { trim: true }),
            chunks[2],
        );
        frame.render_widget(
            Paragraph::new(self.help())
                .style(Style::default().fg(MUTED))
                .wrap(Wrap { trim: true }),
            chunks[3],
        );
        self.draw_status(frame, chunks[4]);
        if let Some(modal) = &self.modal {
            let modal_bottom = if matches!(
                modal,
                Modal::Agent(_) | Modal::Rules(_, _) | Modal::Rule { .. }
            ) {
                chunks[4].y
            } else {
                chunks[1].bottom()
            };
            self.draw_modal(
                frame,
                modal,
                Rect::new(
                    area.x,
                    area.y,
                    area.width,
                    modal_bottom.saturating_sub(area.y),
                ),
            );
        }
    }

    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        frame.render_widget(
            Paragraph::new(self.metrics())
                .style(Style::default().fg(ACCENT).bg(Color::Rgb(30, 39, 52)))
                .wrap(Wrap { trim: true }),
            area,
        );
    }

    fn draw_projects(&self, frame: &mut Frame, area: Rect) {
        let projects = &self.view.state.projects;
        let current_folder_unregistered = self.cwd.as_ref().filter(|cwd| {
            !projects
                .iter()
                .any(|project| cwd.starts_with(&project.path))
        });
        let banner_lines = usize::from(current_folder_unregistered.is_some()) * 2;
        let total_lines = if projects.is_empty() {
            2
        } else {
            projects.len() * 2 + banner_lines
        };
        let list_height = (total_lines as u16 + 2).min(area.height);
        let list_width = area.width.min(100);
        let list_area = center_fixed(area, list_width, list_height);
        let visible_lines = list_height.saturating_sub(2) as usize;
        let mut start = 0;
        let mut count = projects.len();
        let mut show_banner = current_folder_unregistered.is_some();

        if !projects.is_empty() && total_lines > visible_lines {
            let without_banner = (visible_lines / 2).max(1);
            start = self
                .project_index
                .saturating_sub(without_banner / 2)
                .min(projects.len().saturating_sub(without_banner));
            show_banner &= start == 0;
            count = if show_banner {
                (visible_lines.saturating_sub(banner_lines) / 2).max(1)
            } else {
                without_banner
            };
            if start == 0 && current_folder_unregistered.is_some() && !show_banner {
                count = without_banner;
            }
            start = self
                .project_index
                .saturating_sub(count / 2)
                .min(projects.len().saturating_sub(count));
            show_banner &= start == 0;
            if !show_banner {
                count = without_banner;
                start = self
                    .project_index
                    .saturating_sub(count / 2)
                    .min(projects.len().saturating_sub(count));
            }
        }

        let mut rows = Vec::new();
        if projects.is_empty() {
            rows.push(ListItem::new(vec![
                Line::from("No hay proyectos en Karajan."),
                Line::from(if let Some(path) = &self.cwd {
                    format!("Carpeta actual: {}", path.display())
                } else {
                    "Añade una carpeta existente para empezar.".into()
                }),
            ]));
        } else {
            if show_banner && let Some(path) = current_folder_unregistered {
                rows.push(
                    ListItem::new(vec![
                        Line::from(format!("Carpeta actual: {}", path.display())),
                        Line::from("Aún no está registrada en Karajan."),
                    ])
                    .style(Style::default().fg(ACCENT)),
                );
            }
            for (index, project) in projects.iter().enumerate().skip(start).take(count) {
                let orchestration = if project.team.validate().is_ok() {
                    "Listo"
                } else if project.team.agents.is_empty() {
                    "Sin configurar"
                } else {
                    "Incompleta"
                };
                let busy = self
                    .view
                    .state
                    .runs
                    .iter()
                    .filter(|run| run.project == project.id)
                    .count();
                rows.push(
                    ListItem::new(vec![
                        Line::from(format!(
                            "{} {} · {orchestration}",
                            if index == self.project_index {
                                "›"
                            } else {
                                " "
                            },
                            project.name
                        )),
                        Line::from(Span::styled(
                            format!(
                                "Carpeta: {} · {} agentes · {busy} activas",
                                project.path.display(),
                                project.team.agents.len()
                            ),
                            Style::default().fg(MUTED),
                        )),
                    ])
                    .style(selected(
                        index == self.project_index && self.modal.is_none(),
                    )),
                );
            }
        }
        frame.render_widget(
            List::new(rows).block(block("Proyectos", self.modal.is_none())),
            list_area,
        );
    }

    fn draw_main(&self, frame: &mut Frame, area: Rect) {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(25), Constraint::Min(25)])
            .split(area);
        let mut rows = vec![ListItem::new(Line::styled(
            "Vistas",
            Style::default().fg(MUTED),
        ))];
        rows.push(
            ListItem::new("▦ Tablero").style(selected(self.sidebar == 0 && self.menu_focused())),
        );
        let n = self.project().map_or(0, |p| p.team.agents.len());
        for (i, title) in ["Tareas", "Aprobaciones"].iter().enumerate() {
            rows.push(
                ListItem::new(*title)
                    .style(selected(self.sidebar == n + 1 + i && self.menu_focused())),
            );
        }
        rows.push(ListItem::new(""));
        rows.push(ListItem::new(Line::styled(
            "Agentes",
            Style::default().fg(MUTED),
        )));
        if let Some(project) = self.project() {
            for (i, agent) in project.team.agents.iter().enumerate() {
                rows.push(
                    ListItem::new(vec![
                        Line::from(format!(
                            "{} {}",
                            if self.view.approvals.iter().any(|a| a.agent == agent.id) {
                                "?"
                            } else if self.view.state.busy(project.id, agent.id) {
                                "●"
                            } else {
                                "○"
                            },
                            agent.name
                        )),
                        Line::styled(
                            if agent.role == agent.kind.label() {
                                format!("  {}", agent.kind.label())
                            } else {
                                format!("  {} · {}", agent.kind.label(), agent.role)
                            },
                            Style::default().fg(MUTED),
                        ),
                    ])
                    .style(selected(self.sidebar == i + 1 && self.menu_focused())),
                );
            }
        }
        let selected_row = if self.sidebar == 0 {
            1
        } else if let Some(tool) = self.tool_index() {
            tool + 2
        } else {
            self.sidebar + 5
        };
        let mut state = ListState::default().with_selected(Some(selected_row));
        frame.render_stateful_widget(
            List::new(rows).block(block("Menú", self.menu_focused())),
            columns[0],
            &mut state,
        );
        if self.sidebar == 0 {
            self.draw_board(frame, columns[1]);
        } else if self.selected_agent().is_some() {
            self.draw_chat(frame, columns[1]);
        } else {
            match self.tool_index() {
                Some(0) => self.draw_tasks(frame, columns[1]),
                Some(1) => {
                    let lines: Vec<_> = if self.project_approvals().is_empty() {
                        vec![Line::from("Sin solicitudes.")]
                    } else {
                        self.project_approvals()
                            .into_iter()
                            .map(|a| Line::from(a.description.clone()))
                            .collect()
                    };
                    frame.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: true })
                            .block(block("Aprobaciones", self.panel_focused())),
                        columns[1],
                    );
                }
                _ => {}
            }
        }
    }

    fn draw_board(&self, frame: &mut Frame, area: Rect) {
        let agents = self.board_agents();
        if agents.is_empty() {
            let rows = self
                .board_actions()
                .iter()
                .enumerate()
                .map(|(i, action)| {
                    ListItem::new(format!(
                        "{} {}",
                        if i == self.board_action_index {
                            "›"
                        } else {
                            " "
                        },
                        action.label()
                    ))
                    .style(selected(
                        self.panel_focused() && i == self.board_action_index,
                    ))
                })
                .collect::<Vec<_>>();
            frame.render_widget(
                List::new(rows).block(block("Crear orquestación", self.panel_focused())),
                center_fixed(area, 42, 5),
            );
            return;
        }
        let area = if self.project().is_some_and(|p| p.team.validate().is_err()) {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(area);
            let note = if self
                .project()
                .is_some_and(|p| p.team.orchestrator.is_none())
            {
                "Falta el Principal. Edita el tipo de un agente."
            } else {
                "Añade un agente de trabajo desde Opciones."
            };
            frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), parts[0]);
            parts[1]
        } else {
            area
        };
        let capacity = usize::from((area.width / 22).max(1)).min(agents.len());
        let start = self
            .board_index
            .saturating_sub(capacity - 1)
            .min(agents.len().saturating_sub(capacity));
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(vec![Constraint::Ratio(1, capacity as u32); capacity])
            .split(area);
        for (slot, (index, id)) in agents
            .iter()
            .enumerate()
            .skip(start)
            .take(capacity)
            .enumerate()
        {
            let Some(agent) = self
                .project()
                .and_then(|p| p.team.agents.iter().find(|a| a.id == *id))
            else {
                continue;
            };
            let focused = self.panel_focused() && index == self.board_index;
            let mut rows = vec![ListItem::new(Line::styled(
                agent.kind.label(),
                Style::default().fg(MUTED),
            ))];
            let tasks = self.board_tasks(*id);
            let capacity = usize::from(area.height.saturating_sub(3) / 3).max(1);
            let start_task = if focused {
                self.task_index
                    .saturating_sub(capacity / 2)
                    .min(tasks.len().saturating_sub(capacity))
            } else {
                0
            };
            for (i, task) in tasks.iter().enumerate().skip(start_task).take(capacity) {
                let status = if task.status == TaskStatus::Waiting && task.agent() != Some(*id) {
                    let destination = task
                        .agent()
                        .and_then(|id| self.project()?.team.agents.iter().find(|a| a.id == id))
                        .map_or("destino", |a| a.name.as_str());
                    format!("Lista · espera a {destination}")
                } else {
                    task.status.label().to_owned()
                };
                rows.push(
                    ListItem::new(vec![
                        Line::from(format!("#{} {}", task.number, task.brief.title)),
                        Line::styled(status, Style::default().fg(ACCENT)),
                        Line::from(""),
                    ])
                    .style(selected(focused && i == self.task_index)),
                );
            }
            if rows.len() == 1 {
                rows.push(ListItem::new(
                    if self
                        .project()
                        .is_some_and(|p| self.view.state.busy(p.id, *id))
                    {
                        "En curso"
                    } else {
                        "Libre"
                    },
                ));
            }
            frame.render_widget(
                List::new(rows).block(block(&format!("{} {} →", index + 1, agent.name), focused)),
                columns[slot],
            );
        }
    }

    fn draw_tasks(&self, frame: &mut Frame, area: Rect) {
        let tasks = self.tasks();
        let capacity = usize::from(area.height.saturating_sub(2) / 3).max(1);
        let start = self
            .task_index
            .saturating_sub(capacity / 2)
            .min(tasks.len().saturating_sub(capacity));
        let rows: Vec<_> = tasks
            .iter()
            .enumerate()
            .skip(start)
            .take(capacity)
            .map(|(index, task)| {
                let summary = task
                    .deliveries
                    .last()
                    .map(|d| d.handoff.summary.as_str())
                    .unwrap_or(&task.brief.objective);
                ListItem::new(vec![
                    Line::from(format!(
                        "#{} {} · {}",
                        task.number,
                        task.brief.title,
                        task.status.label()
                    )),
                    Line::styled(summary, Style::default().fg(MUTED)),
                    Line::from(""),
                ])
                .style(selected(index == self.task_index && self.panel_focused()))
            })
            .collect();
        frame.render_widget(
            List::new(if rows.is_empty() {
                vec![ListItem::new("Sin tareas.")]
            } else {
                rows
            })
            .block(block("Tareas", self.panel_focused())),
            area,
        );
    }

    fn draw_chat(&self, frame: &mut Frame, area: Rect) {
        let height = if self.writing { 6 } else { 3 };
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(3), Constraint::Length(height)])
            .split(area);
        let mut lines = vec![];
        for message in &self.view.messages {
            lines.push(Line::from(Span::styled(
                format!(" {} ", message.role),
                Style::default()
                    .fg(if message.role == "usuario" {
                        ACCENT
                    } else if message.role == "error" {
                        Color::Red
                    } else {
                        MUTED
                    })
                    .add_modifier(Modifier::BOLD),
            )));
            for line in message.text.lines() {
                lines.push(Line::from(line.to_owned()));
            }
            lines.push(Line::from(""));
        }
        if lines.is_empty() {
            lines.push(Line::from("Sin mensajes todavía."));
        }
        let width = parts[0].width.saturating_sub(2).max(1) as usize;
        let lines: Vec<Line> = lines
            .into_iter()
            .flat_map(|line| {
                if line.width() <= width {
                    vec![line]
                } else {
                    textwrap::wrap(&line.to_string(), width)
                        .into_iter()
                        .map(|s| Line::from(s.into_owned()))
                        .collect()
                }
            })
            .collect();
        let line_count = lines.len();
        let title = self
            .selected_agent()
            .and_then(|id| self.view.state.runs.iter().find(|r| r.agent == id))
            .map(|r| {
                format!(
                    "Chat · {} · {}",
                    r.effective_model.as_deref().unwrap_or("Preparando"),
                    r.effective_sandbox
                        .as_ref()
                        .and_then(|v| v["type"].as_str())
                        .map(|kind| match kind {
                            "readOnly" | "read-only" => "Solo lectura",
                            "workspaceWrite" | "workspace-write" => "Proyecto",
                            "dangerFullAccess" | "danger-full-access" => "Total",
                            _ => "Externo",
                        })
                        .unwrap_or("—")
                )
            })
            .unwrap_or("Chat".into());
        let paragraph =
            Paragraph::new(Text::from(lines)).block(block(&title, self.panel_focused()));
        let offset = line_count
            .saturating_sub(parts[0].height.saturating_sub(2) as usize)
            .saturating_sub(self.scroll as usize)
            .min(u16::MAX as usize) as u16;
        frame.render_widget(paragraph.scroll((offset, 0)), parts[0]);
        let input = if self.writing {
            self.input.display()
        } else {
            String::new()
        };
        frame.render_widget(
            Paragraph::new(input)
                .wrap(Wrap { trim: false })
                .block(block("Mensaje", self.writing && self.modal.is_none())),
            parts[1],
        );
    }

    fn target_label(&self, target: &ReviewTarget) -> String {
        match target {
            ReviewTarget::Next => "Siguiente".into(),
            ReviewTarget::Finish => "Finalizar".into(),
            ReviewTarget::Agent { agent } => self
                .project()
                .and_then(|p| p.team.agents.iter().find(|a| a.id == *agent))
                .map(|a| a.name.clone())
                .unwrap_or("Sin destino".into()),
        }
    }

    fn reasoning_model<'a>(&'a self, form: &AgentForm) -> Option<&'a Model> {
        let id = form.agent.model.as_ref()?;
        self.view.models.iter().find(|model| &model.id == id)
    }

    fn reasoning_choices(&self, form: &AgentForm) -> Vec<Option<String>> {
        let mut choices = vec![None];
        if let Some(model) = self.reasoning_model(form) {
            for effort in &model.supported_reasoning_efforts {
                if !choices
                    .iter()
                    .any(|choice| choice.as_ref() == Some(&effort.value))
                {
                    choices.push(Some(effort.value.clone()));
                }
            }
        }
        choices
    }

    fn reasoning_value(&self, form: &AgentForm) -> String {
        match form.agent.reasoning_effort.as_deref() {
            Some(value) => effort_name(value),
            None => self.reasoning_model(form).map_or_else(
                || "Predeterminado de Codex".into(),
                |model| {
                    model.default_reasoning_effort.as_deref().map_or_else(
                        || "Predeterminado del modelo".into(),
                        |effort| format!("Predeterminado · {}", effort_name(effort)),
                    )
                },
            ),
        }
    }

    fn agent_field_description(&self, form: &AgentForm) -> Option<String> {
        match form.field {
            AGENT_REASONING => {
                if let Some(effort) = form.agent.reasoning_effort.as_deref() {
                    Some(
                        self.reasoning_model(form)
                            .and_then(|model| {
                                model
                                    .supported_reasoning_efforts
                                    .iter()
                                    .find(|option| option.value == effort)
                            })
                            .map(|option| option.label.clone())
                            .unwrap_or_else(|| {
                                if form.agent.model.is_some() {
                                    "Este nivel no figura entre los compatibles publicados por este modelo.".into()
                                } else {
                                    format!(
                                        "Se enviará {} al modelo heredado por Codex.",
                                        effort_name(effort)
                                    )
                                }
                            }),
                    )
                } else if form.agent.model.is_none() {
                    Some(
                        "Codex conserva su nivel; elige un modelo para ajustar estos niveles."
                            .into(),
                    )
                } else {
                    let model = self.reasoning_model(form)?;
                    if let Some(default) = model.default_reasoning_effort.as_deref() {
                        model
                            .supported_reasoning_efforts
                            .iter()
                            .find(|option| option.value == default)
                            .map(|option| option.label.clone())
                            .or_else(|| Some(format!("Nivel predeterminado: {default}.")))
                    } else {
                        Some("Codex decide el nivel predeterminado para este modelo.".into())
                    }
                }
            }
            AGENT_ACCESS => Some(match form.agent.access {
                Access::ReadOnly => "Puede leer; el sandbox bloquea la escritura.".into(),
                Access::Workspace => {
                    "Puede editar el proyecto; la red está cerrada por defecto.".into()
                }
                Access::FullAccess => "Sin límites de archivos ni red del sandbox.".into(),
            }),
            AGENT_APPROVAL => Some(match form.agent.approval {
                ApprovalPolicy::OnRequest => {
                    "Trabaja dentro del sandbox y pide permiso al salir de él.".into()
                }
                ApprovalPolicy::Untrusted => {
                    "Opción heredada; Codex actual puede dejar de admitirla.".into()
                }
                ApprovalPolicy::Never if form.agent.access == Access::FullAccess => {
                    "No pregunta y no hay límites de sandbox. Usa con cuidado.".into()
                }
                ApprovalPolicy::Never => {
                    "No pregunta; el sandbox mantiene sus límites de acceso.".into()
                }
            }),
            _ => None,
        }
    }

    fn draw_modal(&self, frame: &mut Frame, modal: &Modal, area: Rect) {
        let popup = center(area, 90, 85);
        frame.render_widget(Clear, popup);
        frame.render_widget(Block::default().style(Style::default().bg(BG)), popup);
        match modal {
            Modal::BoardOptions(index) => {
                let rows = self
                    .board_actions()
                    .iter()
                    .enumerate()
                    .map(|(i, action)| {
                        let label = if matches!(action, BoardAction::Template) {
                            "Aplicar plantilla"
                        } else {
                            action.label()
                        };
                        ListItem::new(format!("{} {label}", if i == *index { "›" } else { " " }))
                            .style(selected(i == *index))
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(
                    List::new(rows).block(block("Opciones del tablero", true)),
                    popup,
                );
            }
            Modal::AddProject {
                path,
                project_name,
                field,
            } => {
                let values = [
                    (
                        "Carpeta del proyecto",
                        "Ruta de una carpeta existente.",
                        path.display(),
                    ),
                    (
                        "Nombre del proyecto",
                        "Puede ser distinto del nombre de carpeta.",
                        project_name.display(),
                    ),
                ];
                let mut lines = vec![];
                for (index, (label, description, value)) in values.into_iter().enumerate() {
                    lines.push(Line::styled(
                        format!("{} {label}", if index == *field { "›" } else { " " }),
                        selected(index == *field),
                    ));
                    lines.push(Line::styled(description, Style::default().fg(MUTED)));
                    lines.push(Line::from(value));
                    lines.push(Line::from(""));
                }
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .block(block("Añadir proyecto", true)),
                    popup,
                );
            }
            Modal::TemplateName(input) => frame.render_widget(
                Paragraph::new(format!("Nombre de la plantilla:\n\n{}", input.display()))
                    .wrap(Wrap { trim: false })
                    .block(block("Guardar plantilla", true)),
                popup,
            ),
            Modal::TemplateSelect(index) => {
                let rows = self
                    .view
                    .state
                    .templates
                    .iter()
                    .enumerate()
                    .map(|(i, template)| {
                        ListItem::new(format!(
                            "{} {} · {} agentes",
                            if i == *index { "›" } else { " " },
                            template.name,
                            template.team.agents.len()
                        ))
                        .style(selected(i == *index))
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(List::new(rows).block(block("Plantillas", true)), popup);
            }
            Modal::Rules(form, index) => {
                let mut lines = vec![
                    Line::from("Sin coincidencias: siguiente agente."),
                    Line::from(""),
                ];
                for (i, rule) in form.agent.review_rules.iter().enumerate() {
                    lines.push(Line::styled(
                        format!(
                            "{} {} → {}",
                            if i == *index { "›" } else { " " },
                            i + 1,
                            self.target_label(&rule.target)
                        ),
                        selected(i == *index),
                    ));
                    lines.push(Line::from(rule.criterion.clone()));
                }
                frame.render_widget(block("Criterios de revisión", true), popup);
                let inner = Rect::new(
                    popup.x + 1,
                    popup.y + 1,
                    popup.width.saturating_sub(2),
                    popup.height.saturating_sub(2),
                );
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(2)])
                    .split(inner);
                let body = sections[0];
                let scroll =
                    (index * 2 + 4).saturating_sub(usize::from(body.height.saturating_sub(1)));
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: true })
                        .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
                    body,
                );
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from("[↑↓] regla · [a] añadir · [Enter] editar · [d] borrar"),
                        Line::from("[Esc] volver al agente"),
                    ])
                    .style(Style::default().fg(MUTED)),
                    sections[1],
                );
            }
            Modal::Rule {
                criterion,
                target,
                field,
                ..
            } => {
                let lines = vec![
                    Line::styled(
                        format!("Condición: {}", criterion.display()),
                        selected(*field == 0),
                    ),
                    Line::from(""),
                    Line::styled(
                        format!("Enviar a: {}", self.target_label(target)),
                        selected(*field == 1),
                    ),
                ];
                frame.render_widget(block("Regla de revisión", true), popup);
                let inner = Rect::new(
                    popup.x + 1,
                    popup.y + 1,
                    popup.width.saturating_sub(2),
                    popup.height.saturating_sub(2),
                );
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(2)])
                    .split(inner);
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), sections[0]);
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from("[Tab/Shift+Tab] campo · [←→] destino · [Enter] aceptar"),
                        Line::from("[Esc] volver a criterios"),
                    ])
                    .style(Style::default().fg(MUTED)),
                    sections[1],
                );
            }
            Modal::Agent(form) => {
                frame.render_widget(block("Agente", true), popup);
                let inner = Rect::new(
                    popup.x + 1,
                    popup.y + 1,
                    popup.width.saturating_sub(2),
                    popup.height.saturating_sub(2),
                );
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(2)])
                    .split(inner);
                let body = sections[0];
                let form_help = sections[1];
                let values = [
                    (
                        AGENT_NAME,
                        "Nombre",
                        form.fields[0].value(form.field == AGENT_NAME),
                    ),
                    (AGENT_KIND, "Tipo", form.agent.kind.label().into()),
                    (
                        AGENT_MODEL,
                        "Modelo",
                        form.agent.model.clone().unwrap_or("Predeterminado".into()),
                    ),
                    (AGENT_REASONING, "Razonamiento", self.reasoning_value(form)),
                    (AGENT_ACCESS, "Acceso", form.agent.access.label().into()),
                    (
                        AGENT_APPROVAL,
                        "Aprobaciones",
                        form.agent.approval.label().into(),
                    ),
                    (
                        AGENT_INSTRUCTIONS,
                        "Instrucciones",
                        form.fields[1].value(form.field == AGENT_INSTRUCTIONS),
                    ),
                ];
                let replaces_principal = form.agent.kind == AgentKind::Principal
                    && self
                        .project()
                        .is_some_and(|p| p.team.orchestrator != Some(form.agent.id));
                let mut lines = vec![
                    Line::from("Define el agente, sus permisos y cómo trabaja."),
                    Line::from(""),
                ];
                let mut focused_line = 0;
                for (field, name, value) in values {
                    if field == AGENT_ACCESS {
                        lines.push(Line::styled("Permisos", Style::default().fg(MUTED)));
                    }
                    if field == AGENT_INSTRUCTIONS {
                        lines.push(Line::from(""));
                    }
                    let active = field == form.field;
                    if field == AGENT_INSTRUCTIONS {
                        lines.push(Line::styled("Instrucciones:", Style::default().fg(MUTED)));
                        if active {
                            focused_line = lines.len();
                        }
                        for part in value.split('\n') {
                            if active && part.contains('▏') {
                                focused_line = lines.len();
                            }
                            lines.push(Line::styled(format!("  {part}"), selected(active)));
                        }
                    } else {
                        if active {
                            focused_line = lines.len();
                        }
                        let text = format!("{} {name}: {value}", if active { "›" } else { " " });
                        for part in text.split('\n') {
                            if active && part.contains('▏') {
                                focused_line = lines.len();
                            }
                            lines.push(Line::styled(part.to_owned(), selected(active)));
                        }
                    }
                    lines.push(Line::from(""));
                    if field == AGENT_KIND && replaces_principal {
                        lines.push(Line::styled(
                            "Al guardar, sustituirá al Principal actual.",
                            Style::default().fg(MUTED),
                        ));
                        lines.push(Line::from(""));
                    }
                    if active && let Some(description) = self.agent_field_description(form) {
                        lines.push(Line::styled(description, Style::default().fg(MUTED)));
                        lines.push(Line::from(""));
                    }
                }
                if form.agent.kind == AgentKind::Reviewer {
                    if form.field == AGENT_CRITERIA {
                        focused_line = lines.len();
                    }
                    lines.push(Line::styled(
                        format!(
                            "{} Criterios de revisión: {} reglas",
                            if form.field == AGENT_CRITERIA {
                                "›"
                            } else {
                                " "
                            },
                            form.agent.review_rules.len()
                        ),
                        selected(form.field == AGENT_CRITERIA),
                    ));
                    lines.push(Line::from(""));
                }
                let offset = focus_scroll(&lines, focused_line, body);
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .scroll((offset, 0))
                        .style(Style::default().fg(Color::White)),
                    body,
                );
                let context = if form.field == AGENT_INSTRUCTIONS {
                    "[Shift+Enter] nueva línea · [↑↓] mover cursor"
                } else if form.field == AGENT_CRITERIA {
                    "[Enter] editar criterios · [Tab/Shift+Tab] campo"
                } else if form.field == AGENT_REASONING {
                    "[←→] nivel del modelo · [Tab/Shift+Tab] campo"
                } else {
                    "[Tab/Shift+Tab] campo · [←→] mover o elegir"
                };
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from(context),
                        Line::from("[Ctrl+S] guardar · [Esc] volver"),
                    ])
                    .style(Style::default().fg(MUTED)),
                    form_help,
                );
            }
            Modal::Approvals(index) => {
                let text = if let Some(a) = self.project_approvals().get(*index) {
                    let agent = self
                        .view
                        .state
                        .project(a.project)
                        .and_then(|p| p.team.agents.iter().find(|v| v.id == a.agent))
                        .map(|a| a.name.as_str())
                        .unwrap_or("Agente");
                    format!(
                        "Solicitud {} de {} · {agent}\n{}\n\n{}",
                        index + 1,
                        self.project_approvals().len(),
                        a.method,
                        a.description
                    )
                } else {
                    "No hay aprobaciones pendientes.".into()
                };
                frame.render_widget(
                    Paragraph::new(text)
                        .wrap(Wrap { trim: false })
                        .block(block("Solicitud de permiso", true)),
                    popup,
                );
            }
            Modal::Task(id, scroll) => {
                if let Some(task) = self.view.state.tasks.iter().find(|t| t.id == *id) {
                    let mut text = format!(
                        "#{} {}\n{} · etapa {}\nID: {}\n\n{}\n\nCriterios:\n{}\n\nRama: {}\nCarpeta: {}\n",
                        task.number,
                        task.brief.title,
                        task.status.label(),
                        task.stage,
                        task.id,
                        task.brief.objective,
                        task.brief.criteria.join("\n"),
                        task.branch,
                        task.worktree
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or("Pendiente".into())
                    );
                    if !task.brief.restrictions.is_empty() {
                        text.push_str(&format!(
                            "\nRestricciones:\n{}\n",
                            task.brief.restrictions.join("\n")
                        ));
                    }
                    if !task.brief.references.is_empty() {
                        text.push_str(&format!(
                            "\nReferencias:\n{}\n",
                            task.brief.references.join("\n")
                        ));
                    }
                    if let Some(error) = &task.error {
                        text.push_str(&format!("\nBloqueo: {error}\n"));
                    }
                    for d in &task.deliveries {
                        text.push_str(&format!(
                            "\n── {} · intento {} · {} ──\n{}\n",
                            d.stage, d.attempt, d.handoff.result, d.handoff.summary
                        ));
                        for f in &d.handoff.findings {
                            text.push_str(&format!(
                                "{} [{}]: {}\nCambio: {}\nCriterio: {}\n",
                                f.id, f.reference, f.problem, f.requested_change, f.criterion
                            ));
                        }
                        for artifact in &d.handoff.artifacts {
                            text.push_str(&format!("Entrega: {artifact}\n"));
                        }
                        for blocker in &d.handoff.blockers {
                            text.push_str(&format!("Bloqueo: {blocker}\n"));
                        }
                        for c in &d.handoff.checks {
                            text.push_str(&format!(
                                "Comprobación: {} → {}\n",
                                c.description, c.result
                            ));
                        }
                    }
                    frame.render_widget(
                        Paragraph::new(text)
                            .wrap(Wrap { trim: false })
                            .scroll((*scroll, 0))
                            .block(block("Tarea", true)),
                        popup,
                    );
                }
            }
        }
    }

    fn metrics(&self) -> String {
        let mut parts = vec![if self.view.codex_status.is_empty() {
            "Codex —".into()
        } else {
            self.view.codex_status.clone()
        }];
        if let Some(context) = self
            .selected_agent()
            .and_then(|id| self.view.state.sessions.iter().find(|s| s.agent == id))
            .map(|s| {
                format!(
                    "Ctx {}% · {} tokens",
                    s.usage
                        .context_percent()
                        .map(|v| format!("{v:.0}"))
                        .unwrap_or("n/d".into()),
                    s.usage.total
                )
            })
        {
            parts.push(context);
        }
        let quota = self
            .view
            .quotas
            .iter()
            .map(|q| {
                format!(
                    "{} {:.0}% libre",
                    if q.minutes >= 1440 {
                        format!("{}d", q.minutes / 1440)
                    } else {
                        format!("{}h", q.minutes / 60)
                    },
                    (100.0 - q.used).clamp(0.0, 100.0)
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        if !quota.is_empty() {
            parts.push(quota);
        }
        parts.push(format!("{} aprob.", self.view.approvals.len()));
        parts.join(" · ")
    }

    fn help(&self) -> Vec<Line<'static>> {
        let messages: [&str; 2] = if let Some(modal) = &self.modal {
            match modal {
                Modal::BoardOptions(_) => ["[↑↓] elegir [Enter] abrir", "[Esc] volver"],
                Modal::AddProject { .. } => {
                    ["[Tab] campo [Enter] seguir / añadir", "[Esc] cancelar"]
                }
                Modal::TemplateName(_) => ["[Enter] guardar [Esc] cancelar", ""],
                Modal::TemplateSelect(_) => ["[↑↓] elegir [Enter] aplicar", "[Esc] volver"],
                Modal::Rules(_, _) | Modal::Rule { .. } => ["", ""],
                Modal::Agent(_) => ["", ""],
                Modal::Approvals(_) if self.project_approvals().is_empty() => ["[Esc] volver", ""],
                Modal::Approvals(_) => ["[↑↓] elegir [y] aprobar [n] rechazar", "[Esc] volver"],
                Modal::Task(_, _) => ["[↑↓] leer [r] reintentar [x] cancelar", "[Esc] volver"],
            }
        } else if self.writing {
            [
                "[Enter] enviar [Shift+Enter] nueva línea",
                "[Esc] dejar de escribir",
            ]
        } else {
            match self.screen {
                Screen::Projects => {
                    let action = self
                        .view
                        .state
                        .projects
                        .get(self.project_index)
                        .map(|project| {
                            if project.team.validate().is_ok() {
                                "abrir"
                            } else if project.team.agents.is_empty() {
                                "crear orquestación"
                            } else {
                                "completar orquestación"
                            }
                        });
                    let registration = if self.cwd.as_ref().is_some_and(|cwd| {
                        !self
                            .view
                            .state
                            .projects
                            .iter()
                            .any(|project| cwd.starts_with(&project.path))
                    }) {
                        "[a] añadir carpeta actual [q] salir"
                    } else {
                        "[a] añadir carpeta [q] salir"
                    };
                    [
                        match action {
                            Some(action) => match action {
                                "abrir" => "[↑↓] mover [Enter] abrir",
                                "crear orquestación" => "[↑↓] mover [Enter] crear orquestación",
                                _ => "[↑↓] mover [Enter] completar orquestación",
                            },
                            None => "",
                        },
                        registration,
                    ]
                }
                Screen::Main if !self.content_focus => [
                    if self.editable_agent().is_some() {
                        "[↑↓] menú [Enter/Tab] entrar [e] editar agente"
                    } else {
                        "[↑↓] menú [Enter/Tab] entrar"
                    },
                    "[Esc] proyectos [q] salir",
                ],
                Screen::Main
                    if self.sidebar == 0
                        && self.project().is_some_and(|p| p.team.agents.is_empty()) =>
                {
                    ["[↑↓] elegir [Enter] crear", "[Esc/Tab] menú [q] salir"]
                }
                Screen::Main if self.sidebar == 0 => [
                    if self.editable_agent().is_some() {
                        "[←→] agente [↑↓] tarea [Enter] ver [e] editar"
                    } else {
                        "[←→] agente [↑↓] tarea [Enter] ver"
                    },
                    "[H/L] ordenar [o] opciones [Esc/Tab] menú",
                ],
                Screen::Main if self.tool_index() == Some(0) => {
                    ["[↑↓] tarea [Enter] ver", "[Esc/Tab] menú [q] salir"]
                }
                Screen::Main if self.tool_index() == Some(1) => {
                    ["[Enter] ver solicitudes", "[Esc/Tab] menú [q] salir"]
                }
                Screen::Main => [
                    "[↑↓/PgUp/PgDn] leer [Enter/i] mensaje [e] editar",
                    "[x] parar [Esc/Tab] menú [q] salir",
                ],
            }
        };
        messages.into_iter().map(Line::from).collect()
    }
}

fn block(title: &str, active: bool) -> Block<'_> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if active {
            ACCENT
        } else {
            Color::Rgb(55, 65, 84)
        }))
}
fn selected(active: bool) -> Style {
    if active {
        Style::default().bg(Color::Rgb(39, 57, 69)).fg(ACCENT)
    } else {
        Style::default()
    }
}
fn center(area: Rect, width: u16, height: u16) -> Rect {
    let w = area.width * width / 100;
    let h = area.height * height / 100;
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn focus_scroll(lines: &[Line<'_>], selected_line: usize, area: Rect) -> u16 {
    let mut before = lines
        .iter()
        .take(selected_line + 1)
        .cloned()
        .collect::<Vec<_>>();
    if let Some(line) = before.last_mut() {
        let text = line.to_string();
        if let Some((prefix, _)) = text.split_once('▏') {
            *line = Line::from(format!("{prefix}▏"));
        }
    }
    let width = usize::from(area.width.max(1));
    let end: usize = before
        .iter()
        .map(|line| textwrap::wrap(&line.to_string(), width).len().max(1))
        .sum();
    u16::try_from(end.saturating_sub(usize::from(area.height))).unwrap_or(u16::MAX)
}

fn effort_name(value: &str) -> String {
    match value {
        "none" => "Ninguno · none".into(),
        "minimal" => "Mínimo · minimal".into(),
        "low" => "Bajo · low".into(),
        "medium" => "Medio · medium".into(),
        "high" => "Alto · high".into(),
        "xhigh" => "Extra alto · xhigh".into(),
        "max" => "Máximo · max".into(),
        "ultra" => "Ultra · ultra".into(),
        other => other.into(),
    }
}

fn center_fixed(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn expand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        directories::BaseDirs::new()
            .map(|dirs| dirs.home_dir().join(rest))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else {
        PathBuf::from(raw)
    }
}

struct TerminalRestore;
impl Drop for TerminalRestore {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), event::DisableBracketedPaste);
        ratatui::restore();
    }
}

pub async fn run(paths: Paths) -> Result<()> {
    let (view_tx, mut view_rx) = watch::channel(View::default());
    let (selection_tx, selection_rx) = watch::channel((None::<Id>, None::<Id>));
    let (commands, mut command_rx) = mpsc::channel::<Command>(32);
    let (notices, mut notice_rx) = mpsc::channel::<(String, Option<(Id, String)>)>(32);
    let socket = paths.socket.clone();
    let worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(400));
        loop {
            let command = tokio::select! {Some(command)=command_rx.recv()=>command,_=interval.tick()=>{let(project,agent)=*selection_rx.borrow();Command::Snapshot{project,agent}},else=>break};
            let snapshot = matches!(command, Command::Snapshot { .. });
            let sent = match &command {
                Command::Send { agent, text, .. } => Some((*agent, text.clone())),
                _ => None,
            };
            match ipc::request(&socket, &command).await {
                Ok(response) => {
                    if let Some(view) = response.view {
                        let _ = view_tx.send(view);
                    }
                    if !snapshot || !response.ok {
                        let _ = notices
                            .send((response.message, if response.ok { sent } else { None }))
                            .await;
                    }
                }
                Err(error) => {
                    let _ = notices.send((format!("{error:#}"), None)).await;
                }
            }
        }
    });
    let mut terminal = ratatui::init();
    let _restore = TerminalRestore;
    execute!(std::io::stdout(), event::EnableBracketedPaste)?;
    let mut events = EventStream::new();
    let mut ui = Ui::default();
    let result=async{
        loop{
            terminal.draw(|frame|ui.draw(frame))?;
            tokio::select!{
                Some(event)=events.next()=>match event?{Event::Key(key)=>{if ui.key(key,&commands){break;}let _=selection_tx.send((ui.project,ui.selected_agent()));},Event::Paste(text)=>ui.paste(&text),_=>{}},
                result=view_rx.changed()=>{result.context("Se cerró el canal de vistas")?;ui.apply_view(view_rx.borrow_and_update().clone());let _=selection_tx.send((ui.project,ui.selected_agent()));},
                Some((notice, sent))=notice_rx.recv()=>{
                    if let Some((agent, text)) = sent { ui.acknowledge_message(agent, &text); }
                    ui.notice=if notice=="Proyecto seleccionado" { String::new() } else { notice };
                },
            }
        }
        Ok::<_,anyhow::Error>(())
    }.await;
    worker.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn editing_preserves_utf8_boundaries() {
        let mut input = Input::new("ñ🙂".into());
        input.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        input.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(input.text, "🙂");
        input.insert("á");
        assert_eq!(input.text, "á🙂");
        input.key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(input.text, "á");
    }

    #[test]
    fn project_picker_prioritizes_current_root_then_recent_projects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let current = temp.path().join("current");
        let recent = temp.path().join("recent");
        std::fs::create_dir(&current)?;
        std::fs::create_dir(current.join("src"))?;
        std::fs::create_dir(&recent)?;
        let project = |name: &str, path: PathBuf, created_at, last_used_at| Project {
            id: Id::new_v4(),
            name: name.into(),
            path,
            team: Team::default(),
            created_at,
            last_used_at,
        };
        let current_project = project("current", current.canonicalize()?, 1, 0);
        let recent_project = project("recent", recent.canonicalize()?, 2, 20_000);
        let older_project = project("older", temp.path().join("older"), 1, 10_000);
        let mut view = View::default();
        view.state.projects = vec![older_project, recent_project, current_project.clone()];

        let mut ui = Ui {
            cwd: Some(current.join("src").canonicalize()?),
            ..Ui::default()
        };
        ui.apply_view(view.clone());
        assert_eq!(ui.view.state.projects[0].id, current_project.id);
        assert_eq!(ui.project_index, 0);
        assert_eq!(ui.view.state.projects[1].name, "recent");
        assert_eq!(ui.view.state.projects[2].name, "older");

        let mut elsewhere = Ui {
            cwd: Some(temp.path().to_path_buf()),
            ..Ui::default()
        };
        elsewhere.apply_view(view);
        assert_eq!(elsewhere.view.state.projects[0].name, "recent");
        assert_eq!(elsewhere.view.state.projects[1].name, "older");
        Ok(())
    }

    #[test]
    fn opening_an_incomplete_orchestration_opens_its_board() {
        let project_id = Id::new_v4();
        let mut team = Team::default();
        team.agents.push(Agent::new("Worker", "Implementation"));
        let mut ui = Ui::default();
        ui.view.state.projects.push(Project {
            id: project_id,
            name: "Incomplete".into(),
            path: PathBuf::from("/tmp/incomplete"),
            team,
            created_at: now(),
            last_used_at: 0,
        });
        let (tx, _rx) = tokio::sync::mpsc::channel(2);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(ui.screen, Screen::Main));
        assert!(ui.content_focus);
        assert_eq!(ui.project, Some(project_id));
    }

    #[test]
    fn project_picker_registers_current_folder_with_a_separate_display_name() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let current = temp.path().canonicalize()?;
        let mut ui = Ui {
            cwd: Some(current.clone()),
            ..Ui::default()
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        ui.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), &tx);
        match ui.modal.as_ref() {
            Some(Modal::AddProject {
                path,
                project_name,
                field,
            }) => {
                assert_eq!(path.text, current.display().to_string());
                assert!(project_name.text.is_empty());
                assert_eq!(*field, 0);
            }
            _ => panic!("expected current directory registration prompt"),
        }
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        ui.key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &tx,
        );
        for character in "Project Alpha".chars() {
            ui.key(
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
                &tx,
            );
        }
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        match rx.try_recv()? {
            Command::AddProject { path, name } => {
                assert_eq!(path, current);
                assert_eq!(name.as_deref(), Some("Project Alpha"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn project_team_flow_chat_and_modals_render_at_supported_sizes() -> Result<()> {
        let team = Team::standard(None);
        let project = Id::new_v4();
        let mut ui = Ui::default();
        ui.view.state.projects.push(Project {
            id: project,
            name: "Proyecto ñ".into(),
            path: "/tmp/project".into(),
            team,
            created_at: now(),
            last_used_at: 0,
        });
        ui.project = Some(project);
        for (width, height) in [(40, 12), (60, 16), (80, 24), (120, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            for screen in [Screen::Projects, Screen::Main] {
                ui.screen = screen;
                terminal.draw(|frame| ui.draw(frame))?;
            }
            ui.sidebar = 1;
            ui.writing = true;
            ui.input = Input::new("Mensaje con ñ y 🙂\notra línea".into());
            terminal.draw(|frame| ui.draw(frame))?;
            for modal in [
                Modal::AddProject {
                    path: Input::default(),
                    project_name: Input::default(),
                    field: 0,
                },
                Modal::Approvals(0),
                Modal::BoardOptions(0),
                Modal::Agent(Box::new(AgentForm::new(
                    Agent::new("Agente", "Función"),
                    false,
                ))),
            ] {
                ui.modal = Some(modal);
                terminal.draw(|frame| ui.draw(frame))?;
            }
            ui.modal = None;
            ui.writing = false;
        }
        Ok(())
    }
    #[test]
    fn reviewer_rules_use_the_same_editor_from_chat_and_kanban() -> Result<()> {
        let team = Team::standard(None);
        let reviewer = team.agents[2].id;
        let implementer = team.agents[1].id;
        let project = Id::new_v4();
        let mut ui = Ui::default();
        ui.view.state.projects.push(Project {
            id: project,
            name: "Demo".into(),
            path: "/tmp/demo".into(),
            team,
            created_at: now(),
            last_used_at: 0,
        });
        ui.project = Some(project);
        let (tx, mut rx) = mpsc::channel(4);
        ui.screen = Screen::Main;
        ui.sidebar = 3;
        ui.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE), &tx);
        assert!(matches!(&ui.modal, Some(Modal::Agent(form)) if form.agent.id == reviewer));
        ui.modal = None;
        ui.sidebar = 0;
        ui.board_index = 2;
        ui.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE), &tx);
        let Some(Modal::Agent(form)) = &mut ui.modal else {
            anyhow::bail!("Editor")
        };
        assert_eq!(form.agent.id, reviewer);
        form.field = AGENT_CRITERIA;
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), &tx);
        ui.paste("Necesita una segunda revisión");
        let Some(Modal::Rule { result, .. }) = &ui.modal else {
            anyhow::bail!("Regla")
        };
        assert!(result.starts_with("rule_"));
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| ui.draw(frame))?;
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Condición"));
        assert!(text.contains("Enviar a"));
        assert!(!text.contains("rule_"));
        ui.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            &tx,
        );
        let Command::SaveAgent { agent, .. } = rx.try_recv()? else {
            anyhow::bail!("Save")
        };
        assert_eq!(agent.review_rules.len(), 2);
        assert!(agent.review_rules[1].result.starts_with("rule_"));
        assert_eq!(
            agent.review_rules[1].target,
            ReviewTarget::Agent { agent: implementer }
        );
        Ok(())
    }

    #[test]
    fn agent_form_only_shows_reviewer_criteria_and_groups_permissions() -> Result<()> {
        let mut ui = main_ui();
        let worker = ui.board_agents()[1];
        ui.edit_agent(worker);
        let field_count = match &ui.modal {
            Some(Modal::Agent(form)) => form.field_count(),
            _ => anyhow::bail!("Editor"),
        };
        assert_eq!(field_count, AGENT_CRITERIA);
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| ui.draw(frame))?;
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Permisos"));
        assert!(text.contains("Acceso"));
        assert!(text.contains("Aprobaciones"));
        assert!(!text.contains("Función"));
        assert!(!text.contains("Criterios de revisión"));

        let Some(Modal::Agent(form)) = &mut ui.modal else {
            anyhow::bail!("Editor")
        };
        form.agent.kind = AgentKind::Reviewer;
        assert_eq!(form.field_count(), AGENT_CRITERIA + 1);
        form.field = AGENT_CRITERIA;
        let (tx, _) = mpsc::channel(4);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(ui.modal, Some(Modal::Rules(_, _))));
        Ok(())
    }

    #[test]
    fn reasoning_efforts_follow_the_selected_model_catalog() -> Result<()> {
        let mut ui = main_ui();
        ui.view.models = vec![
            Model {
                id: "model-a".into(),
                label: "Modelo A".into(),
                is_default: true,
                default_reasoning_effort: Some("medium".into()),
                supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .map(|value| ReasoningEffort {
                        value: value.into(),
                        label: format!("Detalle {value}"),
                    })
                    .collect(),
            },
            Model {
                id: "model-b".into(),
                label: "Modelo B".into(),
                is_default: false,
                default_reasoning_effort: Some("low".into()),
                supported_reasoning_efforts: ["low", "medium"]
                    .into_iter()
                    .map(|value| ReasoningEffort {
                        value: value.into(),
                        label: format!("Detalle {value}"),
                    })
                    .collect(),
            },
        ];
        ui.edit_agent(ui.board_agents()[1]);
        let (tx, _) = mpsc::channel(4);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_REASONING;
        }
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        assert!(ui.notice.contains("Elige un modelo"));

        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_MODEL;
        }
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        assert!(matches!(
            &ui.modal,
            Some(Modal::Agent(form)) if form.agent.reasoning_effort.as_deref() == Some("high")
        ));

        ui.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        assert!(matches!(
            &ui.modal,
            Some(Modal::Agent(form))
                if form.agent.model.as_deref() == Some("model-b")
                    && form.agent.reasoning_effort.is_none()
        ));
        Ok(())
    }

    #[test]
    fn instructions_heading_is_not_highlighted_with_its_text() -> Result<()> {
        let mut ui = main_ui();
        ui.edit_agent(ui.board_agents()[1]);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_INSTRUCTIONS;
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| ui.draw(frame))?;
        let buffer = terminal.backend().buffer();
        let heading = (0..24)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .find(|(x, y)| {
                buffer
                    .cell((*x, *y))
                    .is_some_and(|cell| cell.symbol() == "I")
                    && (0..80).any(|x| {
                        buffer
                            .cell((x, *y))
                            .is_some_and(|cell| cell.symbol() == "n")
                    })
            })
            .context("No se ve el título de Instrucciones")?;
        let selected_background = Color::Rgb(39, 57, 69);
        assert_ne!(
            buffer.cell(heading).map(|cell| cell.bg),
            Some(selected_background)
        );
        assert!(
            !buffer
                .cell(heading)
                .is_some_and(|cell| cell.modifier.contains(Modifier::UNDERLINED))
        );
        assert_eq!(
            buffer.cell((heading.0, heading.1 + 1)).map(|cell| cell.bg),
            Some(selected_background)
        );
        Ok(())
    }

    #[test]
    fn shift_enter_adds_a_line_to_agent_instructions() -> Result<()> {
        let mut ui = main_ui();
        let worker = ui.board_agents()[1];
        ui.edit_agent(worker);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_INSTRUCTIONS;
        }
        let (tx, _) = mpsc::channel(4);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT), &tx);
        let Some(Modal::Agent(form)) = &ui.modal else {
            anyhow::bail!("Editor")
        };
        assert!(form.fields[1].text.contains('\n'));
        Ok(())
    }

    #[test]
    fn promoting_an_agent_to_principal_is_clear_before_save() -> Result<()> {
        let mut ui = main_ui();
        let worker = ui.board_agents()[1];
        ui.edit_agent(worker);
        let (tx, mut rx) = mpsc::channel(4);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = 1;
        }
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| ui.draw(frame))?;
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Al guardar, sustituirá al Principal actual."));
        ui.key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            &tx,
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::SaveAgent {
                orchestrator: true,
                agent,
                ..
            }) if agent.kind == AgentKind::Principal
        ));
        Ok(())
    }

    #[test]
    fn footer_survives_modals_and_sidebar_tools_are_reachable() -> Result<()> {
        let team = Team::standard(None);
        let project = Id::new_v4();
        let mut ui = Ui::default();
        ui.view.state.projects.push(Project {
            id: project,
            name: "Demo".into(),
            path: "/tmp/demo".into(),
            team,
            created_at: now(),
            last_used_at: 0,
        });
        ui.project = Some(project);
        ui.screen = Screen::Main;
        ui.view.codex_status = "Codex conectado".into();
        let (tx, _) = mpsc::channel(4);
        for (index, tool) in [(1, Some(0)), (2, Some(1)), (3, None)] {
            ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
            assert_eq!(ui.tool_index(), tool, "item {index}");
        }
        ui.modal = Some(Modal::Agent(Box::new(AgentForm::new(
            Agent::new("Worker", "Role"),
            false,
        ))));
        for (width, height) in [(60, 16), (80, 24), (120, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| ui.draw(frame))?;
            let row: String = (0..width)
                .filter_map(|x| terminal.backend().buffer().cell((x, height - 1)))
                .map(|cell| cell.symbol())
                .collect();
            assert!(row.starts_with("Codex conectado"));
            let help: String = (0..width)
                .filter_map(|x| terminal.backend().buffer().cell((x, height - 3)))
                .map(|cell| cell.symbol())
                .collect();
            assert!(!help.contains("Ctrl+S"));
            let text: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(text.contains("[Ctrl+S] guardar"));
        }
        Ok(())
    }
    #[test]
    fn reviewer_criteria_help_stays_inside_its_window_and_above_status() -> Result<()> {
        let mut ui = main_ui();
        ui.view.codex_status = "Codex conectado".into();
        let mut reviewer = Agent::new("Revisor", "Revisión");
        reviewer.kind = AgentKind::Reviewer;
        reviewer.review_rules.push(ReviewRule {
            result: "changes_requested".into(),
            criterion: "Comprueba los requisitos".into(),
            target: ReviewTarget::Next,
        });
        let form = AgentForm::new(reviewer, false);

        for (modal, expected_help) in [
            (
                Modal::Rules(Box::new(form.clone()), 0),
                "[↑↓] regla · [a] añadir · [Enter] editar · [d] borrar",
            ),
            (
                Modal::Rule {
                    form: Box::new(form),
                    index: 0,
                    result: "changes_requested".into(),
                    criterion: Input::new("Comprueba los requisitos".into()),
                    target: ReviewTarget::Next,
                    field: 0,
                },
                "[Tab/Shift+Tab] campo · [←→] destino · [Enter] aceptar",
            ),
        ] {
            ui.modal = Some(modal);
            let width = 100;
            let height = 28;
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| ui.draw(frame))?;
            let buffer = terminal.backend().buffer();
            let row_text = |y| -> String {
                (0..width)
                    .filter_map(|x| buffer.cell((x, y)))
                    .map(|cell| cell.symbol())
                    .collect()
            };

            assert!((0..height - 3).any(|y| row_text(y).contains(expected_help)));
            assert!(!(height - 3..height - 1).any(|y| row_text(y).contains(expected_help)));
            assert!(row_text(height - 1).starts_with("Codex conectado"));
        }
        Ok(())
    }

    fn main_ui() -> Ui {
        let project = Id::new_v4();
        let mut ui = Ui {
            project: Some(project),
            screen: Screen::Main,
            cwd: None,
            ..Ui::default()
        };
        ui.view.state.projects.push(Project {
            id: project,
            name: "Demo".into(),
            path: "/tmp/demo".into(),
            team: Team::standard(None),
            created_at: now(),
            last_used_at: 0,
        });
        ui
    }

    #[test]
    fn enter_and_escape_traverse_panel_menu_and_project_levels() {
        let mut ui = main_ui();
        let (tx, _rx) = mpsc::channel(8);
        ui.sidebar = 2; // Agent conversation.
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(ui.screen == Screen::Main && ui.content_focus);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        assert_eq!(ui.sidebar, 2);
        ui.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE), &tx);
        assert!(
            matches!(&ui.modal, Some(Modal::Agent(form)) if form.agent.kind == AgentKind::General)
        );
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        assert!(ui.content_focus);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        assert!(ui.screen == Screen::Main && !ui.content_focus);
        ui.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), &tx);
        assert!(ui.content_focus);
        ui.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        assert!(ui.screen == Screen::Projects);
        ui.content_focus = true;
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(ui.screen == Screen::Main && !ui.content_focus);
    }

    #[test]
    fn drafts_and_late_acknowledgments_stay_with_their_agent() {
        let mut ui = main_ui();
        let (tx, mut rx) = mpsc::channel(8);
        ui.sidebar = 1;
        ui.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &tx);
        let first = ui.selected_agent().unwrap_or_default();
        ui.paste("Primer encargo");
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(
            matches!(rx.try_recv(), Ok(Command::Send { text, .. }) if text == "Primer encargo")
        );
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &tx);
        assert!(ui.input.text.is_empty());
        ui.paste("Borrador distinto");
        ui.acknowledge_message(first, "Primer encargo");
        assert_eq!(ui.input.text, "Borrador distinto");
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &tx);
        assert!(ui.input.text.is_empty());
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &tx);
        assert_eq!(ui.input.text, "Borrador distinto");
    }

    #[test]
    fn failed_enqueue_keeps_the_message_editor_and_draft() {
        let mut ui = main_ui();
        let (tx, rx) = mpsc::channel(1);
        ui.sidebar = 1;
        ui.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &tx);
        ui.paste("Conservar");
        drop(rx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(ui.writing);
        assert_eq!(ui.input.text, "Conservar");
    }

    #[test]
    fn portable_column_reorder_keeps_the_selected_agent_after_refresh() -> Result<()> {
        let mut ui = main_ui();
        let (tx, mut rx) = mpsc::channel(4);
        ui.content_focus = true;
        ui.board_index = 1;
        let selected = ui.board_agents()[1];
        ui.key(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::SHIFT), &tx);
        assert_eq!(ui.board_index, 1);
        let Command::ReorderAgents { agents, .. } = rx.try_recv()? else {
            anyhow::bail!("Reorder")
        };
        let mut view = ui.view.clone();
        view.state.projects[0].team.rebuild_flow(&agents)?;
        ui.apply_view(view);
        assert_eq!(ui.board_agents()[ui.board_index], selected);
        assert_eq!(ui.board_index, 2);
        ui.key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE), &tx);
        assert_eq!(ui.board_index, 1);
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn multiline_cursor_and_editor_options_move_in_both_directions() {
        let mut input = Input::new("ñ🙂\náb\nZ".into());
        input.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        input.insert("!");
        assert_eq!(input.text, "ñ🙂\ná!b\nZ");
        input.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        input.insert("?");
        assert_eq!(input.text, "ñ🙂?\ná!b\nZ");
        input.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert!(input.text.is_char_boundary(input.cursor));
        let mut ui = main_ui();
        let (tx, _rx) = mpsc::channel(4);
        ui.edit_agent(ui.board_agents()[1]);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_ACCESS;
        }
        ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE), &tx);
        assert!(
            matches!(&ui.modal, Some(Modal::Agent(form)) if form.agent.access == Access::Workspace)
        );
    }
    #[test]
    fn long_agent_instructions_keep_the_focused_cursor_visible() -> Result<()> {
        let mut ui = main_ui();
        ui.edit_agent(ui.board_agents()[1]);
        if let Some(Modal::Agent(form)) = &mut ui.modal {
            form.field = AGENT_INSTRUCTIONS;
            form.fields[1] = Input::new(
                (0..20)
                    .map(|i| format!("Línea {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        let mut terminal = Terminal::new(TestBackend::new(60, 16))?;
        terminal.draw(|frame| ui.draw(frame))?;
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Línea 19▏"));
        Ok(())
    }
    #[test]
    fn navigation_entries_have_no_global_letter_shortcuts() {
        let mut ui = main_ui();
        let (tx, mut rx) = mpsc::channel(4);
        for focused in [false, true] {
            ui.content_focus = focused;
            for code in ['c', 'a'] {
                ui.key(KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE), &tx);
                assert_eq!(ui.sidebar, 0);
                assert!(ui.modal.is_none());
                assert_eq!(ui.content_focus, focused);
            }
        }
        assert!(rx.try_recv().is_err());
        ui.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &tx);
        assert!(matches!(ui.modal, Some(Modal::BoardOptions(_))));
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(ui.modal, Some(Modal::Agent(_))));
    }

    #[test]
    fn only_the_real_focus_has_an_active_border() -> Result<()> {
        let mut ui = main_ui();
        let (tx, _rx) = mpsc::channel(4);
        let mut terminal = Terminal::new(TestBackend::new(120, 40))?;
        for sidebar in [0, 4, 5, 1] {
            ui.sidebar = sidebar;
            ui.content_focus = false;
            terminal.draw(|frame| ui.draw(frame))?;
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer.cell((0, 4)).map(|cell| cell.fg), Some(ACCENT));
            assert_ne!(buffer.cell((25, 4)).map(|cell| cell.fg), Some(ACCENT));
            ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
            terminal.draw(|frame| ui.draw(frame))?;
            let buffer = terminal.backend().buffer();
            assert_ne!(buffer.cell((0, 4)).map(|cell| cell.fg), Some(ACCENT));
            assert_eq!(buffer.cell((25, 4)).map(|cell| cell.fg), Some(ACCENT));
            ui.modal = Some(Modal::Approvals(0));
            terminal.draw(|frame| ui.draw(frame))?;
            let buffer = terminal.backend().buffer();
            assert_ne!(buffer.cell((0, 4)).map(|cell| cell.fg), Some(ACCENT));
            assert_ne!(buffer.cell((119, 4)).map(|cell| cell.fg), Some(ACCENT));
            ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
            assert!(ui.content_focus);
        }
        Ok(())
    }
    #[test]
    fn empty_board_offers_base_template_and_scratch() -> Result<()> {
        let mut ui = main_ui();
        ui.view.state.projects[0].team = Team::default();
        ui.content_focus = true;
        let (tx, mut rx) = mpsc::channel(4);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(rx.try_recv()?, Command::SetupStandard { .. }));
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(ui.modal.is_none());
        assert!(ui.notice.contains("No hay plantillas"));
        ui.view.state.templates.push(TeamTemplate {
            id: Id::new_v4(),
            name: "Base".into(),
            team: Team::standard(None),
            created_at: now(),
        });
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(ui.modal, Some(Modal::TemplateSelect(_))));
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(
            matches!(&ui.modal, Some(Modal::Agent(form)) if form.agent.kind == AgentKind::Principal)
        );
        Ok(())
    }

    #[test]
    fn board_options_keep_agent_and_template_actions_without_team_section() {
        let mut ui = main_ui();
        let (tx, _rx) = mpsc::channel(4);
        ui.content_focus = true;
        ui.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(matches!(ui.modal, Some(Modal::TemplateName(_))));
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx);
        assert!(
            matches!(&ui.modal, Some(Modal::Agent(form)) if form.agent.kind == AgentKind::General)
        );
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx);
        let mut order = Vec::new();
        for _ in 0..5 {
            ui.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &tx);
            order.push(ui.sidebar);
        }
        assert_eq!(order, vec![4, 5, 1, 2, 3]);
    }
    #[test]
    fn edit_hint_and_key_only_apply_to_a_real_agent_selection() {
        let (tx, _rx) = mpsc::channel(4);
        for (sidebar, focused, expected) in [
            (0, false, false),
            (0, true, true),
            (1, false, true),
            (1, true, true),
            (2, false, true),
            (3, true, true),
            (4, false, false),
            (4, true, false),
            (5, false, false),
            (5, true, false),
        ] {
            let mut ui = main_ui();
            ui.sidebar = sidebar;
            ui.content_focus = focused;
            let help = ui
                .help()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(
                help.contains("[e]"),
                expected,
                "sidebar {sidebar}, focused {focused}"
            );
            ui.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE), &tx);
            assert_eq!(matches!(ui.modal, Some(Modal::Agent(_))), expected);
            if !expected {
                assert_eq!(ui.content_focus, focused);
            }
        }
        let mut ui = main_ui();
        ui.view.state.projects[0].team = Team::default();
        ui.content_focus = true;
        assert!(
            !ui.help()
                .iter()
                .any(|line| line.to_string().contains("[e]"))
        );
        ui.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE), &tx);
        assert!(ui.modal.is_none());
        assert!(ui.content_focus);
    }
}
