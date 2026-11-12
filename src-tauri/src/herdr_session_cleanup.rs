//! Enumerate actual panes in the managed Tab, including panes with no Agent.
use super::*;
use crate::agent_status::DiscoveryFailure;
use crate::session_cleanup::{Discovery, Pane};

#[cfg(all(test, windows))]
#[path = "herdr_session_cleanup_tests.rs"]
mod tests;

impl Cli {
    pub(super) fn inspect_cleanup_pane(
        &self,
        workspace: &str,
        pane: &str,
    ) -> Result<(Target, Value), String> {
        let doc = self.json(&["pane", "get", pane])?;
        let mut info = doc
            .pointer("/result/pane")
            .filter(|v| v.is_object())
            .ok_or("herdr.invalid_response")?
            .clone();
        if field(&info, "pane_id")? != pane {
            return Err("binding.identity_changed".into());
        }
        match info.get("agent") {
            None | Some(Value::Null) => {
                info["agent"] = Value::String(String::new());
            }
            Some(Value::String(_)) => {}
            _ => return Err("herdr.invalid_response".into()),
        }
        // The Agent parser requires a nonempty kind. Pane discovery has a real
        // no-Agent state; retain that identity instead of requiring agent.get.
        let shell = info["agent"].as_str() == Some("");
        if shell {
            info["agent"] = Value::String("shell".into());
        }
        let mut target = self.live_target(workspace, &info)?;
        if shell {
            target.agent.clear();
            info["agent"] = Value::String(String::new());
        }
        Ok((target, info))
    }
    pub(super) fn scan_kanban_cleanup(&self, workspace: &str) -> Result<Discovery, String> {
        if let Some(machine) = &self.remote {
            let mut discovery: Discovery = crate::remote_transport::request(
                machine,
                serde_json::json!({"method":"kanban_cleanup_panes","workspace":workspace}),
            )?;
            for pane in &mut discovery.panes {
                pane.target.machine_id = machine.id.clone();
            }
            return Ok(discovery);
        }
        let mut discovery = Discovery::default();
        let Some(tab) = self.kanban_tab(workspace)? else {
            return Ok(discovery);
        };
        for pane in self.workspace_panes(workspace)? {
            if field(&pane, "tab_id")? != tab {
                continue;
            }
            let id = field(&pane, "pane_id")?;
            let observed = (|| {
                let (target, info) = self.inspect_cleanup_pane(workspace, id)?;
                if field(&info, "tab_id")? != tab
                    || target.terminal_id != field(&pane, "terminal_id")?
                {
                    return Err("binding.identity_changed".into());
                }
                if info.get("launch_pending").and_then(Value::as_bool) == Some(true) {
                    return Err("session_cleanup.busy".into());
                }
                Ok(Pane {
                    target,
                    tab_id: tab.clone(),
                })
            })();
            match observed {
                Ok(pane) => discovery.panes.push(pane),
                Err(error) => discovery.failures.push(DiscoveryFailure {
                    pane_id: id.into(),
                    error,
                }),
            }
        }
        if self.kanban_tab(workspace)?.as_deref() != Some(&tab) {
            return Err("cleanup.changed".into());
        }
        Ok(discovery)
    }

    pub(super) fn validate_cleanup_tab(&self, target: &Target, tab: &str) -> Result<(), String> {
        if self.kanban_tab(&target.workspace_id)?.as_deref() != Some(tab) {
            return Err("cleanup.changed".into());
        }
        let (live, info) = self.inspect_cleanup_pane(&target.workspace_id, &target.pane_id)?;
        if !live.same_identity(target) || field(&info, "tab_id")? != tab {
            return Err("cleanup.changed".into());
        }
        if info.get("launch_pending").and_then(Value::as_bool) == Some(true) {
            return Err("session_cleanup.busy".into());
        }
        Ok(())
    }
}
