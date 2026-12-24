//! Scheduled tasks: launchd jobs that start at times or intervals.

use serde::{Deserialize, Serialize};

use crate::startup::{StartupScope, jobs};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledTask {
    pub name: String,
    pub path: String,
    pub state: String,
    pub command: String,
    pub author: String,
    pub enabled: bool,
    pub is_microsoft: bool,
}

pub fn list_tasks() -> Result<Vec<ScheduledTask>, String> {
    let mut tasks: Vec<ScheduledTask> = jobs()
        .into_iter()
        .filter(|j| j.scheduled)
        .map(|j| ScheduledTask {
            name: j.label,
            path: j.file.display().to_string(),
            state: if j.enabled { "Ready" } else { "Disabled" }.to_owned(),
            command: j.command,
            author: match j.scope {
                StartupScope::CurrentUser => "Current user",
                StartupScope::AllUsers => "All users",
            }
            .to_owned(),
            enabled: j.enabled,
            is_microsoft: false,
        })
        .collect();
    tasks.sort_by_key(|t| t.name.to_lowercase());
    Ok(tasks)
}

/// Enables or disables the job whose property list is `path`.
pub fn set_task_enabled(path: &str, enabled: bool) -> Result<(), String> {
    let job = jobs()
        .into_iter()
        .find(|j| j.file.to_str() == Some(path))
        .ok_or("No such scheduled job")?;
    wtm_sys::services::set_enabled(&job.label, job.daemon, enabled).map_err(|e| e.to_string())
}
