use super::*;
use crate::runtime_processes::Runtime;
impl Cli {
    fn validate_runtime_target(&self, target: &Target) -> Result<(), String> {
        if !target.agent.is_empty() && target.agent != "shell" {
            return self.validate(&target.workspace_id, target).map(|_| ());
        }
        let (live, _) = self.inspect_cleanup_pane(&target.workspace_id, &target.pane_id)?;
        if live.same_identity(target) {
            Ok(())
        } else {
            Err("binding.identity_changed".into())
        }
    }
    pub(super) fn runtime_capture(&self, target: &Target) -> Result<Runtime, String> {
        if let Some(machine) = &self.remote {
            let mut runtime: Runtime = crate::remote_transport::request(
                machine,
                serde_json::json!({"method":"runtime_capture","target":target}),
            )?;
            runtime.target.machine_id = machine.id.clone();
            return Ok(runtime);
        }
        self.validate_runtime_target(target)?;
        let runtime = crate::runtime_processes::capture(target)?;
        self.validate_runtime_target(target)?;
        Ok(runtime)
    }
    pub(super) fn runtime_gone(&self, runtime: &Runtime) -> Result<bool, String> {
        if let Some(machine) = &self.remote {
            return crate::remote_transport::request(
                machine,
                serde_json::json!({"method":"runtime_absent","runtime":runtime}),
            );
        }
        Ok(self.cleanup_target_absent(&runtime.target)?
            && crate::runtime_processes::absent(&crate::runtime_processes::evidence(runtime)?)?)
    }
    pub(super) fn runtime_close(
        &self,
        runtime: &Runtime,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), SendError> {
        self.runtime_close_scoped(runtime, None, check)
    }
    pub(super) fn runtime_close_scoped(
        &self,
        runtime: &Runtime,
        tab: Option<&str>,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), SendError> {
        let certain = |message| SendError {
            message,
            uncertain: false,
        };
        check().map_err(certain)?;
        if let Some(machine) = &self.remote {
            let reply: super::idle_cleanup::CloseReply = crate::remote_transport::request(
                machine,
                serde_json::json!({"method":if tab.is_some() { "kanban_runtime_close" } else { "runtime_close" },"runtime":runtime,"tab":tab}),
            )
            .map_err(|message| SendError {
                message,
                uncertain: true,
            })?;
            return match reply.error {
                None => Ok(()),
                Some(message) => Err(SendError {
                    message,
                    uncertain: reply.uncertain,
                }),
            };
        }
        self.validate_runtime_target(&runtime.target)
            .map_err(certain)?;
        let current = crate::runtime_processes::capture(&runtime.target).map_err(certain)?;
        let root = runtime
            .target
            .process_id
            .split(':')
            .next()
            .unwrap_or("")
            .parse::<u32>()
            .map_err(|_| certain("binding.identity_unknown".into()))?;
        if !runtime.processes.iter().any(|old| {
            old.pid == root
                && current
                    .processes
                    .iter()
                    .any(|new| new.pid == root && new.birth == old.birth)
        }) {
            return Err(certain("binding.identity_changed".into()));
        }
        crate::runtime_processes::save_close_evidence(runtime, &current).map_err(certain)?;
        if let Some(tab) = tab {
            self.validate_cleanup_tab(&runtime.target, tab)
                .map_err(certain)?;
        }
        check().map_err(certain)?;
        self.request(&["pane", "close", &runtime.target.pane_id])
            .map(|_| ())
    }
}
