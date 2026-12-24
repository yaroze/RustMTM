//! `mtm tasks`: scheduled tasks.

use std::process::ExitCode;

use clap::Subcommand;
use wtm_core::tasks;

#[derive(Subcommand)]
pub enum TaskCommand {
    /// List scheduled tasks
    List {
        /// Also list the tasks that came with the system
        #[arg(long = if cfg!(windows) { "microsoft" } else { "system" })]
        microsoft: bool,
        #[arg(long)]
        json: bool,
    },
    /// Enable a scheduled task by full path
    Enable { path: String },
    /// Disable a scheduled task by full path
    Disable { path: String },
}

pub fn run_tasks(cmd: TaskCommand) -> ExitCode {
    match cmd {
        TaskCommand::List { microsoft, json } => match tasks::list_tasks() {
            Ok(list) => {
                let filtered: Vec<_> = list
                    .into_iter()
                    .filter(|t| microsoft || !t.is_microsoft)
                    .collect();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&filtered).unwrap_or_default()
                    );
                } else {
                    for t in &filtered {
                        let st = if t.enabled { "enabled" } else { "disabled" };
                        println!("[{st}] {} ({})", t.name, t.path);
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        },
        TaskCommand::Enable { path } => match tasks::set_task_enabled(&path, true) {
            Ok(()) => {
                println!("Enabled task '{path}'.");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        },
        TaskCommand::Disable { path } => match tasks::set_task_enabled(&path, false) {
            Ok(()) => {
                println!("Disabled task '{path}'.");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        },
    }
}
