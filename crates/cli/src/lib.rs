mod agents;
mod attachments;
mod commands;
mod daemon;
mod github;
mod hooks;
mod ipc;
mod launch;
mod mcp;
mod sessions;
mod setup;
mod skill;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::PathBuf;

pub use commands::run;
pub use ipc::initial_snapshot;
#[cfg(windows)]
pub use ipc::windows_daemon_task_name;
pub use peglane_net::valid_emoji;

fn home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PEGLANE_HOME").filter(|s| !s.is_empty()) {
        return Ok(std::path::absolute(dir)?);
    }
    Ok(std::env::home_dir()
        .context("Cannot locate user directory")?
        .join(".peglane"))
}

/// The server checks the connected process, not a caller-supplied role.
pub fn desktop_call(method: &str, params: Value) -> Result<Value> {
    ipc::call(&home()?, method, params)
}

fn call(method: &str, mut params: Value) -> Result<Value> {
    if !params.is_object() {
        params = json!({});
    }
    if !params["cwd"].is_string() {
        params["cwd"] = json!(std::env::current_dir()?);
    }
    params["run_id"] = json!(std::env::var("PEGLANE_RUN").ok());
    params["thread_id"] = json!(std::env::var("CODEX_THREAD_ID").ok());
    ipc::call(&home()?, method, params)
}
