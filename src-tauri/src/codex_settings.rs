//! Task-owned startup choices; defaults are intentionally not resolved into a model.
use crate::workflow::AgentKind;
use rusqlite::{Connection, OptionalExtension, params};

/// Alias models Claude Code accepts on `--model`. Kept as a static list because
/// the CLI has no JSON catalog command; refresh it when upstream aliases change.
pub const CLAUDE_MODELS: &[&str] = &[
    "default", "best", "fable", "sonnet", "opus", "haiku", "sonnet[1m]", "opus[1m]",
    "fable[1m]", "opusplan",
];
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Settings {
    pub fn explicit(&self) -> bool {
        self.model.is_some() || self.effort.is_some()
    }
    /// Shape check that applies to every kind; kind-specific membership is
    /// checked by `validate_for`.
    pub fn validate(&self) -> Result<(), String> {
        for value in [&self.model, &self.effort].into_iter().flatten() {
            if value.is_empty()
                || value.len() > 160
                || !value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._/[]".contains(&c))
            {
                return Err("model.invalid_settings".into());
            }
        }
        Ok(())
    }
    /// Claude's CLI only warns on an unknown model or effort, so the app has to
    /// reject unsupported values itself.
    pub fn validate_for(&self, kind: AgentKind) -> Result<(), String> {
        self.validate()?;
        if kind != AgentKind::Claude {
            return Ok(());
        }
        if let Some(model) = &self.model {
            if !CLAUDE_MODELS.contains(&model.as_str()) {
                return Err("model.unavailable".into());
            }
        }
        if let Some(effort) = &self.effort {
            if !CLAUDE_EFFORTS.contains(&effort.as_str()) {
                return Err("model.effort_unavailable".into());
            }
        }
        Ok(())
    }
    /// Codex startup arguments. Claude uses `args_for` instead.
    pub fn args(&self) -> Vec<String> {
        self.args_for(AgentKind::Codex)
    }
    pub fn args_for(&self, kind: AgentKind) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(model) = &self.model {
            args.extend(["--model".into(), model.clone()]);
        }
        if let Some(effort) = &self.effort {
            match kind {
                AgentKind::Codex => {
                    args.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")])
                }
                AgentKind::Claude => args.extend(["--effort".into(), effort.clone()]),
            }
        }
        args
    }
}

