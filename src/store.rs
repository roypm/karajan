use crate::domain::{Id, Message, RunReport, State};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::path::Path;

/// Single-owner repository, used only by the engine actor. No connection is shared.
pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path).context("No se pudo abrir la base de datos")?;
        connection.busy_timeout(std::time::Duration::from_secs(3))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS state (id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL, payload TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS messages (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, agent TEXT NOT NULL, role TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS messages_agent ON messages(agent, seq);")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS tool_calls (id TEXT PRIMARY KEY, result TEXT NOT NULL);",
        )?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS run_results (id TEXT PRIMARY KEY, payload TEXT NOT NULL);",
        )?;
        let version: Option<i64> = connection
            .query_row("SELECT version FROM state WHERE id=1", [], |r| r.get(0))
            .optional()?;
        anyhow::ensure!(
            version.is_none_or(|v| v == 1),
            "Versión de datos incompatible; se conserva la base sin modificar su contenido"
        );
        Ok(Self { connection })
    }

    pub fn load(&self) -> Result<State> {
        let text: Option<String> = self
            .connection
            .query_row("SELECT payload FROM state WHERE id=1", [], |r| r.get(0))
            .optional()?;
        text.map(|s| serde_json::from_str(&s).context("Estado persistido inválido"))
            .unwrap_or_else(|| Ok(State::default()))
    }

    pub fn save(&mut self, state: &State) -> Result<()> {
        let payload = serde_json::to_string(state)?;
        let tx = self.connection.transaction()?;
        tx.execute("INSERT INTO state(id,version,payload) VALUES(1,1,?1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload", [&payload])?;
        tx.commit()?;
        Ok(())
    }

    pub fn message(&self, message: &Message) -> Result<()> {
        self.connection.execute("INSERT INTO messages(id,agent,role,text,at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET text=excluded.text",
            params![message.id, message.agent.to_string(), message.role, message.text, i64::try_from(message.at)?])?;
        Ok(())
    }

    pub fn messages(&self, agent: Id) -> Result<Vec<Message>> {
        let mut stmt = self.connection.prepare_cached("SELECT id,role,text,at FROM (SELECT seq,id,role,text,at FROM messages WHERE agent=?1 ORDER BY seq DESC LIMIT 200) ORDER BY seq")?;
        let rows = stmt.query_map([agent.to_string()], |r| {
            Ok(Message {
                id: r.get(0)?,
                agent,
                role: r.get(1)?,
                text: r.get(2)?,
                at: r.get::<_, i64>(3)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn has_history(&self, agent: Id) -> Result<bool> {
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE agent=?1)",
            [agent.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn tool_result(&self, id: &str) -> Result<Option<Value>> {
        let result: Option<String> = self
            .connection
            .query_row("SELECT result FROM tool_calls WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        result
            .map(|s| serde_json::from_str(&s).context("Resultado de herramienta inválido"))
            .transpose()
    }

    pub fn run_result(&self, id: Id) -> Result<Option<RunReport>> {
        let text: Option<String> = self
            .connection
            .query_row(
                "SELECT payload FROM run_results WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        text.map(|s| serde_json::from_str(&s).context("Registro de ejecución inválido"))
            .transpose()
    }

    pub fn save_runs(&mut self, state: &State, reports: &[RunReport]) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("INSERT INTO state(id,version,payload) VALUES(1,1,?1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",[serde_json::to_string(state)?])?;
        for report in reports {
            tx.execute("INSERT INTO run_results(id,payload) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",params![report.run.id.to_string(),serde_json::to_string(report)?])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn conversation(
        &self,
        agent: Id,
        before: Option<&str>,
        limit: u32,
    ) -> Result<(Vec<Message>, Option<String>)> {
        anyhow::ensure!(
            (1..=200).contains(&limit),
            "El límite de mensajes debe estar entre 1 y 200"
        );
        let cursor = match before {
            Some(id) => self
                .connection
                .query_row(
                    "SELECT seq FROM messages WHERE agent=?1 AND id=?2",
                    params![agent.to_string(), id],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                .context("Cursor de conversación desconocido")?,
            None => i64::MAX,
        };
        let mut stmt=self.connection.prepare_cached("SELECT id,role,text,at FROM messages WHERE agent=?1 AND seq<?2 ORDER BY seq DESC LIMIT ?3")?;
        let mut rows = stmt
            .query_map(
                params![agent.to_string(), cursor, i64::from(limit) + 1],
                |r| {
                    Ok(Message {
                        id: r.get(0)?,
                        agent,
                        role: r.get(1)?,
                        text: r.get(2)?,
                        at: r.get::<_, i64>(3)?.max(0) as u64,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let next = if more {
            rows.last().map(|m| m.id.clone())
        } else {
            None
        };
        rows.reverse();
        Ok((rows, next))
    }

    /// The task and its tool acknowledgment commit together, making replay idempotent.
    pub fn save_tool_result(&mut self, state: &State, id: &str, result: &Value) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("INSERT INTO state(id,version,payload) VALUES(1,1,?1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",[serde_json::to_string(state)?])?;
        tx.execute(
            "INSERT INTO tool_calls(id,result) VALUES(?1,?2)",
            params![id, serde_json::to_string(result)?],
        )?;
        tx.commit()?;
        Ok(())
    }
}
