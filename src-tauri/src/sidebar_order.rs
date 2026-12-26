//! Kanban-only navigation order. Never routes to an execution machine or Herdr.
use rusqlite::{Connection, params};

pub fn init(db: &Connection) -> rusqlite::Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=21)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE sidebar_project_order(
            project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            position INTEGER NOT NULL CHECK(position>=0));",
    )?;
    // Match the old sidebar: local first, then machines in registration order,
    // with each machine's cached Herdr order. Include hidden rows to retain slots.
    let ids = {
        let mut query = tx.prepare(
            "SELECT p.id FROM projects p JOIN machines m ON m.id=p.machine_id
             JOIN project_visibility v ON v.project_id=p.id
             ORDER BY m.kind='local' DESC,m.rowid,p.workspace_order IS NULL,
                 p.workspace_order,p.created_at,p.id",
        )?;
        query
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "INSERT INTO sidebar_project_order(project_id,position) VALUES(?1,?2)",
            params![id, position as i64],
        )?;
    }
    tx.execute("INSERT INTO schema_migrations(version) VALUES(21)", [])?;
    tx.commit()
}

/// Called in the visibility transaction. First display appends; restoring keeps its slot.
pub fn show(db: &Connection, id: &str) -> Result<(), String> {
    db.execute(
        "INSERT OR IGNORE INTO sidebar_project_order(project_id,position)
         SELECT ?1,(SELECT COALESCE(MAX(position),-1)+1 FROM sidebar_project_order)
         WHERE EXISTS(SELECT 1 FROM project_visibility WHERE project_id=?1 AND visible=1)",
        [id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn list(db: &Connection) -> Result<Vec<String>, String> {
    let mut query = db
        .prepare("SELECT project_id FROM sidebar_project_order ORDER BY position,project_id")
        .map_err(|e| e.to_string())?;
    query
        .query_map([], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<_>>()
        .map_err(|e| e.to_string())
}

pub fn move_project(
    db: &Connection,
    id: &str,
    before: Option<&str>,
) -> Result<Vec<String>, String> {
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let visible = crate::projects::visible_list(&tx)?;
    if !visible.iter().any(|p| p.id == id)
        || before.is_some_and(|anchor| !visible.iter().any(|p| p.id == anchor))
    {
        return Err("workspace.project_missing".into());
    }
    if before == Some(id) {
        return Err("workspace.invalid_input".into());
    }
    let mut order = list(&tx)?;
    if !order.iter().any(|current| current == id) {
        return Err("workspace.project_missing".into());
    }
    order.retain(|current| current != id);
    let index = match before {
        Some(anchor) => order
            .iter()
            .position(|current| current == anchor)
            .ok_or("workspace.project_missing")?,
        None => order.len(),
    };
    order.insert(index, id.into());
    for (position, project) in order.iter().enumerate() {
        tx.execute(
            "UPDATE sidebar_project_order SET position=?2 WHERE project_id=?1",
            params![project, position as i64],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(order)
}

#[cfg(test)]
#[path = "sidebar_order_tests.rs"]
mod tests;