pub fn init(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_codex_settings (
        task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE, model TEXT, effort TEXT);
        CREATE TABLE IF NOT EXISTS last_codex_settings (
        id INTEGER PRIMARY KEY CHECK(id=1), model TEXT, effort TEXT);
        CREATE TABLE IF NOT EXISTS start_codex_settings (
        operation_id TEXT PRIMARY KEY REFERENCES lifecycle_operations(id), model TEXT, effort TEXT);
        CREATE TABLE IF NOT EXISTS codex_catalog_cache (
        machine_id TEXT NOT NULL, cwd TEXT NOT NULL, catalog TEXT NOT NULL, PRIMARY KEY(machine_id,cwd));
        INSERT OR IGNORE INTO schema_migrations(version) VALUES(15);")?;
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=20)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let tx = db.unchecked_transaction()?;
        // The old singleton cannot identify its Workspace. Seed each Project from
        // its newest retained task (including archived tasks), or Codex defaults.
        tx.execute_batch(
            "CREATE TABLE workspace_codex_settings (
                project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
                model TEXT, effort TEXT);
            INSERT INTO workspace_codex_settings(project_id,model,effort)
                SELECT p.id,s.model,s.effort FROM projects p
                LEFT JOIN tasks t ON t.id=(SELECT newest.id FROM tasks newest
                    WHERE newest.project_id=p.id ORDER BY newest.created_at DESC,newest.id DESC LIMIT 1)
                LEFT JOIN task_codex_settings s ON s.task_id=t.id;
            INSERT INTO schema_migrations(version) VALUES(20);",
        )?;
        tx.commit()?;
    }
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=23)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let tx = db.unchecked_transaction()?;
        // Migration 23: add `kind` to the settings tables so Codex and Claude can
        // carry independent defaults, and rename the session column. RENAME COLUMN
        // (SQLite 3.25+, bundled here) rewrites references in triggers and views,
        // so existing columns such as machine_id and their triggers are preserved.
        let has_kind: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_codex_settings') WHERE name='kind')",
            [],
            |r| r.get(0),
        )?;
        if !has_kind {
            tx.execute_batch(
                "ALTER TABLE task_codex_settings ADD COLUMN kind TEXT NOT NULL DEFAULT 'codex';
                 ALTER TABLE start_codex_settings ADD COLUMN kind TEXT NOT NULL DEFAULT 'codex';
                 ALTER TABLE last_codex_settings ADD COLUMN kind TEXT NOT NULL DEFAULT 'codex';",
            )?;
        }
        // Composite primary keys are part of the target shape, so a table whose
        // primary key does not yet include kind is rebuilt in place.
        let pk_lacks_kind = |table: &str| -> rusqlite::Result<bool> {
            tx.query_row(
                &format!("SELECT NOT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE pk>0 AND name='kind')"),
                [],
                |r| r.get(0),
            )
        };
        if pk_lacks_kind("task_codex_settings")? {
            tx.execute_batch("
                CREATE TABLE task_codex_settings_new (
                    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                    kind TEXT NOT NULL DEFAULT 'codex',
                    model TEXT,
                    effort TEXT,
                    PRIMARY KEY(task_id, kind)
                );
                INSERT INTO task_codex_settings_new(task_id, kind, model, effort)
                    SELECT task_id, kind, model, effort FROM task_codex_settings;
                DROP TABLE task_codex_settings;
                ALTER TABLE task_codex_settings_new RENAME TO task_codex_settings;
            ")?;
        }
        if pk_lacks_kind("start_codex_settings")? {
            tx.execute_batch("
                CREATE TABLE start_codex_settings_new (
                    operation_id TEXT NOT NULL REFERENCES lifecycle_operations(id),
                    kind TEXT NOT NULL DEFAULT 'codex',
                    model TEXT,
                    effort TEXT,
                    PRIMARY KEY(operation_id, kind)
                );
                INSERT INTO start_codex_settings_new(operation_id, kind, model, effort)
                    SELECT operation_id, kind, model, effort FROM start_codex_settings;
                DROP TABLE start_codex_settings;
                ALTER TABLE start_codex_settings_new RENAME TO start_codex_settings;
            ")?;
        }
        if pk_lacks_kind("codex_catalog_cache")? {
            tx.execute_batch("
                CREATE TABLE codex_catalog_cache_new (
                    machine_id TEXT NOT NULL,
                    cwd TEXT NOT NULL,
                    kind TEXT NOT NULL DEFAULT 'codex',
                    catalog TEXT NOT NULL,
                    PRIMARY KEY(machine_id, cwd, kind)
                );
                INSERT INTO codex_catalog_cache_new(machine_id, cwd, kind, catalog)
                    SELECT machine_id, cwd, 'codex', catalog FROM codex_catalog_cache;
                DROP TABLE codex_catalog_cache;
                ALTER TABLE codex_catalog_cache_new RENAME TO codex_catalog_cache;
            ")?;
        }
        tx.execute_batch("
            CREATE TABLE IF NOT EXISTS workspace_agent_settings (
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                kind TEXT NOT NULL DEFAULT 'codex',
                model TEXT,
                effort TEXT,
                PRIMARY KEY(project_id, kind)
            );
        ")?;
        let has_old_workspace: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='workspace_codex_settings')",
            [],
            |r| r.get(0),
        )?;
        if has_old_workspace {
            tx.execute_batch("
                INSERT OR IGNORE INTO workspace_agent_settings(project_id, kind, model, effort)
                    SELECT project_id, 'codex', model, effort FROM workspace_codex_settings;
                DROP TABLE workspace_codex_settings;
            ")?;
        }
        // Guarded so a delete-and-reinit (tests, interrupted upgrades) is a no-op
        // when the column is already renamed.
        let has_old: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_sessions') WHERE name='codex_session_id')",
            [],
            |r| r.get(0),
        )?;
        if has_old {
            tx.execute_batch(
                "ALTER TABLE task_sessions RENAME COLUMN codex_session_id TO agent_session_id;",
            )?;
        }
        tx.execute_batch("INSERT INTO schema_migrations(version) VALUES(23);")?;
        tx.commit()?;
    }
    Ok(())
}

