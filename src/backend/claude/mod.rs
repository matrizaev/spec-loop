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

/// Claude Code's machine-readable subprocess backend.
pub(super) struct ClaudeBackend;

impl AgentBackend for ClaudeBackend {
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
                "Claude backend cannot resume a typed-response correction".to_owned(),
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
    let executable = subprocess::resolve_executable(root, &profile.agent, "Claude")?;
    subprocess::display_command(output_formatter, "Claude", &executable, &args, &cwd)?;
    let output = run_process(
        &executable,
        &args,
        &cwd,
        ProcessInput::Bytes(prompt.as_bytes()),
        timeout,
        cancelled,
    )?;
    let parsed = parse_jsonl(&output.stdout);
    let process_outcome = subprocess::classify_process_outcome(&output, "Claude");
    let outcome = if parsed.denials.count > 0 && output.termination == ProcessTermination::Exited {
        Err(denial_error("Claude", &parsed.denials))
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
        "-p".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
        "--no-session-persistence".to_owned(),
    ];
    if let Some(model) = agent.model_for(role.agent_stage()) {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    if let Some(thinking) = agent.thinking_for(role.agent_stage()) {
        let effort = thinking
            .value_for_backend(AgentBackendKind::Claude)
            .ok_or_else(|| {
                SpecLoopError::Config(format!(
                    "agent.thinking level {:?} is not supported by the Claude backend",
                    thinking.as_str()
                ))
            })?;
        args.extend(["--effort".to_owned(), effort.to_owned()]);
    }
    args.extend(agent.extra_args.iter().cloned());
    Ok(args)
}

fn denial_error(backend: &str, denials: &PermissionDenials) -> SpecLoopError {
    let tools = if denials.tool_names.is_empty() {
        "no tool names reported".to_owned()
    } else {
        denials.tool_names.join(", ")
    };
    SpecLoopError::Agent(format!(
        "{backend} reported {} permission denial(s) for tools: {tools}; permissions are controlled by the user's {backend} configuration",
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
    tool_names: Vec<String>,
}

impl PermissionDenials {
    fn record(&mut self, tool_name: &str, line_number: usize) -> Result<()> {
        self.count = self.count.checked_add(1).ok_or_else(|| {
            SpecLoopError::Agent(format!(
                "Claude permission denial count overflowed at line {line_number}"
            ))
        })?;
        self.tool_names.push(tool_name.to_owned());
        Ok(())
    }
}

fn parse_jsonl(stdout: &[u8]) -> ParsedOutput {
    let mut event_denials = PermissionDenials::default();
    let mut result_denials = None;
    let outcome = (|| {
        let mut result_seen = false;
        let mut result_event = None;
        let mut selected_model = None;
        let mut assistant_model = None;
        let mut response = None;
        for (line_index, bytes) in stdout.split(|byte| *byte == b'\n').enumerate() {
            let line_number = line_index + 1;
            let line = bytes.strip_suffix(b"\r").unwrap_or(bytes);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let line = std::str::from_utf8(line).map_err(|error| {
                SpecLoopError::Agent(format!(
                    "Claude JSONL is not UTF-8 at line {line_number}: {error}"
                ))
            })?;
            let event: Value = serde_json::from_str(line).map_err(|error| {
                SpecLoopError::Agent(format!(
                    "malformed Claude JSONL at line {line_number}: {error}"
                ))
            })?;
            let Some(object) = event.as_object() else {
                return Err(SpecLoopError::Agent(format!(
                    "Claude JSONL event at line {line_number} is not an object"
                )));
            };
            let Some(event_type) = object.get("type").and_then(Value::as_str) else {
                return Err(SpecLoopError::Agent(format!(
                    "Claude JSONL event at line {line_number} has no string type"
                )));
            };
            record_event_denial(&event, event_type, line_number, &mut event_denials)?;
            if let Some((result_event, result_line)) = &result_event {
                return Err(event_after_result_error(
                    result_event,
                    *result_line,
                    line_number,
                ));
            }
            match event_type {
                "system" if event.get("subtype").and_then(Value::as_str) == Some("init") => {
                    if let Some(model) = event.get("model").and_then(Value::as_str) {
                        selected_model = Some(model.to_owned());
                    }
                }
                "assistant" => {
                    if let Some(model) = event
                        .get("message")
                        .and_then(|message| message.get("model"))
                        .and_then(Value::as_str)
                    {
                        assistant_model = Some(model.to_owned());
                    }
                }
                "result" => {
                    result_seen = true;
                    result_event = Some((event.clone(), line_number));
                    result_denials = parse_result_denials(&event);
                    let Some(subtype) = event.get("subtype").and_then(Value::as_str) else {
                        return Err(result_error(&event, line_number, "has no string subtype"));
                    };
                    let Some(is_error) = event.get("is_error").and_then(Value::as_bool) else {
                        return Err(result_error(&event, line_number, "has no boolean is_error"));
                    };
                    let Some(final_text) = event.get("result").and_then(Value::as_str) else {
                        return Err(result_error(&event, line_number, "has no string result"));
                    };
                    if subtype != "success" || is_error {
                        return Err(result_error(
                            &event,
                            line_number,
                            "reports an unsuccessful result",
                        ));
                    }
                    if final_text.trim().is_empty() {
                        return Err(result_error(
                            &event,
                            line_number,
                            "contains an empty result",
                        ));
                    }
                    response = Some(final_text.to_owned());
                }
                _ => {}
            }
        }
        finish_response(result_seen, response, selected_model, assistant_model)
    })();
    let denials = result_denials.unwrap_or(event_denials);
    ParsedOutput { outcome, denials }
}

fn finish_response(
    result_seen: bool,
    response: Option<String>,
    selected_model: Option<String>,
    assistant_model: Option<String>,
) -> Result<AgentResponse> {
    if !result_seen {
        return Err(SpecLoopError::Agent(
            "Claude JSONL ended before a result event".to_owned(),
        ));
    }
    let Some(response) = response else {
        return Err(SpecLoopError::Agent(
            "Claude JSONL contains no successful result".to_owned(),
        ));
    };
    let response_model = assistant_model.filter(|model| {
        selected_model
            .as_deref()
            .is_some_and(|selected| selected != model)
    });
    Ok(AgentResponse {
        response,
        selected_model,
        response_model,
    })
}

fn parse_result_denials(event: &Value) -> Option<PermissionDenials> {
    let entries = event.get("permission_denials")?.as_array()?;
    let mut denials = PermissionDenials::default();
    for entry in entries {
        let object = entry.as_object()?;
        let tool_name = object.get("tool_name")?.as_str()?;
        denials.count = denials.count.checked_add(1)?;
        denials.tool_names.push(tool_name.to_owned());
    }
    Some(denials)
}

fn record_event_denial(
    event: &Value,
    event_type: &str,
    line_number: usize,
    denials: &mut PermissionDenials,
) -> Result<()> {
    if event_type == "system"
        && event.get("subtype").and_then(Value::as_str) == Some("permission_denied")
    {
        let Some(tool_name) = event.get("tool_name").and_then(Value::as_str) else {
            return Err(SpecLoopError::Agent(format!(
                "Claude permission_denied event at line {line_number} has no string tool_name"
            )));
        };
        denials.record(tool_name, line_number)?;
    }
    Ok(())
}

fn event_after_result_error(event: &Value, result_line: usize, event_line: usize) -> SpecLoopError {
    result_error(
        event,
        result_line,
        &format!("is followed by an event at line {event_line}"),
    )
}

fn result_error(event: &Value, line_number: usize, reason: &str) -> SpecLoopError {
    let diagnostics = [
        "subtype",
        "stop_reason",
        "terminal_reason",
        "api_error_status",
    ]
    .into_iter()
    .filter_map(|field| event.get(field).map(|value| format!("{field}={value}")))
    .collect::<Vec<_>>();
    let details = if diagnostics.is_empty() {
        String::new()
    } else {
        format!(" ({})", diagnostics.join(", "))
    };
    SpecLoopError::Agent(format!(
        "Claude result event at line {line_number} {reason}{details}"
    ))
}
