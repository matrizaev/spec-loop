use std::fs;
use std::path::{Path, PathBuf};

use crate::commands::{ChildOutput, ProcessTermination, StdinOutcome, status_success};
use crate::config::AgentConfig;
use crate::error::{Result, SpecLoopError, io_error};
use crate::output::Output;
use crate::paths;

pub(super) fn resolve_executable(
    root: &Path,
    agent: &AgentConfig,
    backend: &str,
) -> Result<PathBuf> {
    let executable_path = agent.executable_path().ok_or_else(|| {
        SpecLoopError::Config(format!("{backend} backend has no executable mapping"))
    })?;
    let executable = paths::resolve_executable(root, executable_path, "agent")?;
    fs::canonicalize(&executable)
        .map_err(|source| io_error("resolve agent executable", &executable, source))
}

pub(super) fn display_command(
    output: &Output,
    backend: &str,
    executable: &Path,
    args: &[String],
    cwd: &Path,
) -> Result<()> {
    let mut command_argv = Vec::with_capacity(args.len() + 1);
    command_argv.push(executable.display().to_string());
    command_argv.extend(args.iter().cloned());
    output.stdout(&format!(
        "  {backend} command argv: {command_argv:?}\n  Working directory: {}\n",
        cwd.display()
    ))
}

pub(super) fn classify_process_outcome(output: &ChildOutput, backend: &str) -> Result<()> {
    match output.termination {
        ProcessTermination::Interrupted => Err(SpecLoopError::Interrupted),
        ProcessTermination::TimedOut => Err(SpecLoopError::Timeout(format!(
            "{backend} agent call exceeded configured timeout"
        ))),
        ProcessTermination::Exited if !status_success(output) => {
            let status = output
                .status
                .map_or_else(|| "unknown status".to_owned(), |status| status.to_string());
            Err(SpecLoopError::Agent(format!(
                "{backend} exited with {status}; stderr: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
        ProcessTermination::Exited if output.stdin == StdinOutcome::ClosedEarly => {
            Err(SpecLoopError::Agent(format!(
                "{backend} closed stdin before receiving the complete prompt"
            )))
        }
        ProcessTermination::Exited => Ok(()),
    }
}
