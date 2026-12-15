use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::Value;

use super::{AgentBackend, AgentInvocation, AgentResponse, AgentRun, BackendFailure};
use crate::backend::subprocess;
use crate::commands::{ProcessInput, ProcessTermination, run_process};
use crate::config::{AgentBackendKind, AgentConfig, Profile};
use crate::error::{Result, SpecLoopError};
use crate::output::Output;
use crate::prompts::PromptRole;

#[cfg(test)]
mod tests;

/// `OpenAI` Codex CLI's machine-readable subprocess backend.
pub(super) struct CodexBackend;

impl AgentBackend for CodexBackend {
    fn invoke(
        &self,
        root: &Path,
        profile: &Profile,
        prompt: &str,
        role: PromptRole,
        cancelled: &Arc<AtomicBool>,
        invocation: AgentInvocation<'_>,
    ) -> Result<AgentRun> {
        if invocation.continuation.is_some() {
            return Err(SpecLoopError::Workflow(
                "Codex backend cannot resume a typed-response correction".to_owned(),
            ));
        }
        run_agent(root, profile, prompt, role, cancelled, invocation.output)
    }
}

fn run_agent(
    root: &Path,
    profile: &Profile,
    prompt: &str,
    role: PromptRole,
    cancelled: &Arc<AtomicBool>,
    output_formatter: &Output,
) -> Result<AgentRun> {
    let args = arguments(&profile.agent, role)?;
    let timeout = profile.agent.timeout_seconds.map(Duration::from_secs);
    let cwd = PathBuf::from(root);
    let executable = subprocess::resolve_executable(root, &profile.agent, "Codex")?;
    subprocess::display_command(output_formatter, "Codex", &executable, &args, &cwd)?;
    let output = run_process(
        &executable,
        &args,
        &cwd,
        ProcessInput::Bytes(prompt.as_bytes()),
        timeout,
        cancelled,
    )?;
    let parsed = parse_jsonl(&output.stdout);
    let process_outcome = subprocess::classify_process_outcome(&output, "Codex");
    let outcome = if parsed.denials.count > 0 && output.termination == ProcessTermination::Exited {
        Err(denial_error(&parsed.denials))
    } else if let Err(error) = process_outcome {
        Err(error)
    } else {
        parsed.outcome
    };
    Ok(AgentRun {
        outcome: outcome.map_err(|error| {
            if parsed.denials.count > 0 && output.termination == ProcessTermination::Exited {
                BackendFailure::fatal(error)
            } else {
                BackendFailure::retryable(error)
            }
        }),
        continuation: None,
        stdout: output.stdout,
        stderr: output.stderr,
        usage: None,
    })
}