/// The agent kind a task launches. Missing rows fall back to Codex so legacy
/// callers keep their previous behaviour.
pub fn task_kind(db: &Connection, task: &str) -> Result<AgentKind, String> {
    let kind: Option<String> = db
        .query_row("SELECT agent_kind FROM tasks WHERE id=?1", [task], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(kind
        .as_deref()
        .and_then(AgentKind::parse)
        .unwrap_or(AgentKind::Codex))
}

/// The task's own settings. Kind comes from the task row so a task can never
/// read another kind's row.
pub fn read(db: &Connection, task: &str) -> Result<Settings, String> {
    db.query_row(
        "SELECT model,effort FROM task_codex_settings WHERE task_id=?1
         AND kind=COALESCE((SELECT agent_kind FROM tasks WHERE id=?1),'codex')",
        [task],
        |r| {
            Ok(Settings {
                model: r.get(0)?,
                effort: r.get(1)?,
            })
        },
    )
    .optional()
    .map(|v| v.unwrap_or_default())
    .map_err(|e| e.to_string())
}

pub fn last(db: &Connection, project: &str, kind: AgentKind) -> Result<Settings, String> {
    db.query_row(
        "SELECT s.model,s.effort FROM projects p
        LEFT JOIN workspace_agent_settings s ON s.project_id=p.id AND s.kind=?2 WHERE p.id=?1",
        params![project, kind.as_str()],
        |r| {
            Ok(Settings {
                model: r.get(0)?,
                effort: r.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "workspace.project_missing".into())
}

pub fn editable(db: &Connection, task: &str) -> Result<bool, String> {
    db.query_row("SELECT status='todo' AND archived_at IS NULL
        AND NOT EXISTS(SELECT 1 FROM task_sessions WHERE task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM task_bindings WHERE task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM lifecycle_operations WHERE task_id=t.id AND state IN ('pending','unknown'))
        AND NOT EXISTS(SELECT 1 FROM dispatch_operations WHERE task_id=t.id AND state IN ('pending','unknown','sent'))
        FROM tasks t WHERE id=?1", [task], |r| r.get(0)).map_err(|e| e.to_string())
}

pub fn save(
    db: &Connection,
    task: &str,
    settings: &Settings,
    remember: bool,
) -> Result<(), String> {
    let kind = task_kind(db, task)?;
    settings.validate_for(kind)?;
    if read(db, task)? != *settings && !editable(db, task)? {
        return Err("model.settings_locked".into());
    }
    if settings.explicit() && (remember || read(db, task)? != *settings) {
        let (machine,cwd): (String,String) = db.query_row("SELECT p.machine_id,p.root_path FROM projects p JOIN tasks t ON t.project_id=p.id WHERE t.id=?1", [task], |r| Ok((r.get(0)?,r.get(1)?))).map_err(|e| e.to_string())?;
        if kind == AgentKind::Codex {
            if let Some(catalog) = crate::codex_catalog::cached(db, &machine, &cwd)? {
                catalog.validate(settings)?;
            }
        }
    }
    db.execute(
        "INSERT INTO task_codex_settings(task_id,kind,model,effort) VALUES(?1,?4,?2,?3)
        ON CONFLICT(task_id,kind) DO UPDATE SET model=excluded.model,effort=excluded.effort",
        params![task, settings.model, settings.effort, kind.as_str()],
    )
    .map_err(|e| e.to_string())?;
    if remember {
        db.execute(
            "INSERT INTO workspace_agent_settings(project_id,kind,model,effort)
            SELECT project_id,?4,?2,?3 FROM tasks WHERE id=?1
            ON CONFLICT(project_id,kind) DO UPDATE SET model=excluded.model,effort=excluded.effort",
            params![task, settings.model, settings.effort, kind.as_str()],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn freeze(db: &Connection, task: &str, operation: &str) -> Result<Settings, String> {
    let kind = task_kind(db, task)?;
    let settings = read(db, task)?;
    db.execute(
        "INSERT OR IGNORE INTO start_codex_settings(operation_id,kind,model,effort) VALUES(?1,?4,?2,?3)",
        params![operation, settings.model, settings.effort, kind.as_str()],
    )
    .map_err(|e| e.to_string())?;
    db.query_row(
        "SELECT model,effort FROM start_codex_settings WHERE operation_id=?1",
        [operation],
        |r| {
            Ok(Settings {
                model: r.get(0)?,
                effort: r.get(1)?,
            })
        },
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "codex_settings_tests.rs"]
mod tests;