fn arguments(agent: &AgentConfig, role: PromptRole) -> Result<Vec<String>> {
    let mut args = vec![
        "exec".to_owned(),
        "--json".to_owned(),
        "--ephemeral".to_owned(),
    ];
    if let Some(model) = agent.model_for(role.agent_stage()) {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    if let Some(thinking) = agent.thinking_for(role.agent_stage()) {
        let effort = thinking
            .value_for_backend(AgentBackendKind::Codex)
            .ok_or_else(|| {
                SpecLoopError::Config(format!(
                    "agent.thinking level {:?} is not supported by the Codex backend",
                    thinking.as_str()
                ))
            })?;
        args.extend([
            "-c".to_owned(),
            format!("model_reasoning_effort=\"{effort}\""),
        ]);
    }
    args.extend(agent.extra_args.iter().cloned());
    args.push("-".to_owned());
    Ok(args)
}

fn denial_error(denials: &PermissionDenials) -> SpecLoopError {
    SpecLoopError::Agent(format!(
        "Codex reported {} permission denial(s) for tools: command_execution; permissions are controlled by the user's Codex configuration",
        denials.count
    ))
}

struct ParsedOutput {
    outcome: Result<AgentResponse>,
    denials: PermissionDenials,
}

#[derive(Default)]
struct PermissionDenials {
    count: u64,
}

impl PermissionDenials {
    fn record(&mut self, line_number: usize) -> Result<()> {
        self.count = self.count.checked_add(1).ok_or_else(|| {
            SpecLoopError::Agent(format!(
                "Codex permission denial count overflowed at line {line_number}"
            ))
        })?;
        Ok(())
    }
}

fn parse_jsonl(stdout: &[u8]) -> ParsedOutput {
    let mut denials = PermissionDenials::default();
    let mut failure = None;
    let mut last_event_type = None;
    let mut current_turn_messages = Vec::new();
    let mut final_turn_messages = None;
    let mut turn_completed = false;

    for (line_index, bytes) in stdout.split(|byte| *byte == b'\n').enumerate() {
        let line_number = line_index + 1;
        let line = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let (event, event_type) = match parse_event(line, line_number) {
            Ok(parsed_event) => parsed_event,
            Err(error) => {
                if failure.is_none() {
                    failure = Some(error);
                }
                break;
            }
        };

        if event_type == "item.completed"
            && event
                .get("item")
                .and_then(|item| item.get("type"))
                .and_then(Value::as_str)
                == Some("command_execution")
            && event
                .get("item")
                .and_then(|item| item.get("status"))
                .and_then(Value::as_str)
                == Some("declined")
            && let Err(error) = denials.record(line_number)
        {
            if failure.is_none() {
                failure = Some(error);
            }
            continue;
        }

        // Once an event has failed validation, retain that first error while
        // continuing to inspect subsequent valid events for denial markers.
        if failure.is_some() {
            continue;
        }

        last_event_type = Some(event_type.clone());
        if let Err(error) = process_event(
            &event,
            &event_type,
            line_number,
            &mut current_turn_messages,
            &mut final_turn_messages,
            &mut turn_completed,
        ) {
            failure = Some(error);
        }
    }

    let outcome = failure.map_or_else(
        || finish_turn(last_event_type.as_deref(), final_turn_messages),
        Err,
    );
    ParsedOutput { outcome, denials }
}

fn parse_event(line: &[u8], line_number: usize) -> Result<(Value, String)> {
    let line = std::str::from_utf8(line).map_err(|error| {
        SpecLoopError::Agent(format!(
            "Codex JSONL is not UTF-8 at line {line_number}: {error}"
        ))
    })?;
    let event: Value = serde_json::from_str(line).map_err(|error| {
        SpecLoopError::Agent(format!(
            "malformed Codex JSONL at line {line_number}: {error}"
        ))
    })?;
    let Some(object) = event.as_object() else {
        return Err(SpecLoopError::Agent(format!(
            "Codex JSONL event at line {line_number} is not an object"
        )));
    };
    let Some(event_type) = object.get("type").and_then(Value::as_str) else {
        return Err(SpecLoopError::Agent(format!(
            "Codex JSONL event at line {line_number} has no string type"
        )));
    };
    let event_type = event_type.to_owned();
    Ok((event, event_type))
}

fn process_event(
    event: &Value,
    event_type: &str,
    line_number: usize,
    current_turn_messages: &mut Vec<(String, usize)>,
    final_turn_messages: &mut Option<Vec<(String, usize)>>,
    turn_completed: &mut bool,
) -> Result<()> {
    match event_type {
        "error" => Err(event_error(event, line_number, "error")),
        "turn.failed" => Err(event_error(event, line_number, "turn.failed")),
        "turn.started" => {
            current_turn_messages.clear();
            *turn_completed = false;
            Ok(())
        }
        "item.completed" => {
            if *turn_completed {
                return Err(SpecLoopError::Agent(format!(
                    "Codex emitted item.completed after turn.completed at line {line_number}"
                )));
            }
            let Some(item) = event.get("item").and_then(Value::as_object) else {
                return Err(SpecLoopError::Agent(format!(
                    "Codex item.completed at line {line_number} has no object item"
                )));
            };
            let Some(item_type) = item.get("type").and_then(Value::as_str) else {
                return Err(SpecLoopError::Agent(format!(
                    "Codex item.completed at line {line_number} has no string item.type"
                )));
            };
            if item_type == "command_execution"
                && item.get("status").and_then(Value::as_str).is_none()
            {
                return Err(SpecLoopError::Agent(format!(
                    "Codex command_execution at line {line_number} has no string status"
                )));
            }
            if item_type == "agent_message" {
                let Some(text) = item.get("text").and_then(Value::as_str) else {
                    return Err(SpecLoopError::Agent(format!(
                        "Codex agent_message at line {line_number} has no string text"
                    )));
                };
                current_turn_messages.push((text.to_owned(), line_number));
            }
            Ok(())
        }
        "turn.completed" => {
            *final_turn_messages = Some(std::mem::take(current_turn_messages));
            *turn_completed = true;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn finish_turn(
    last_event_type: Option<&str>,
    final_turn_messages: Option<Vec<(String, usize)>>,
) -> Result<AgentResponse> {
    if last_event_type != Some("turn.completed") {
        return Err(SpecLoopError::Agent(if last_event_type.is_some() {
            "Codex JSONL did not end with turn.completed".to_owned()
        } else {
            "Codex JSONL contained no events".to_owned()
        }));
    }
    let Some(messages) = final_turn_messages else {
        return Err(SpecLoopError::Agent(
            "Codex JSONL ended before a completed turn".to_owned(),
        ));
    };
    let Some((response, line_number)) = messages.into_iter().last() else {
        return Err(SpecLoopError::Agent(
            "final Codex turn contains no completed agent_message".to_owned(),
        ));
    };
    if response.trim().is_empty() {
        return Err(SpecLoopError::Agent(format!(
            "Codex agent_message at line {line_number} was empty"
        )));
    }
    Ok(AgentResponse {
        response,
        selected_model: None,
        response_model: None,
    })
}

fn event_error(event: &Value, line_number: usize, event_type: &str) -> SpecLoopError {
    let message = event
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("no error message reported");
    SpecLoopError::Agent(format!(
        "Codex {event_type} event at line {line_number}: {message}"
    ))
}
